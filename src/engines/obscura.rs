//! Obscura renderer over raw CDP.
//!
//! One Obscura process is started lazily on an ephemeral port. Each request opens its own
//! WebSocket connection, creates its own `BrowserContext` and target, and disposes the
//! context on completion or drop. There is no Chromium binary, flag or fallback.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fmt,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use async_tungstenite::{WebSocketStream, tokio::connect_async, tungstenite::Message};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use futures_util::StreamExt;
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::process::{Child, Command};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    api::{
        output::Output,
        queue::{Queue, Slot},
        request::Job,
    },
    config::Config,
    engines::{
        css, markdown, pdf,
        renderer::{HtmlRenderer, RenderCapabilities, RenderFuture},
    },
    error::Error,
};

type Ws = WebSocketStream<async_tungstenite::tokio::ConnectStream>;

#[derive(Debug)]
pub struct Obscura {
    bin: PathBuf,
    queue: Queue,
    process: Mutex<Option<Running>>,
}

#[derive(Debug)]
struct Running {
    child: Child,
    port: u16,
    ws_path: String,
    _dir: tempfile::TempDir,
}

impl Obscura {
    pub fn new(bin: PathBuf, capacity: usize) -> Self {
        Self {
            bin,
            queue: Queue::new("renderer", capacity),
            process: Mutex::new(None),
        }
    }

    async fn ensure_endpoint(
        &self,
        config: &Config,
        cancel: &CancellationToken,
    ) -> Result<String, Error> {
        let mut guard = self.process.lock().await;
        if let Some(running) = guard.as_mut() {
            if let Ok(None) = running.child.try_wait() {
                return Ok(format!(
                    "ws://127.0.0.1:{}{}",
                    running.port, running.ws_path
                ));
            }
            if let Some(mut old) = guard.take() {
                let _ = old.child.kill().await;
            }
        }
        let dir = tempfile::Builder::new()
            .prefix("gotenberg-obscura-")
            .tempdir()
            .map_err(|e| {
                Error::Unavailable(format!("cannot create the renderer ready directory: {e}"))
            })?;
        let ready = dir.path().join("ready.json");
        let mut command = Command::new(&self.bin);
        command
            .arg("serve")
            .arg("--port")
            .arg("0")
            .arg("--ready-file")
            .arg(&ready)
            .arg("--quiet");
        if !config.deny_private_ips {
            command.arg("--allow-private-network");
        }
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let mut child = command.spawn().map_err(|e| {
            Error::Unavailable(format!(
                "cannot start the Obscura renderer '{}': {e}",
                self.bin.display()
            ))
        })?;
        let deadline = tokio::time::Instant::now() + config.api_timeout;
        loop {
            if cancel.is_cancelled() {
                let _ = child.kill().await;
                return Err(Error::Timeout("the rendering was cancelled".into()));
            }
            match child.try_wait() {
                Ok(Some(status)) => {
                    return Err(Error::Unavailable(format!(
                        "the Obscura renderer exited before it was ready ({status})"
                    )));
                }
                Ok(None) => {}
                Err(e) => {
                    let _ = child.kill().await;
                    return Err(Error::Unavailable(format!(
                        "cannot inspect the Obscura renderer: {e}"
                    )));
                }
            }
            if let Ok(text) = tokio::fs::read_to_string(&ready).await
                && let Ok(info) = serde_json::from_str::<ReadyInfo>(&text)
            {
                let url = format!("ws://{}:{}{}", info.host, info.port, info.websocket_path);
                *guard = Some(Running {
                    child,
                    port: info.port,
                    ws_path: info.websocket_path,
                    _dir: dir,
                });
                return Ok(url);
            }
            if tokio::time::Instant::now() >= deadline {
                let _ = child.kill().await;
                return Err(Error::Unavailable(format!(
                    "the Obscura renderer did not become ready within {}",
                    humantime::format_duration(config.api_timeout)
                )));
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn reset_process(&self) {
        let mut guard = self.process.lock().await;
        if let Some(mut running) = guard.take() {
            let _ = running.child.kill().await;
            let _ = running.child.wait().await;
        }
    }

    async fn render_attempt(
        &self,
        job: &Job,
        config: &Config,
        cancel: &CancellationToken,
    ) -> Result<Vec<Output>, Error> {
        let route = job.route.path;
        let mode = if route.starts_with("/forms/chromium/convert/") {
            Mode::Pdf
        } else if route.starts_with("/forms/chromium/screenshot/") {
            Mode::Screenshot
        } else {
            return Err(Error::NotFound("unknown renderer route".into()));
        };
        let source_kind = if route.ends_with("/html") {
            SourceKind::Html
        } else if route.ends_with("/markdown") {
            SourceKind::Markdown
        } else if route.ends_with("/url") {
            SourceKind::Url
        } else {
            return Err(Error::NotFound("unknown renderer route".into()));
        };
        if mode == Mode::Pdf {
            for upload in &job.uploads {
                if upload.filename == "header.html" || upload.filename == "footer.html" {
                    return Err(Error::Unimplemented(format!(
                        "Invalid form data: file '{}' is part of the Gotenberg contract but \
                         headers and footers are not supported by Obscura 0.2.9: no conversion was attempted",
                        upload.filename
                    )));
                }
            }
        }
        if let Some(stages) = job.field("stages") {
            for name in pdf::pipe_referenced_files(stages)? {
                if !job.uploads.iter().any(|upload| upload.filename == name) {
                    return Err(Error::BadRequest(format!(
                        "Invalid form data: stage names '{name}', which was not uploaded"
                    )));
                }
            }
        }
        let common = CommonOptions::parse(job, config, mode)?;
        let mut pdf_options = if mode == Mode::Pdf {
            Some(PdfOptions::parse(job)?)
        } else {
            None
        };
        let shot_options = if mode == Mode::Screenshot {
            Some(ScreenshotOptions::parse(job)?)
        } else {
            None
        };
        let source = Source::prepare(job, source_kind)?;

        let deadline = tokio::time::Instant::now() + config.api_timeout;
        let endpoint = self.ensure_endpoint(config, cancel).await?;
        let (ws, _) = {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(timeout_error(config));
            }
            tokio::select! {
                _ = cancel.cancelled() => return Err(cancelled_error()),
                result = tokio::time::timeout(remaining, connect_async(endpoint.as_str())) => {
                    match result {
                        Ok(Ok((ws, response))) => (ws, response),
                        Ok(Err(e)) => return Err(Error::Unavailable(format!("cannot connect to the Obscura renderer: {e}"))),
                        Err(_) => return Err(Error::Unavailable("connecting to the Obscura renderer timed out".into())),
                    }
                }
            }
        };
        let mut cdp = Cdp::new(
            ws,
            deadline,
            cancel.clone(),
            source.local.clone(),
            source.local_enabled,
            source.url.clone().or_else(|| {
                source
                    .local_enabled
                    .then(|| "http://gotenberg.local/index.html".to_string())
            }),
            common.unscoped_headers.clone(),
            common.scoped_headers.clone(),
        );
        // Context and target are created explicitly so Drop can dispose the context.
        let context = cdp
            .call_browser("Target.createBrowserContext", json!({}))
            .await?
            .get("browserContextId")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| Error::Unavailable("Obscura returned no browserContextId".into()))?;
        cdp.context_id = Some(context.clone());
        let target = cdp
            .call_browser(
                "Target.createTarget",
                json!({"url": "about:blank", "browserContextId": context}),
            )
            .await?
            .get("targetId")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| Error::Unavailable("Obscura returned no targetId".into()))?;
        cdp.target_id = Some(target.clone());
        let session = cdp
            .call_browser(
                "Target.attachToTarget",
                json!({"targetId": target, "flatten": true}),
            )
            .await?
            .get("sessionId")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| Error::Unavailable("Obscura returned no sessionId".into()))?;
        cdp.session_id = Some(session);

        let result = self
            .render_in_session(
                &mut cdp,
                job,
                config,
                mode,
                &source,
                &common,
                pdf_options.as_mut(),
                shot_options.as_ref(),
            )
            .await;
        cdp.dispose().await;
        result
    }

    #[allow(clippy::too_many_arguments)]
    async fn render_in_session(
        &self,
        cdp: &mut Cdp,
        job: &Job,
        config: &Config,
        mode: Mode,
        source: &Source,
        common: &CommonOptions,
        pdf_options: Option<&mut PdfOptions>,
        shot_options: Option<&ScreenshotOptions>,
    ) -> Result<Vec<Output>, Error> {
        for (method, params) in [
            ("Page.enable", json!({})),
            ("Network.enable", json!({})),
            ("Runtime.enable", json!({})),
            ("Page.setLifecycleEventsEnabled", json!({"enabled": true})),
            (
                "Fetch.enable",
                json!({"patterns": [{"urlPattern": "*", "requestStage": "Request"}]}),
            ),
        ] {
            cdp.call(method, params).await?;
        }
        // Viewport: screenshot options drive it; PDF uses the paper size in CSS pixels.
        let (viewport_width, viewport_height, scale) = match mode {
            Mode::Screenshot => {
                let opts = shot_options.expect("screenshot options");
                (
                    opts.width as f64,
                    opts.height as f64,
                    opts.device_scale_factor,
                )
            }
            Mode::Pdf => {
                let opts = pdf_options.as_ref().expect("pdf options");
                let (w, h) = if opts.landscape {
                    (opts.height_in, opts.width_in)
                } else {
                    (opts.width_in, opts.height_in)
                };
                (
                    (w * 96.0).round().max(1.0),
                    (h * 96.0).round().max(1.0),
                    1.0,
                )
            }
        };
        cdp.call(
            "Emulation.setDeviceMetricsOverride",
            json!({
                "width": viewport_width as u32,
                "height": viewport_height as u32,
                "deviceScaleFactor": scale,
                "mobile": false,
            }),
        )
        .await?;
        if !common.cookies.is_empty() {
            cdp.call("Network.setCookies", json!({"cookies": common.cookies}))
                .await?;
        }
        if !common.unscoped_headers.is_empty() {
            cdp.call(
                "Network.setExtraHTTPHeaders",
                json!({"headers": common.unscoped_headers}),
            )
            .await?;
        }
        if let Some(user_agent) = &common.user_agent {
            cdp.call(
                "Emulation.setUserAgentOverride",
                json!({"userAgent": user_agent}),
            )
            .await?;
        }
        if !common.media_features.is_empty() {
            cdp.call(
                "Emulation.setEmulatedMedia",
                json!({"media": common.expected_media, "features": common.media_features}),
            )
            .await?;
        }
        if common.omit_background && mode == Mode::Screenshot {
            cdp.call(
                "Emulation.setDefaultBackgroundColorOverride",
                json!({"color": {"r": 0, "g": 0, "b": 0, "a": 0}}),
            )
            .await?;
        }

        cdp.reset_stats();
        let wait_until = if !common.skip_network_idle {
            "networkidle0"
        } else if !common.skip_network_almost_idle {
            "networkidle2"
        } else {
            "load"
        };
        let navigate_url = if source.local_enabled {
            "http://gotenberg.local/index.html"
        } else {
            source.url.as_deref().unwrap_or("about:blank")
        };
        if let Err(error) = cdp
            .call(
                "Page.navigate",
                json!({"url": navigate_url, "waitUntil": wait_until}),
            )
            .await
        {
            if let Some(status) = http_status_from_detail(&error.detail())
                && common
                    .fail_on_http
                    .iter()
                    .any(|selector| selector.matches(status))
            {
                return Err(Error::Conflict(format!(
                    "the page '{navigate_url}' answered HTTP {status}, which matches failOnHttpStatusCodes"
                )));
            }
            return Err(error);
        }
        cdp.drain_events(Duration::from_millis(100)).await?;
        cdp.check_page_status(common)?;

        if let Some(delay) = common.wait_delay {
            sleep_until(delay, cdp.deadline, &cdp.cancel).await?;
        }
        if let Some(selector) = &common.wait_for_selector {
            let expression = format!(
                "(() => {{ const el = document.querySelector({}); if (!el) return false; \
                 const rect = el.getBoundingClientRect(); if (rect.width <= 0 || rect.height <= 0) return false; \
                 const s = getComputedStyle(el); return s.display !== 'none' && s.visibility !== 'hidden' && Number(s.opacity) > 0; }})()",
                serde_json::to_string(selector).unwrap_or_else(|_| "null".into())
            );
            poll_until(cdp, &expression, "waitForSelector").await?;
        }
        if let Some(expression) = &common.wait_for_expression {
            let wrapped = format!(
                "(() => {{ try {{ return Boolean({expression}); }} catch (e) {{ return false; }} }})()"
            );
            poll_until(cdp, &wrapped, "waitForExpression").await?;
        }
        if let Some(status) = &common.wait_for_window_status {
            let expression = format!(
                "Boolean(window.status == {})",
                serde_json::to_string(status).unwrap_or_else(|_| "\"\"".into())
            );
            poll_until(cdp, &expression, "waitForWindowStatus").await?;
        }
        cdp.drain_events(Duration::from_millis(100)).await?;
        cdp.check_fail_on(common)?;

        if mode == Mode::Pdf {
            let opts = pdf_options.expect("pdf options");
            if opts.single_page {
                let size = cdp
                    .evaluate(
                        "(() => { const d = document.documentElement; const b = document.body; \
                         return {width: Math.max(d.scrollWidth, b ? b.scrollWidth : 0, window.innerWidth), \
                         height: Math.max(d.scrollHeight, b ? b.scrollHeight : 0, window.innerHeight)}; })()",
                        "singlePage",
                    )
                    .await?;
                let content_width = size.get("width").and_then(Value::as_f64).unwrap_or(0.0);
                let content_height = size.get("height").and_then(Value::as_f64).unwrap_or(0.0);
                if content_width > 0.0 && content_height > 0.0 {
                    opts.fit_single_page(content_width, content_height)?;
                }
            }
            let mut full = cdp.print_pdf(opts, None).await?;
            if opts.single_page {
                let count = pdf_page_count(&full)?;
                if count > 1 {
                    // The measured content size can be one pixel off the internal print layout;
                    // grow once by the observed page count so `singlePage` really gives one page.
                    let factor = count as f64 * 1.05;
                    if opts.landscape {
                        opts.width_in = (opts.width_in * factor).min(199.0);
                    } else {
                        opts.height_in = (opts.height_in * factor).min(199.0);
                    }
                    full = cdp.print_pdf(opts, None).await?;
                }
            }
            let mut bytes = full.clone();
            if let Some(native_pages) = &opts.native_pages {
                let count = pdf_page_count(&full)?;
                native_pages.validate(count)?;
                bytes = cdp.print_pdf(opts, Some(&native_pages.raw)).await?;
            }
            let name = format!("{}.pdf", Uuid::new_v4());
            let path = job.temp.path().join(format!("render-{name}"));
            tokio::fs::write(&path, &bytes)
                .await
                .map_err(|e| Error::Internal(format!("cannot write the rendered PDF: {e}")))?;
            if let Some(stages) = job.field("stages") {
                return apply_stages(job, stages, &name, &path).await;
            }
            return Ok(vec![Output::new(name, path)]);
        }

        let opts = shot_options.expect("screenshot options");
        let mut params = json!({
            "format": opts.format.cdp_name(),
            "optimizeForSpeed": opts.optimize_for_speed,
        });
        if opts.format == ScreenshotFormat::Jpeg {
            params["quality"] = json!(opts.quality);
        }
        if let Some(selector) = &opts.selector {
            let expression = format!(
                "(() => {{ const el = document.querySelector({}); if (!el) return null; \
                 const rect = el.getBoundingClientRect(); const s = getComputedStyle(el); \
                 if (rect.width <= 0 || rect.height <= 0 || s.display === 'none' || s.visibility === 'hidden' || Number(s.opacity) <= 0) return null; \
                 return {{x: rect.left + window.scrollX, y: rect.top + window.scrollY, width: rect.width, height: rect.height}}; }})()",
                serde_json::to_string(selector).unwrap_or_else(|_| "null".into())
            );
            let rect = cdp.evaluate(&expression, "selector").await?;
            let (Some(x), Some(y), Some(width), Some(height)) = (
                rect.get("x").and_then(Value::as_f64),
                rect.get("y").and_then(Value::as_f64),
                rect.get("width").and_then(Value::as_f64),
                rect.get("height").and_then(Value::as_f64),
            ) else {
                return Err(Error::BadRequest(format!(
                    "Invalid form data: form field 'selector' must match a visible element (got '{selector}')"
                )));
            };
            params["clip"] = json!({
                "x": x,
                "y": y,
                "width": width,
                "height": height,
                "scale": 1.0,
            });
        } else if !opts.clip {
            params["captureBeyondViewport"] = json!(true);
        }
        let result = cdp.call("Page.captureScreenshot", params).await?;
        let data = result
            .get("data")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::Unavailable("Obscura returned no screenshot data".into()))?;
        let bytes = BASE64
            .decode(data)
            .map_err(|e| Error::Internal(format!("cannot decode the screenshot: {e}")))?;
        let extension = opts.format.extension();
        let name = format!("{}.{}", Uuid::new_v4(), extension);
        let path = job.temp.path().join(format!("shot-{name}"));
        tokio::fs::write(&path, bytes)
            .await
            .map_err(|e| Error::Internal(format!("cannot write the screenshot: {e}")))?;
        let _ = config;
        Ok(vec![Output::new(name, path)])
    }
}

fn http_status_from_detail(detail: &str) -> Option<u16> {
    let rest = detail.split("HTTP ").nth(1)?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    if digits.len() != 3 {
        return None;
    }
    digits.parse().ok()
}

fn pdf_page_count(bytes: &[u8]) -> Result<u32, Error> {
    lopdf::Document::load_mem(bytes)
        .map(|doc| doc.get_pages().len() as u32)
        .map_err(|e| Error::Internal(format!("cannot count the rendered PDF pages: {e}")))
}

fn timeout_error(config: &Config) -> Error {
    Error::Timeout(format!(
        "the request took longer than {}",
        humantime::format_duration(config.api_timeout)
    ))
}

fn cancelled_error() -> Error {
    Error::Timeout("the rendering was cancelled".into())
}

async fn apply_stages(
    job: &Job,
    stages: &str,
    rendered_name: &str,
    rendered_path: &Path,
) -> Result<Vec<Output>, Error> {
    let referenced = pdf::pipe_referenced_files(stages)?;
    let mut uploads = Vec::new();
    let mut seen = HashSet::new();
    uploads.push(pdf::OwnedUpload {
        filename: rendered_name.to_string(),
        path: rendered_path.to_path_buf(),
    });
    seen.insert(rendered_name.to_string());
    for upload in &job.uploads {
        let is_pdf = upload.filename.to_ascii_lowercase().ends_with(".pdf");
        if (is_pdf || referenced.contains(&upload.filename)) && seen.insert(upload.filename.clone())
        {
            uploads.push(pdf::OwnedUpload {
                filename: upload.filename.clone(),
                path: upload.path.clone(),
            });
        }
    }
    let mut fields = BTreeMap::new();
    fields.insert("stages".to_string(), stages.to_string());
    let request = pdf::OwnedRequest {
        route: "/forms/pdf/pipe",
        temp: job.temp.path().to_path_buf(),
        uploads,
        fields,
    };
    tokio::task::spawn_blocking(move || pdf::pipe_route_for_render(request))
        .await
        .map_err(|e| Error::Internal(format!("the PDF stage task failed: {e}")))?
}

impl HtmlRenderer for Obscura {
    fn name(&self) -> &'static str {
        "obscura"
    }

    fn capabilities(&self) -> RenderCapabilities {
        RenderCapabilities {
            pdf: true,
            screenshots: true,
            headers_and_footers: false,
            css_page_size: false,
            tagged_pdf: false,
            bookmarks: false,
            transparent_pdf: false,
        }
    }

    fn render<'a>(
        &'a self,
        job: &'a Job,
        config: &'a Config,
        cancel: CancellationToken,
    ) -> RenderFuture<'a> {
        Box::pin(async move {
            let _slot: Slot = self.queue.acquire()?;
            let first = tokio::select! {
                _ = cancel.cancelled() => Err(cancelled_error()),
                result = self.render_attempt(job, config, &cancel) => result,
            };
            match first {
                Ok(outputs) => Ok(outputs),
                Err(Error::Unavailable(_)) if !cancel.is_cancelled() => {
                    // shortcut: one restart per request, add backoff if the renderer flaps.
                    self.reset_process().await;
                    let second = tokio::select! {
                        _ = cancel.cancelled() => Err(cancelled_error()),
                        result = self.render_attempt(job, config, &cancel) => result,
                    };
                    match second {
                        Ok(outputs) => Ok(outputs),
                        Err(Error::Unavailable(message)) => Err(Error::Unavailable(message)),
                        Err(other) => Err(other),
                    }
                }
                Err(other) => Err(other),
            }
        })
    }
}

#[derive(Debug, Deserialize)]
struct ReadyInfo {
    #[serde(default = "default_host")]
    host: String,
    port: u16,
    websocket_path: String,
}

fn default_host() -> String {
    "127.0.0.1".into()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Pdf,
    Screenshot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SourceKind {
    Html,
    Markdown,
    Url,
}

#[derive(Debug, Clone)]
enum AssetBody {
    Bytes(Vec<u8>),
    Path(PathBuf),
}

#[derive(Debug, Clone)]
struct LocalAsset {
    body: AssetBody,
    content_type: String,
}

#[derive(Debug)]
struct Source {
    local: HashMap<String, LocalAsset>,
    local_enabled: bool,
    url: Option<String>,
}

impl Source {
    fn prepare(job: &Job, kind: SourceKind) -> Result<Self, Error> {
        if kind == SourceKind::Url {
            let raw = job.field("url").ok_or_else(|| {
                Error::BadRequest("Invalid form data: form field 'url' is required".into())
            })?;
            let parsed = reqwest::Url::parse(raw.trim()).map_err(|_| {
                Error::BadRequest(format!(
                    "Invalid form data: form field 'url' is invalid (got '{raw}', want an http or https URL)"
                ))
            })?;
            if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
                return Err(Error::BadRequest(format!(
                    "Invalid form data: form field 'url' is invalid (got '{raw}', want an http or https URL)"
                )));
            }
            return Ok(Self {
                local: HashMap::new(),
                local_enabled: false,
                url: Some(parsed.to_string()),
            });
        }
        let mut uploads_by_name = HashMap::new();
        for upload in &job.uploads {
            uploads_by_name
                .entry(upload.filename.clone())
                .or_insert_with(|| upload.path.clone());
        }
        let index_path = uploads_by_name.get("index.html").ok_or_else(|| {
            Error::BadRequest(
                "Invalid form data: form field 'files' must include 'index.html'".into(),
            )
        })?;
        let raw = std::fs::read_to_string(index_path).map_err(|e| {
            Error::BadRequest(format!(
                "Invalid form data: 'index.html' is not readable UTF-8 ({e})"
            ))
        })?;
        // shortcut: CSS compatibility pass only runs on uploaded HTML/Markdown; remote URL pages
        // are rendered as served, upgrade by rewriting the response document if needed.
        let html = match kind {
            SourceKind::Html => raw,
            SourceKind::Markdown => markdown::render_template(&raw, &uploads_by_name)?,
            SourceKind::Url => unreachable!(),
        };
        let html = css::rewrite_html(&html);
        let mut local = HashMap::new();
        for upload in &job.uploads {
            let content_type = mime_guess::from_path(&upload.filename)
                .first_or_octet_stream()
                .to_string();
            local.insert(
                upload.filename.clone(),
                LocalAsset {
                    body: AssetBody::Path(upload.path.clone()),
                    content_type,
                },
            );
        }
        local.insert(
            "index.html".into(),
            LocalAsset {
                body: AssetBody::Bytes(html.into_bytes()),
                content_type: "text/html; charset=utf-8".into(),
            },
        );
        Ok(Self {
            local,
            local_enabled: true,
            url: None,
        })
    }
}

#[derive(Debug, Clone)]
struct ScopedHeader {
    name: String,
    value: String,
    scope: Regex,
}

#[derive(Debug)]
struct CommonOptions {
    skip_network_idle: bool,
    skip_network_almost_idle: bool,
    wait_delay: Option<Duration>,
    wait_for_selector: Option<String>,
    wait_for_expression: Option<String>,
    wait_for_window_status: Option<String>,
    fail_on_http: Vec<StatusSelector>,
    fail_on_resource_http: Vec<StatusSelector>,
    ignore_resource_domains: Vec<String>,
    fail_on_resource_loading_failed: bool,
    fail_on_console_exceptions: bool,
    fail_on_console_message_types: Vec<String>,
    cookies: Vec<Value>,
    unscoped_headers: BTreeMap<String, String>,
    scoped_headers: Vec<ScopedHeader>,
    user_agent: Option<String>,
    media_features: Vec<Value>,
    expected_media: &'static str,
    omit_background: bool,
}

impl CommonOptions {
    fn parse(job: &Job, config: &Config, mode: Mode) -> Result<Self, Error> {
        let skip_network_idle = opt_bool(job, "skipNetworkIdleEvent")?.unwrap_or(true);
        let skip_network_almost_idle = opt_bool(job, "skipNetworkAlmostIdleEvent")?.unwrap_or(true);
        let wait_delay = match job.field("waitDelay") {
            Some(raw) => {
                let duration = humantime::parse_duration(raw.trim()).map_err(|_| {
                    Error::BadRequest(format!(
                        "Invalid form data: form field 'waitDelay' is invalid (got '{raw}', want a duration such as 2s or 500ms)"
                    ))
                })?;
                if duration >= config.api_timeout {
                    return Err(Error::BadRequest(format!(
                        "Invalid form data: form field 'waitDelay' is invalid (got '{raw}', must be shorter than --api-timeout)"
                    )));
                }
                Some(duration)
            }
            None => None,
        };
        let wait_for_selector = opt_non_empty(job, "waitForSelector")?;
        let wait_for_expression = opt_non_empty(job, "waitForExpression")?;
        let wait_for_window_status = job.field("waitForWindowStatus").map(str::to_string);
        let fail_on_http = parse_status_selectors(job, "failOnHttpStatusCodes", &[499, 599])?;
        let fail_on_resource_http =
            parse_status_selectors(job, "failOnResourceHttpStatusCodes", &[])?;
        let ignore_resource_domains = parse_string_array(job, "ignoreResourceHttpStatusDomains")?
            .into_iter()
            .map(|d| d.to_ascii_lowercase())
            .collect();
        let fail_on_resource_loading_failed =
            opt_bool(job, "failOnResourceLoadingFailed")?.unwrap_or(false);
        let fail_on_console_exceptions = opt_bool(job, "failOnConsoleExceptions")?.unwrap_or(false);
        let fail_on_console_message_types = parse_console_types(job)?;
        let cookies = parse_cookies(job)?;
        let (unscoped_headers, scoped_headers) = parse_headers(job)?;
        let user_agent = opt_non_empty(job, "userAgent")?;
        let expected_media = if mode == Mode::Pdf { "print" } else { "screen" };
        if let Some(raw) = job.field("emulatedMediaType") {
            let lower = raw.trim().to_ascii_lowercase();
            if !matches!(lower.as_str(), "screen" | "print") {
                return Err(Error::BadRequest(format!(
                    "Invalid form data: form field 'emulatedMediaType' is invalid (got '{raw}', want 'screen' or 'print')"
                )));
            }
            if lower != expected_media {
                return Err(Error::Unimplemented(format!(
                    "Invalid form data: form field 'emulatedMediaType' value '{raw}' is part of the \
                     Gotenberg contract but Obscura 0.2.9 cannot emulate it on this route (renders in '{expected_media}' media): no conversion was attempted"
                )));
            }
        }
        let media_features = parse_media_features(job)?;
        let omit_background = opt_bool(job, "omitBackground")?.unwrap_or(false);
        if omit_background && mode == Mode::Pdf {
            return Err(Error::Unimplemented(
                "Invalid form data: form field 'omitBackground' is part of the Gotenberg contract \
                 but Obscura 0.2.9 raster PDFs are opaque: no conversion was attempted"
                    .into(),
            ));
        }
        Ok(Self {
            skip_network_idle,
            skip_network_almost_idle,
            wait_delay,
            wait_for_selector,
            wait_for_expression,
            wait_for_window_status,
            fail_on_http,
            fail_on_resource_http,
            ignore_resource_domains,
            fail_on_resource_loading_failed,
            fail_on_console_exceptions,
            fail_on_console_message_types,
            cookies,
            unscoped_headers,
            scoped_headers,
            user_agent,
            media_features,
            expected_media,
            omit_background,
        })
    }
}

#[derive(Debug, Clone, Copy)]
enum StatusSelector {
    Exact(u16),
    HundredRange(u16, u16),
}

impl StatusSelector {
    fn matches(self, status: u16) -> bool {
        match self {
            Self::Exact(value) => status == value,
            Self::HundredRange(low, high) => (low..=high).contains(&status),
        }
    }
}

fn parse_status_selectors(
    job: &Job,
    field: &str,
    default: &[i64],
) -> Result<Vec<StatusSelector>, Error> {
    let values: Vec<i64> = match job.field(field) {
        Some(raw) => {
            let parsed: Value = serde_json::from_str(raw).map_err(|e| {
                Error::BadRequest(format!(
                    "Invalid form data: form field '{field}' is invalid (not JSON: {e})"
                ))
            })?;
            let array = parsed.as_array().ok_or_else(|| {
                Error::BadRequest(format!(
                    "Invalid form data: form field '{field}' is invalid (want a JSON array of HTTP status codes)"
                ))
            })?;
            let mut out = Vec::with_capacity(array.len());
            for item in array {
                let Some(number) = item.as_i64() else {
                    return Err(Error::BadRequest(format!(
                        "Invalid form data: form field '{field}' is invalid (want a JSON array of HTTP status codes)"
                    )));
                };
                out.push(number);
            }
            out
        }
        None => default.to_vec(),
    };
    let mut selectors = Vec::with_capacity(values.len());
    for value in values {
        if !(100..=599).contains(&value) {
            return Err(Error::BadRequest(format!(
                "Invalid form data: form field '{field}' is invalid (status code {value} is outside 100-599)"
            )));
        }
        if value % 100 == 99 {
            selectors.push(StatusSelector::HundredRange(
                (value - 99) as u16,
                value as u16,
            ));
        } else {
            selectors.push(StatusSelector::Exact(value as u16));
        }
    }
    Ok(selectors)
}

fn parse_string_array(job: &Job, field: &str) -> Result<Vec<String>, Error> {
    let Some(raw) = job.field(field) else {
        return Ok(Vec::new());
    };
    let parsed: Value = serde_json::from_str(raw).map_err(|e| {
        Error::BadRequest(format!(
            "Invalid form data: form field '{field}' is invalid (not JSON: {e})"
        ))
    })?;
    let array = parsed.as_array().ok_or_else(|| {
        Error::BadRequest(format!(
            "Invalid form data: form field '{field}' is invalid (want a JSON array of strings)"
        ))
    })?;
    let mut out = Vec::with_capacity(array.len());
    for item in array {
        let Some(text) = item.as_str() else {
            return Err(Error::BadRequest(format!(
                "Invalid form data: form field '{field}' is invalid (want a JSON array of strings)"
            )));
        };
        out.push(text.to_string());
    }
    Ok(out)
}

fn parse_console_types(job: &Job) -> Result<Vec<String>, Error> {
    let allowed = ["log", "debug", "info", "warning", "error", "assert"];
    let values = parse_string_array(job, "failOnConsoleMessageTypes")?;
    for value in &values {
        if !allowed.contains(&value.as_str()) {
            return Err(Error::BadRequest(format!(
                "Invalid form data: form field 'failOnConsoleMessageTypes' is invalid (got '{value}', want log, debug, info, warning, error or assert)"
            )));
        }
    }
    Ok(values)
}

fn parse_cookies(job: &Job) -> Result<Vec<Value>, Error> {
    let Some(raw) = job.field("cookies") else {
        return Ok(Vec::new());
    };
    let parsed: Value = serde_json::from_str(raw).map_err(|e| {
        Error::BadRequest(format!(
            "Invalid form data: form field 'cookies' is invalid (not JSON: {e})"
        ))
    })?;
    let array = parsed.as_array().ok_or_else(|| {
        Error::BadRequest(
            "Invalid form data: form field 'cookies' is invalid (want a JSON array of cookies)"
                .into(),
        )
    })?;
    let mut cookies = Vec::with_capacity(array.len());
    for item in array {
        let object = item.as_object().ok_or_else(cookie_error)?;
        let name = object
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        let value = object.get("value").and_then(Value::as_str);
        let domain = object
            .get("domain")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        let (Some(name), Some(value), Some(domain)) = (name, value, domain) else {
            return Err(cookie_error());
        };
        let mut cookie = json!({
            "name": name,
            "value": value,
            "domain": domain,
            "path": object.get("path").and_then(Value::as_str).unwrap_or("/"),
        });
        for (field, key) in [("secure", "secure"), ("httpOnly", "httpOnly")] {
            if let Some(v) = object.get(field) {
                let Some(flag) = v.as_bool() else {
                    return Err(cookie_error());
                };
                cookie[key] = json!(flag);
            }
        }
        if let Some(same_site) = object.get("sameSite") {
            let Some(text) = same_site.as_str() else {
                return Err(cookie_error());
            };
            let normalized = match text {
                "Strict" | "Lax" | "None" => text,
                _ => {
                    return Err(Error::BadRequest(format!(
                        "Invalid form data: form field 'cookies' is invalid (sameSite '{text}' must be Strict, Lax or None)"
                    )));
                }
            };
            cookie["sameSite"] = json!(normalized);
        }
        cookies.push(cookie);
    }
    Ok(cookies)
}

fn cookie_error() -> Error {
    Error::BadRequest(
        "Invalid form data: form field 'cookies' is invalid (want objects with name, value and domain)"
            .into(),
    )
}

fn parse_headers(job: &Job) -> Result<(BTreeMap<String, String>, Vec<ScopedHeader>), Error> {
    let Some(raw) = job.field("extraHttpHeaders") else {
        return Ok((BTreeMap::new(), Vec::new()));
    };
    let parsed: Value = serde_json::from_str(raw).map_err(|e| {
        Error::BadRequest(format!(
            "Invalid form data: form field 'extraHttpHeaders' is invalid (not JSON: {e})"
        ))
    })?;
    let object = parsed.as_object().ok_or_else(|| {
        Error::BadRequest(
            "Invalid form data: form field 'extraHttpHeaders' is invalid (want a JSON object of header names to values)"
                .into(),
        )
    })?;
    if object.len() > 64 {
        return Err(Error::BadRequest(
            "Invalid form data: form field 'extraHttpHeaders' is invalid (at most 64 headers are allowed)"
                .into(),
        ));
    }
    let mut unscoped = BTreeMap::new();
    let mut scoped = Vec::new();
    for (name, value) in object {
        if name.trim().is_empty() {
            return Err(Error::BadRequest(
                "Invalid form data: form field 'extraHttpHeaders' is invalid (header name must not be empty)"
                    .into(),
            ));
        }
        let Some(value) = value.as_str() else {
            return Err(Error::BadRequest(
                "Invalid form data: form field 'extraHttpHeaders' is invalid (header values must be strings)"
                    .into(),
            ));
        };
        if let Some(index) = value.rfind(";scope=") {
            let pattern = &value[index + ";scope=".len()..];
            let scope = Regex::new(pattern).map_err(|e| {
                Error::BadRequest(format!(
                    "Invalid form data: form field 'extraHttpHeaders' is invalid (scope regex '{pattern}': {e})"
                ))
            })?;
            scoped.push(ScopedHeader {
                name: name.clone(),
                value: value[..index].to_string(),
                scope,
            });
        } else {
            unscoped.insert(name.clone(), value.to_string());
        }
    }
    Ok((unscoped, scoped))
}

fn parse_media_features(job: &Job) -> Result<Vec<Value>, Error> {
    let Some(raw) = job.field("emulatedMediaFeatures") else {
        return Ok(Vec::new());
    };
    let parsed: Value = serde_json::from_str(raw).map_err(|e| {
        Error::BadRequest(format!(
            "Invalid form data: form field 'emulatedMediaFeatures' is invalid (not JSON: {e})"
        ))
    })?;
    let object = parsed.as_object().ok_or_else(|| {
        Error::BadRequest(
            "Invalid form data: form field 'emulatedMediaFeatures' is invalid (want a JSON object)"
                .into(),
        )
    })?;
    let mut features = Vec::with_capacity(object.len());
    for (name, value) in object {
        let Some(value) = value.as_str() else {
            return Err(Error::BadRequest(format!(
                "Invalid form data: form field 'emulatedMediaFeatures' is invalid (value for '{name}' must be a string)"
            )));
        };
        let valid = match name.as_str() {
            "prefers-color-scheme" => matches!(value, "dark" | "light" | "no-preference"),
            "prefers-reduced-motion" => matches!(value, "reduce" | "no-preference"),
            _ => {
                return Err(Error::Unimplemented(format!(
                    "Invalid form data: form field 'emulatedMediaFeatures' media feature '{name}' is \
                     part of the Gotenberg contract but is not supported by Obscura 0.2.9: no conversion was attempted"
                )));
            }
        };
        if !valid {
            return Err(Error::BadRequest(format!(
                "Invalid form data: form field 'emulatedMediaFeatures' is invalid (value '{value}' is invalid for '{name}')"
            )));
        }
        features.push(json!({"name": name, "value": value}));
    }
    Ok(features)
}

#[derive(Debug)]
struct PdfOptions {
    width_in: f64,
    height_in: f64,
    margin_top: f64,
    margin_bottom: f64,
    margin_left: f64,
    margin_right: f64,
    landscape: bool,
    scale: f64,
    print_background: bool,
    single_page: bool,
    native_pages: Option<NativePages>,
}

impl PdfOptions {
    fn parse(job: &Job) -> Result<Self, Error> {
        let (mut width_in, mut height_in) = (8.5, 11.0);
        if let Some(raw) = job.field("paperSize") {
            let (w, h) = parse_paper_size(raw)?;
            width_in = w;
            height_in = h;
        }
        if let Some(raw) = job.field("paperWidth") {
            width_in = parse_length_field("paperWidth", raw)?;
        }
        if let Some(raw) = job.field("paperHeight") {
            height_in = parse_length_field("paperHeight", raw)?;
        }
        if width_in <= 0.0 || width_in > 200.0 || height_in <= 0.0 || height_in > 200.0 {
            return Err(Error::BadRequest(format!(
                "Invalid form data: paper dimensions must be between 0 and 200 inches (got {width_in}in x {height_in}in)"
            )));
        }
        let mut margin_top = 0.39;
        let mut margin_bottom = 0.39;
        let mut margin_left = 0.39;
        let mut margin_right = 0.39;
        for (field, slot) in [
            ("marginTop", &mut margin_top),
            ("marginBottom", &mut margin_bottom),
            ("marginLeft", &mut margin_left),
            ("marginRight", &mut margin_right),
        ] {
            if let Some(raw) = job.field(field) {
                *slot = parse_length_field(field, raw)?;
            }
        }
        for (field, value) in [
            ("marginTop", margin_top),
            ("marginBottom", margin_bottom),
            ("marginLeft", margin_left),
            ("marginRight", margin_right),
        ] {
            if value < 0.0 {
                return Err(Error::BadRequest(format!(
                    "Invalid form data: form field '{field}' is invalid (got a negative margin)"
                )));
            }
        }
        if margin_left + margin_right >= width_in || margin_top + margin_bottom >= height_in {
            return Err(Error::BadRequest(
                "Invalid form data: margins leave no printable area on the page".into(),
            ));
        }
        let scale = match job.field("scale") {
            Some(raw) => {
                let value: f64 = raw.trim().parse().map_err(|_| {
                    Error::BadRequest(format!(
                        "Invalid form data: form field 'scale' is invalid (got '{raw}', want a number between 0.1 and 2)"
                    ))
                })?;
                if !(0.1..=2.0).contains(&value) || !value.is_finite() {
                    return Err(Error::BadRequest(format!(
                        "Invalid form data: form field 'scale' is invalid (got '{raw}', want a number between 0.1 and 2)"
                    )));
                }
                value
            }
            None => 1.0,
        };
        let landscape = opt_bool(job, "landscape")?.unwrap_or(false);
        let print_background = opt_bool(job, "printBackground")?.unwrap_or(false);
        let prefer_css_page_size = opt_bool(job, "preferCssPageSize")?.unwrap_or(false);
        if prefer_css_page_size {
            return Err(Error::Unimplemented(
                "Invalid form data: form field 'preferCssPageSize' is part of the Gotenberg \
                 contract but Obscura 0.2.9 does not support CSS @page sizing: no conversion was attempted"
                    .into(),
            ));
        }
        let native_tagged_pdf = opt_bool(job, "nativeTaggedPdf")?.unwrap_or(false);
        if native_tagged_pdf {
            return Err(Error::Unimplemented(
                "Invalid form data: form field 'nativeTaggedPdf' is part of the Gotenberg contract \
                 but Obscura 0.2.9 cannot write tagged PDFs: no conversion was attempted"
                    .into(),
            ));
        }
        let native_bookmarks = opt_bool(job, "nativeBookmarks")?.unwrap_or(false);
        if native_bookmarks {
            return Err(Error::Unimplemented(
                "Invalid form data: form field 'nativeBookmarks' is part of the Gotenberg contract \
                 but Obscura 0.2.9 does not build PDF outlines: no conversion was attempted"
                    .into(),
            ));
        }
        let single_page = opt_bool(job, "singlePage")?.unwrap_or(false);
        let native_pages = match job.field("nativePages") {
            Some(raw) => Some(NativePages::parse(raw)?),
            None => None,
        };
        Ok(Self {
            width_in,
            height_in,
            margin_top,
            margin_bottom,
            margin_left,
            margin_right,
            landscape,
            scale,
            print_background,
            single_page,
            native_pages,
        })
    }

    fn fit_single_page(&mut self, content_width: f64, content_height: f64) -> Result<(), Error> {
        let (oriented_width, margin_lr, margin_tb) = if self.landscape {
            (
                self.height_in,
                self.margin_top + self.margin_bottom,
                self.margin_left + self.margin_right,
            )
        } else {
            (
                self.width_in,
                self.margin_left + self.margin_right,
                self.margin_top + self.margin_bottom,
            )
        };
        let printable_width = oriented_width - margin_lr;
        if printable_width <= 0.0 || content_width <= 0.0 || content_height <= 0.0 {
            return Ok(());
        }
        let needed_oriented_height =
            margin_tb + content_height * (printable_width / content_width) * self.scale;
        if !needed_oriented_height.is_finite() || needed_oriented_height > 200.0 {
            return Err(Error::TooLarge(
                "Invalid form data: form field 'singlePage' would need a page taller than 200 inches".into(),
            ));
        }
        if self.landscape {
            self.width_in = needed_oriented_height;
        } else {
            self.height_in = needed_oriented_height;
        }
        Ok(())
    }
}

#[derive(Debug)]
struct NativePages {
    raw: String,
    ranges: Vec<(Option<u32>, Option<u32>)>,
}

impl NativePages {
    fn parse(raw: &str) -> Result<Self, Error> {
        let raw_trimmed = raw.trim();
        if raw_trimmed.is_empty() {
            return Err(native_pages_error("expected pages such as 1-5, 8, 11-13"));
        }
        let mut ranges = Vec::new();
        for part in raw_trimmed.split(',') {
            let part = part.trim();
            if part.is_empty() {
                return Err(native_pages_error("empty range"));
            }
            let parse_page = |text: &str| -> Result<Option<u32>, Error> {
                let text = text.trim();
                if text.is_empty() {
                    return Ok(None);
                }
                let page: u32 = text
                    .parse()
                    .ok()
                    .filter(|page: &u32| *page > 0)
                    .ok_or_else(|| native_pages_error("pages are 1-based integers"))?;
                Ok(Some(page))
            };
            if let Some((start, end)) = part.split_once('-') {
                if end.contains('-') {
                    return Err(native_pages_error("invalid range"));
                }
                let start = parse_page(start)?;
                let end = parse_page(end)?;
                if start.is_none() && end.is_none() {
                    return Err(native_pages_error("range '-' is empty"));
                }
                if let (Some(start), Some(end)) = (start, end)
                    && start > end
                {
                    return Err(native_pages_error("descending range"));
                }
                ranges.push((start, end));
            } else {
                let page = parse_page(part)?.ok_or_else(|| native_pages_error("empty page"))?;
                ranges.push((Some(page), Some(page)));
            }
        }
        Ok(Self {
            raw: raw_trimmed.to_string(),
            ranges,
        })
    }

    fn validate(&self, page_count: u32) -> Result<(), Error> {
        for (start, end) in &self.ranges {
            if let Some(start) = start
                && *start > page_count
            {
                return Err(native_pages_error(&format!(
                    "page {start} is past the last page {page_count}"
                )));
            }
            if let Some(end) = end
                && *end > page_count
            {
                return Err(native_pages_error(&format!(
                    "page {end} is past the last page {page_count}"
                )));
            }
        }
        Ok(())
    }
}

fn native_pages_error(reason: &str) -> Error {
    Error::BadRequest(format!(
        "Invalid form data: form field 'nativePages' is invalid ({reason})"
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScreenshotFormat {
    Png,
    Jpeg,
    Webp,
}

impl ScreenshotFormat {
    fn cdp_name(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpeg",
            Self::Webp => "webp",
        }
    }

    fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpeg",
            Self::Webp => "webp",
        }
    }
}

#[derive(Debug)]
struct ScreenshotOptions {
    format: ScreenshotFormat,
    quality: i64,
    width: i64,
    height: i64,
    clip: bool,
    selector: Option<String>,
    device_scale_factor: f64,
    optimize_for_speed: bool,
}

impl ScreenshotOptions {
    fn parse(job: &Job) -> Result<Self, Error> {
        let format = match job.field("format") {
            Some(raw) => match raw.trim().to_ascii_lowercase().as_str() {
                "png" => ScreenshotFormat::Png,
                "jpeg" => ScreenshotFormat::Jpeg,
                "webp" => ScreenshotFormat::Webp,
                other => {
                    return Err(Error::BadRequest(format!(
                        "Invalid form data: form field 'format' is invalid (got '{other}', want png, jpeg or webp)"
                    )));
                }
            },
            None => ScreenshotFormat::Png,
        };
        let quality = match job.field("quality") {
            Some(raw) => {
                let value: i64 = raw.trim().parse().map_err(|_| {
                    Error::BadRequest(format!(
                        "Invalid form data: form field 'quality' is invalid (got '{raw}', want an integer from 1 to 100)"
                    ))
                })?;
                if !(1..=100).contains(&value) {
                    return Err(Error::BadRequest(format!(
                        "Invalid form data: form field 'quality' is invalid (got '{raw}', want an integer from 1 to 100)"
                    )));
                }
                value
            }
            None => 100,
        };
        let width = parse_positive_dimension(job, "width", 800)?;
        let height = parse_positive_dimension(job, "height", 600)?;
        let clip = opt_bool(job, "clip")?.unwrap_or(false);
        let selector = opt_non_empty(job, "selector")?;
        let device_scale_factor = match job.field("deviceScaleFactor") {
            Some(raw) => {
                let value: f64 = raw.trim().parse().map_err(|_| {
                    Error::BadRequest(format!(
                        "Invalid form data: form field 'deviceScaleFactor' is invalid (got '{raw}', want a positive number)"
                    ))
                })?;
                if !value.is_finite() || value <= 0.0 {
                    return Err(Error::BadRequest(format!(
                        "Invalid form data: form field 'deviceScaleFactor' is invalid (got '{raw}', want a positive number)"
                    )));
                }
                value
            }
            None => 1.0,
        };
        let optimize_for_speed = opt_bool(job, "optimizeForSpeed")?.unwrap_or(false);
        Ok(Self {
            format,
            quality,
            width,
            height,
            clip,
            selector,
            device_scale_factor,
            optimize_for_speed,
        })
    }
}

fn parse_positive_dimension(job: &Job, field: &str, default: i64) -> Result<i64, Error> {
    let Some(raw) = job.field(field) else {
        return Ok(default);
    };
    let value: i64 = raw.trim().parse().map_err(|_| {
        Error::BadRequest(format!(
            "Invalid form data: form field '{field}' is invalid (got '{raw}', want a positive integer)"
        ))
    })?;
    if value <= 0 || value > 10_000_000 {
        return Err(Error::BadRequest(format!(
            "Invalid form data: form field '{field}' is invalid (got '{raw}', want a positive integer)"
        )));
    }
    Ok(value)
}

fn parse_paper_size(raw: &str) -> Result<(f64, f64), Error> {
    let (w, h) = match raw.trim().to_ascii_lowercase().as_str() {
        "a0" => (841.0, 1189.0),
        "a1" => (594.0, 841.0),
        "a2" => (420.0, 594.0),
        "a3" => (297.0, 420.0),
        "a4" => (210.0, 297.0),
        "a5" => (148.0, 210.0),
        "b4" => (250.0, 353.0),
        "b5" => (176.0, 250.0),
        "letter" => return Ok((8.5, 11.0)),
        "legal" => return Ok((8.5, 14.0)),
        "tabloid" => return Ok((11.0, 17.0)),
        _ => {
            return Err(Error::BadRequest(format!(
                "Invalid form data: form field 'paperSize' is invalid (got '{raw}', want A0, A1, A2, A3, A4, A5, B4, B5, Letter, Legal or Tabloid)"
            )));
        }
    };
    Ok((w / 25.4, h / 25.4))
}

fn parse_length_field(field: &str, raw: &str) -> Result<f64, Error> {
    let text = raw.trim();
    let split = text
        .find(|c: char| c.is_ascii_alphabetic())
        .unwrap_or(text.len());
    let (number, unit) = text.split_at(split);
    let number: f64 = number
        .trim()
        .parse()
        .map_err(|_| length_error(field, raw))?;
    let factor = match unit.trim().to_ascii_lowercase().as_str() {
        "" | "in" => 1.0,
        "cm" => 1.0 / 2.54,
        "mm" => 1.0 / 25.4,
        "pt" => 1.0 / 72.0,
        "px" => 1.0 / 96.0,
        "pc" => 1.0 / 6.0,
        "q" => 1.0 / 101.6,
        _ => return Err(length_error(field, raw)),
    };
    if !number.is_finite() || number < 0.0 {
        return Err(length_error(field, raw));
    }
    Ok(number * factor)
}

fn length_error(field: &str, raw: &str) -> Error {
    Error::BadRequest(format!(
        "Invalid form data: form field '{field}' is invalid (got '{raw}', want a non-negative length such as 210mm or 8.5in)"
    ))
}

fn opt_bool(job: &Job, field: &str) -> Result<Option<bool>, Error> {
    let Some(raw) = job.field(field) else {
        return Ok(None);
    };
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "t" | "true" => Ok(Some(true)),
        "0" | "f" | "false" => Ok(Some(false)),
        _ => Err(Error::BadRequest(format!(
            "Invalid form data: form field '{field}' is invalid (got '{raw}', want a boolean)"
        ))),
    }
}

fn opt_non_empty(job: &Job, field: &str) -> Result<Option<String>, Error> {
    let Some(raw) = job.field(field) else {
        return Ok(None);
    };
    if raw.trim().is_empty() {
        return Err(Error::BadRequest(format!(
            "Invalid form data: form field '{field}' is invalid (must not be empty)"
        )));
    }
    Ok(Some(raw.to_string()))
}

/// One CDP connection and its `BrowserContext`. Dropping it without `dispose` spawns a
/// best-effort cleanup task, so a cancelled request never leaks a browser context.
struct Cdp {
    ws: Option<Ws>,
    next_id: u64,
    deadline: tokio::time::Instant,
    cancel: CancellationToken,
    session_id: Option<String>,
    context_id: Option<String>,
    target_id: Option<String>,
    local: HashMap<String, LocalAsset>,
    local_enabled: bool,
    main_url: String,
    unscoped_headers: BTreeMap<String, String>,
    scoped_headers: Vec<ScopedHeader>,
    stats: Stats,
    requests: HashMap<String, (String, String)>,
}

impl fmt::Debug for Cdp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Cdp")
            .field("session_id", &self.session_id)
            .field("context_id", &self.context_id)
            .finish()
    }
}

#[derive(Debug, Default)]
struct Stats {
    document_statuses: Vec<(String, u16)>,
    resource_statuses: Vec<(String, u16)>,
    loading_failures: Vec<(String, String)>,
    console_exceptions: Vec<String>,
    console_messages: Vec<(String, String)>,
}

impl Cdp {
    #[allow(clippy::too_many_arguments)]
    fn new(
        ws: Ws,
        deadline: tokio::time::Instant,
        cancel: CancellationToken,
        local: HashMap<String, LocalAsset>,
        local_enabled: bool,
        main_url: Option<String>,
        unscoped_headers: BTreeMap<String, String>,
        scoped_headers: Vec<ScopedHeader>,
    ) -> Self {
        Self {
            ws: Some(ws),
            next_id: 1,
            deadline,
            cancel,
            session_id: None,
            context_id: None,
            target_id: None,
            local,
            local_enabled,
            main_url: main_url.unwrap_or_default(),
            unscoped_headers,
            scoped_headers,
            stats: Stats::default(),
            requests: HashMap::new(),
        }
    }

    fn reset_stats(&mut self) {
        self.stats = Stats::default();
    }

    async fn dispose(&mut self) {
        if self.ws.is_none() || self.context_id.is_none() {
            return;
        }
        let context = self.context_id.clone().unwrap_or_default();
        if self
            .call_browser(
                "Target.disposeBrowserContext",
                json!({"browserContextId": context}),
            )
            .await
            .is_ok()
        {
            self.context_id = None;
            self.target_id = None;
            self.session_id = None;
            if let Some(mut ws) = self.ws.take() {
                let _ = ws.close(None).await;
            }
        }
    }

    async fn call(&mut self, method: &str, params: Value) -> Result<Value, Error> {
        let session = self.session_id.clone();
        self.call_with_session(method, params, session.as_deref())
            .await
    }

    async fn call_browser(&mut self, method: &str, params: Value) -> Result<Value, Error> {
        self.call_with_session(method, params, None).await
    }

    async fn call_with_session(
        &mut self,
        method: &str,
        params: Value,
        session: Option<&str>,
    ) -> Result<Value, Error> {
        let id = self.send_request(method, params, session).await?;
        loop {
            let Some(message) = self.next_message(self.deadline).await? else {
                return Err(Error::Timeout(format!(
                    "the renderer did not answer {method} before the request budget ran out"
                )));
            };
            if let Some(message_id) = message.get("id").and_then(Value::as_u64) {
                if message_id != id {
                    continue;
                }
                if let Some(error) = message.get("error") {
                    return Err(map_cdp_error(method, error));
                }
                return Ok(message.get("result").cloned().unwrap_or(Value::Null));
            }
            if let Some(event_method) = message
                .get("method")
                .and_then(Value::as_str)
                .map(str::to_string)
            {
                let params = message.get("params").cloned().unwrap_or(Value::Null);
                self.handle_event(&event_method, &params).await?;
            }
        }
    }

    async fn send_request(
        &mut self,
        method: &str,
        params: Value,
        session: Option<&str>,
    ) -> Result<u64, Error> {
        let id = self.next_id;
        self.next_id += 1;
        let mut message = json!({"id": id, "method": method, "params": params});
        if let Some(session) = session {
            message["sessionId"] = json!(session);
        }
        self.send_text(message.to_string()).await?;
        Ok(id)
    }

    async fn send_no_wait(
        &mut self,
        method: &str,
        params: Value,
        session: Option<&str>,
    ) -> Result<(), Error> {
        let id = self.next_id;
        self.next_id += 1;
        let mut message = json!({"id": id, "method": method, "params": params});
        if let Some(session) = session {
            message["sessionId"] = json!(session);
        }
        self.send_text(message.to_string()).await
    }

    async fn send_text(&mut self, text: String) -> Result<(), Error> {
        let ws = self
            .ws
            .as_mut()
            .ok_or_else(|| Error::Unavailable("the Obscura connection is closed".into()))?;
        ws.send(Message::text(text))
            .await
            .map_err(|e| Error::Unavailable(format!("cannot talk to Obscura: {e}")))
    }

    async fn next_message(
        &mut self,
        deadline: tokio::time::Instant,
    ) -> Result<Option<Value>, Error> {
        loop {
            let cancel = self.cancel.clone();
            let ws = self
                .ws
                .as_mut()
                .ok_or_else(|| Error::Unavailable("the Obscura connection is closed".into()))?;
            let outcome = tokio::select! {
                _ = cancel.cancelled() => return Err(cancelled_error()),
                result = tokio::time::timeout_at(deadline, ws.next()) => result,
            };
            let next = match outcome {
                Err(_) => return Ok(None),
                Ok(None) => {
                    return Err(Error::Unavailable(
                        "the Obscura renderer closed the connection".into(),
                    ));
                }
                Ok(Some(Err(e))) => {
                    return Err(Error::Unavailable(format!(
                        "the Obscura connection failed: {e}"
                    )));
                }
                Ok(Some(Ok(message))) => message,
            };
            match next {
                Message::Text(text) => {
                    let value: Value = serde_json::from_str(text.as_str()).map_err(|e| {
                        Error::Unavailable(format!("Obscura sent invalid CDP JSON: {e}"))
                    })?;
                    return Ok(Some(value));
                }
                Message::Close(_) => {
                    return Err(Error::Unavailable(
                        "the Obscura renderer closed the connection".into(),
                    ));
                }
                _ => continue,
            }
        }
    }

    async fn drain_events(&mut self, idle: Duration) -> Result<(), Error> {
        let end = (tokio::time::Instant::now() + idle).min(self.deadline);
        loop {
            if tokio::time::Instant::now() >= end {
                return Ok(());
            }
            let Some(message) = self.next_message(end).await? else {
                return Ok(());
            };
            if message.get("id").is_some() {
                continue;
            }
            if let Some(method) = message
                .get("method")
                .and_then(Value::as_str)
                .map(str::to_string)
            {
                let params = message.get("params").cloned().unwrap_or(Value::Null);
                self.handle_event(&method, &params).await?;
            }
        }
    }

    async fn handle_event(&mut self, method: &str, params: &Value) -> Result<(), Error> {
        match method {
            "Fetch.requestPaused" => self.handle_fetch_paused(params).await?,
            "Network.requestWillBeSent" => {
                if let Some(id) = params.get("requestId").and_then(Value::as_str) {
                    let url = params
                        .pointer("/request/url")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    let kind = params
                        .get("type")
                        .and_then(Value::as_str)
                        .unwrap_or("Other")
                        .to_string();
                    self.requests.insert(id.to_string(), (url, kind));
                }
            }
            "Network.responseReceived" => {
                let status = params
                    .pointer("/response/status")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as u16;
                let url = params
                    .pointer("/response/url")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let kind = params
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("Other");
                if kind == "Document" || url == self.main_url {
                    self.stats.document_statuses.push((url, status));
                } else {
                    self.stats.resource_statuses.push((url, status));
                }
            }
            "Network.loadingFailed" => {
                let id = params
                    .get("requestId")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let error = params
                    .get("errorText")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown error");
                let (url, kind) = self
                    .requests
                    .get(id)
                    .cloned()
                    .unwrap_or_else(|| (String::new(), "Other".into()));
                if kind != "Document" && !url.starts_with("http://gotenberg.local/") {
                    self.stats.loading_failures.push((url, error.to_string()));
                }
            }
            "Runtime.exceptionThrown" => {
                let description = params
                    .pointer("/exceptionDetails/exception/description")
                    .and_then(Value::as_str)
                    .or_else(|| {
                        params
                            .pointer("/exceptionDetails/text")
                            .and_then(Value::as_str)
                    })
                    .unwrap_or("uncaught JavaScript exception");
                self.stats.console_exceptions.push(description.to_string());
            }
            "Runtime.consoleAPICalled" => {
                let kind = params.get("type").and_then(Value::as_str).unwrap_or("log");
                let text = params
                    .get("args")
                    .and_then(Value::as_array)
                    .map(|args| {
                        args.iter()
                            .filter_map(|arg| {
                                arg.get("value")
                                    .and_then(Value::as_str)
                                    .or_else(|| arg.get("description").and_then(Value::as_str))
                            })
                            .collect::<Vec<_>>()
                            .join(" ")
                    })
                    .unwrap_or_default();
                self.stats.console_messages.push((kind.to_string(), text));
            }
            _ => {}
        }
        Ok(())
    }

    async fn handle_fetch_paused(&mut self, params: &Value) -> Result<(), Error> {
        let request_id = params
            .get("requestId")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::Unavailable("Fetch.requestPaused has no requestId".into()))?
            .to_string();
        let url = params
            .pointer("/request/url")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let resource_type = params
            .get("resourceType")
            .and_then(Value::as_str)
            .unwrap_or("Fetch")
            .to_string();
        if let Some(network_id) = params.get("networkId").and_then(Value::as_str) {
            self.requests
                .insert(network_id.to_string(), (url.clone(), resource_type.clone()));
        }
        let is_local = self
            .local_enabled
            .then(|| reqwest::Url::parse(&url).ok())
            .flatten()
            .is_some_and(|parsed| parsed.host_str() == Some("gotenberg.local"));
        let session = self.session_id.clone();
        if is_local {
            let path = reqwest::Url::parse(&url)
                .map(|parsed| parsed.path().to_string())
                .unwrap_or_else(|_| "/".into());
            let decoded = percent_decode(path.trim_start_matches('/'));
            let name = if decoded.is_empty() {
                "index.html".to_string()
            } else {
                decoded
            };
            let asset = self
                .local
                .get(&name)
                .or_else(|| {
                    name.rsplit('/')
                        .next()
                        .and_then(|base| self.local.get(base))
                })
                .cloned();
            let (status, content_type, body) = match asset {
                Some(asset) => {
                    let bytes = match asset.body {
                        AssetBody::Bytes(bytes) => bytes,
                        AssetBody::Path(path) => tokio::fs::read(&path).await.map_err(|e| {
                            Error::Internal(format!("cannot read a local page asset: {e}"))
                        })?,
                    };
                    (200u16, asset.content_type, bytes)
                }
                None => (
                    404u16,
                    "text/plain; charset=utf-8".to_string(),
                    b"Not found".to_vec(),
                ),
            };
            if url == self.main_url || resource_type == "Document" {
                self.stats.document_statuses.push((url.clone(), status));
            } else {
                self.stats.resource_statuses.push((url.clone(), status));
            }
            self.send_no_wait(
                "Fetch.fulfillRequest",
                json!({
                    "requestId": request_id,
                    "responseCode": status,
                    "responseHeaders": [{"name": "Content-Type", "value": content_type}],
                    "body": BASE64.encode(body),
                }),
                session.as_deref(),
            )
            .await?;
            return Ok(());
        }
        let mut headers_override = None;
        let matching: Vec<&ScopedHeader> = self
            .scoped_headers
            .iter()
            .filter(|header| header.scope.is_match(&url))
            .collect();
        if !matching.is_empty() {
            let mut merged: Vec<(String, String)> = params
                .pointer("/request/headers")
                .and_then(Value::as_object)
                .map(|headers| {
                    headers
                        .iter()
                        .filter_map(|(k, v)| v.as_str().map(|v| (k.clone(), v.to_string())))
                        .collect()
                })
                .unwrap_or_default();
            // An explicit continueRequest headers list replaces the fetch client's headers:
            // keep the unscoped extra headers that Network.setExtraHTTPHeaders set.
            for (name, value) in &self.unscoped_headers {
                merged.retain(|(existing, _)| !existing.eq_ignore_ascii_case(name));
                merged.push((name.clone(), value.clone()));
            }
            for header in matching {
                merged.retain(|(name, _)| !name.eq_ignore_ascii_case(&header.name));
                merged.push((header.name.clone(), header.value.clone()));
            }
            headers_override = Some(
                merged
                    .into_iter()
                    .map(|(name, value)| json!({"name": name, "value": value}))
                    .collect::<Vec<_>>(),
            );
        }
        let mut payload = json!({"requestId": request_id});
        if let Some(headers) = headers_override {
            payload["headers"] = json!(headers);
        }
        self.send_no_wait("Fetch.continueRequest", payload, session.as_deref())
            .await
    }

    async fn evaluate(&mut self, expression: &str, field: &str) -> Result<Value, Error> {
        let remaining_ms = self
            .deadline
            .saturating_duration_since(tokio::time::Instant::now())
            .as_millis()
            .clamp(1, 30_000) as u64;
        let result = match self
            .call(
                "Runtime.evaluate",
                json!({
                    "expression": expression,
                    "returnByValue": true,
                    "awaitPromise": true,
                    "timeout": remaining_ms,
                }),
            )
            .await
        {
            Ok(result) => result,
            Err(Error::Unavailable(message)) => return Err(Error::Unavailable(message)),
            Err(Error::Timeout(message)) => return Err(Error::Timeout(message)),
            Err(error) => {
                return Err(Error::BadRequest(format!(
                    "Invalid form data: form field '{field}' is invalid ({})",
                    error.detail()
                )));
            }
        };
        if result.get("exceptionDetails").is_some()
            || result.pointer("/result/subtype").and_then(Value::as_str) == Some("error")
        {
            let detail = result
                .pointer("/exceptionDetails/exception/description")
                .and_then(Value::as_str)
                .or_else(|| {
                    result
                        .pointer("/result/description")
                        .and_then(Value::as_str)
                })
                .unwrap_or("evaluation failed");
            return Err(Error::BadRequest(format!(
                "Invalid form data: form field '{field}' is invalid ({detail})"
            )));
        }
        Ok(result
            .pointer("/result/value")
            .cloned()
            .unwrap_or(Value::Null))
    }

    fn check_page_status(&self, common: &CommonOptions) -> Result<(), Error> {
        for (url, status) in &self.stats.document_statuses {
            if common
                .fail_on_http
                .iter()
                .any(|selector| selector.matches(*status))
            {
                return Err(Error::Conflict(format!(
                    "the page '{url}' answered HTTP {status}, which matches failOnHttpStatusCodes"
                )));
            }
        }
        Ok(())
    }

    fn check_fail_on(&self, common: &CommonOptions) -> Result<(), Error> {
        for (url, status) in &self.stats.resource_statuses {
            if common.ignore_resource_domains.iter().any(|domain| {
                reqwest::Url::parse(url)
                    .ok()
                    .and_then(|parsed| parsed.host_str().map(str::to_ascii_lowercase))
                    .is_some_and(|host| {
                        let domain = domain.trim_start_matches("*.").to_ascii_lowercase();
                        host == domain || host.ends_with(&format!(".{domain}"))
                    })
            }) {
                continue;
            }
            if common
                .fail_on_resource_http
                .iter()
                .any(|selector| selector.matches(*status))
            {
                return Err(Error::Conflict(format!(
                    "the resource '{url}' answered HTTP {status}, which matches failOnResourceHttpStatusCodes"
                )));
            }
        }
        if common.fail_on_resource_loading_failed
            && let Some((url, error)) = self.stats.loading_failures.first()
        {
            let lower = error.to_ascii_lowercase();
            if !lower.contains("timeout") && !lower.contains("timed out") && !lower.contains("cert")
            {
                return Err(Error::Conflict(format!(
                    "the resource '{url}' failed to load: {error}"
                )));
            }
        }
        if common.fail_on_console_exceptions
            && let Some(exception) = self.stats.console_exceptions.first()
        {
            return Err(Error::Conflict(format!(
                "the page threw a JavaScript exception: {exception}"
            )));
        }
        if !common.fail_on_console_message_types.is_empty()
            && let Some((kind, text)) = self.stats.console_messages.iter().find(|(kind, _)| {
                common
                    .fail_on_console_message_types
                    .contains(&kind.to_ascii_lowercase())
            })
        {
            return Err(Error::Conflict(format!(
                "the page wrote a console message of type '{kind}'{}",
                if text.is_empty() {
                    String::new()
                } else {
                    format!(": {text}")
                }
            )));
        }
        Ok(())
    }

    async fn print_pdf(
        &mut self,
        opts: &PdfOptions,
        page_ranges: Option<&str>,
    ) -> Result<Vec<u8>, Error> {
        let mut params = json!({
            "printBackground": opts.print_background,
            "paperWidth": opts.width_in,
            "paperHeight": opts.height_in,
            "marginTop": opts.margin_top,
            "marginBottom": opts.margin_bottom,
            "marginLeft": opts.margin_left,
            "marginRight": opts.margin_right,
            "landscape": opts.landscape,
            "scale": opts.scale,
            "transferMode": "ReturnAsBase64",
        });
        if let Some(ranges) = page_ranges {
            params["pageRanges"] = json!(ranges);
        }
        let result = self.call("Page.printToPDF", params).await?;
        if let Some(ignored) = result
            .get("obscuraIgnoredOptions")
            .and_then(Value::as_array)
        {
            let names: Vec<&str> = ignored.iter().filter_map(Value::as_str).collect();
            if names.contains(&"generateTaggedPDF") {
                return Err(Error::Unimplemented(
                    "Invalid form data: form field 'nativeTaggedPdf' is part of the Gotenberg \
                     contract but Obscura 0.2.9 cannot write tagged PDFs: no conversion was attempted"
                        .into(),
                ));
            }
        }
        let data = result
            .get("data")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::Unavailable("Obscura returned no PDF data".into()))?;
        BASE64
            .decode(data)
            .map_err(|e| Error::Internal(format!("cannot decode the rendered PDF: {e}")))
    }
}

impl Drop for Cdp {
    fn drop(&mut self) {
        let Some(mut ws) = self.ws.take() else {
            return;
        };
        let context_id = self.context_id.take();
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        handle.spawn(async move {
            if let Some(context_id) = context_id {
                let message = json!({
                    "id": 1,
                    "method": "Target.disposeBrowserContext",
                    "params": {"browserContextId": context_id},
                });
                let _ = ws.send(Message::text(message.to_string())).await;
            }
            let _ = ws.close(None).await;
        });
    }
}

fn map_cdp_error(method: &str, error: &Value) -> Error {
    let message = error
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("unknown CDP error")
        .to_string();
    let lower = message.to_ascii_lowercase();
    if lower.contains("private network")
        || lower.contains("allow-private-network")
        || lower.contains("private/internal")
        || lower.contains("access to private")
    {
        return Error::Forbidden(format!("the page could not be loaded: {message}"));
    }
    if lower.contains("no page for session")
        || lower.contains("unknown page session")
        || lower.contains("execution context was destroyed")
    {
        return Error::Unavailable(format!("the Obscura renderer lost the page: {message}"));
    }
    if lower.contains("requires a build with the render feature") {
        return Error::Unimplemented(format!("the renderer cannot render: {message}"));
    }
    match method {
        "Page.navigate" => Error::Internal(format!("the page could not be loaded: {message}")),
        "Page.printToPDF" => {
            if lower.contains("does not yet support") || lower.contains("is not yet supported") {
                Error::Unimplemented(format!(
                    "Invalid form data: the PDF option is part of the Gotenberg contract but is \
                     not supported by Obscura 0.2.9 ({message}): no conversion was attempted"
                ))
            } else if lower.contains("invalid parameters") {
                Error::BadRequest(format!("Invalid form data: {message}"))
            } else {
                Error::Internal(format!("Obscura could not print the page: {message}"))
            }
        }
        "Page.captureScreenshot" => {
            if lower.contains("too large") || lower.contains("exceeds") {
                Error::TooLarge(format!("Invalid form data: {message}"))
            } else if lower.contains("invalid")
                || lower.contains("clip")
                || lower.contains("format")
            {
                Error::BadRequest(format!("Invalid form data: {message}"))
            } else {
                Error::Internal(format!("Obscura could not capture the page: {message}"))
            }
        }
        "Runtime.evaluate" => Error::BadRequest(format!("Invalid form data: {message}")),
        _ => Error::Internal(format!("Obscura rejected {method}: {message}")),
    }
}

async fn sleep_until(
    duration: Duration,
    deadline: tokio::time::Instant,
    cancel: &CancellationToken,
) -> Result<(), Error> {
    if tokio::time::Instant::now() + duration > deadline {
        return Err(Error::Timeout(
            "the request budget ran out before waitDelay".into(),
        ));
    }
    tokio::select! {
        _ = cancel.cancelled() => Err(cancelled_error()),
        _ = tokio::time::sleep(duration) => Ok(()),
    }
}

async fn poll_until(cdp: &mut Cdp, expression: &str, field: &str) -> Result<(), Error> {
    let cancel = cdp.cancel.clone();
    loop {
        let value = cdp.evaluate(expression, field).await?;
        if is_truthy(&value) {
            return Ok(());
        }
        if tokio::time::Instant::now() >= cdp.deadline {
            return Err(Error::Timeout(format!(
                "form field '{field}' did not become true before the request budget ran out"
            )));
        }
        tokio::select! {
            _ = cancel.cancelled() => return Err(cancelled_error()),
            _ = tokio::time::sleep(Duration::from_millis(50)) => {}
        }
    }
}

fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Bool(flag) => *flag,
        Value::Null => false,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(_) => true,
    }
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(hi), Some(lo)) = (hi, lo) {
                out.push((hi * 16 + lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}
