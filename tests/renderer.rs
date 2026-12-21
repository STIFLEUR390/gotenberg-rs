//! Renderer tests: typed validation without Obscura, fake-binary queue/restart behaviour,
//! and real Obscura checks gated behind `OBSCURA_BIN` (or `obscura` on `PATH`).

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use async_tungstenite::tungstenite::Message;
use axum::{
    Router as AxumRouter,
    body::Body,
    extract::{Query, State},
    http::{Request, StatusCode, header},
    routing::get,
};
use clap::Parser;
use futures_util::StreamExt;
use gotenberg_rs::{api, config::Config};
use tower::ServiceExt;

fn config(args: &[&str]) -> Config {
    let mut argv = vec!["gotenberg-rs"];
    argv.extend_from_slice(args);
    Config::parse_from(argv)
}

fn app(args: &[&str]) -> axum::Router {
    api::router(config(args))
}

fn multipart(parts: &[(&str, Option<&str>, &[u8])]) -> (String, Vec<u8>) {
    let boundary = "----gotenberg-rs-renderer";
    let mut body = Vec::new();
    for (name, filename, content) in parts {
        body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        match filename {
            Some(filename) => body.extend_from_slice(
                format!(
                    "Content-Disposition: form-data; name=\"{name}\"; filename=\"{filename}\"\r\n\
                     Content-Type: application/octet-stream\r\n\r\n"
                )
                .as_bytes(),
            ),
            None => body.extend_from_slice(
                format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n").as_bytes(),
            ),
        }
        body.extend_from_slice(content);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), body)
}

fn request(path: &str, parts: &[(&str, Option<&str>, &[u8])]) -> Request<Body> {
    let (content_type, body) = multipart(parts);
    Request::builder()
        .method("POST")
        .uri(path)
        .header(header::CONTENT_TYPE, content_type)
        .body(Body::from(body))
        .unwrap()
}

async fn send(
    app: axum::Router,
    request: Request<Body>,
) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let response = app.oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, headers, body.to_vec())
}

type FormPart<'a> = (&'a str, Option<&'a str>, &'a [u8]);
type ValidationCase<'a> = (&'a str, Vec<FormPart<'a>>, u16, &'a str);

fn write_script(dir: &Path, name: &str, script: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    path
}

fn page_bbox(bytes: &[u8]) -> Vec<f64> {
    let doc = lopdf::Document::load_mem(bytes).unwrap();
    let page_id = *doc.get_pages().values().next().unwrap();
    let page = doc.get_dictionary(page_id).unwrap();
    page.get(b"MediaBox")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_float().unwrap() as f64)
        .collect()
}

fn page_count(bytes: &[u8]) -> usize {
    lopdf::Document::load_mem(bytes).unwrap().get_pages().len()
}

fn local_renderer_bin() -> Option<String> {
    if let Ok(path) = std::env::var("OBSCURA_BIN") {
        if !path.is_empty() {
            return Some(path);
        }
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join("obscura"))
        .find(|candidate| candidate.is_file())
        .map(|candidate| candidate.to_string_lossy().into_owned())
}

#[tokio::test]
async fn render_routes_answer_404_without_a_renderer() {
    let html = b"<html><body>Hello</body></html>";
    for args in [vec![], vec!["--renderer", "none"]] {
        let (status, _, body) = send(
            app(&args),
            request(
                "/forms/chromium/convert/html",
                &[("files", Some("index.html"), html)],
            ),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::NOT_FOUND,
            "{}",
            String::from_utf8_lossy(&body)
        );
        let text = String::from_utf8_lossy(&body);
        assert!(text.contains("Obscura"), "{text}");
    }
}

#[tokio::test]
async fn health_reports_the_renderer_truthfully() {
    let temp = tempfile::TempDir::new().unwrap();
    let fake = write_script(temp.path(), "obscura", "#!/bin/sh\nexit 1\n");
    let (_, _, body) = send(
        app(&[]),
        Request::builder()
            .uri("/health")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["details"]["engines"]["obscura"], "not-implemented");

    let (_, _, body) = send(
        app(&["--renderer-bin", fake.to_str().unwrap()]),
        Request::builder()
            .uri("/health")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["details"]["engines"]["obscura"], "obscura");
}

#[tokio::test]
async fn documented_options_are_validated_before_obscura_is_started() {
    let temp = tempfile::TempDir::new().unwrap();
    let marker = temp.path().join("started");
    let script = format!(
        "#!/bin/sh\necho started >> '{}'\nexit 1\n",
        marker.display()
    );
    let fake = write_script(temp.path(), "obscura", &script);
    let renderer = fake.to_str().unwrap().to_string();
    let args = ["--renderer-bin", renderer.as_str(), "--api-timeout", "1s"];
    let html = b"<html><body>Hello</body></html>";

    let cases: Vec<ValidationCase> = vec![
        (
            "/forms/chromium/convert/html",
            vec![
                ("files", Some("index.html"), html.as_slice()),
                ("scale", None, b"3"),
            ],
            400,
            "scale",
        ),
        (
            "/forms/chromium/convert/html",
            vec![
                ("files", Some("index.html"), html.as_slice()),
                ("paperSize", None, b"A9"),
            ],
            400,
            "paperSize",
        ),
        (
            "/forms/chromium/convert/html",
            vec![
                ("files", Some("index.html"), html.as_slice()),
                ("marginTop", None, b"-1mm"),
            ],
            400,
            "marginTop",
        ),
        (
            "/forms/chromium/convert/html",
            vec![
                ("files", Some("index.html"), html.as_slice()),
                ("waitDelay", None, b"2s"),
            ],
            400,
            "waitDelay",
        ),
        (
            "/forms/chromium/convert/html",
            vec![
                ("files", Some("index.html"), html.as_slice()),
                ("preferCssPageSize", None, b"true"),
            ],
            501,
            "preferCssPageSize",
        ),
        (
            "/forms/chromium/convert/html",
            vec![
                ("files", Some("index.html"), html.as_slice()),
                ("nativeTaggedPdf", None, b"true"),
            ],
            501,
            "nativeTaggedPdf",
        ),
        (
            "/forms/chromium/convert/html",
            vec![
                ("files", Some("index.html"), html.as_slice()),
                ("nativeBookmarks", None, b"true"),
            ],
            501,
            "nativeBookmarks",
        ),
        (
            "/forms/chromium/convert/html",
            vec![
                ("files", Some("index.html"), html.as_slice()),
                ("omitBackground", None, b"true"),
            ],
            501,
            "omitBackground",
        ),
        (
            "/forms/chromium/convert/html",
            vec![
                ("files", Some("index.html"), html.as_slice()),
                ("files", Some("header.html"), b"<div>h</div>".as_slice()),
            ],
            501,
            "header.html",
        ),
        (
            "/forms/chromium/convert/html",
            vec![
                ("files", Some("index.html"), html.as_slice()),
                ("failOnHttpStatusCodes", None, b"not-json"),
            ],
            400,
            "failOnHttpStatusCodes",
        ),
        (
            "/forms/chromium/convert/html",
            vec![
                ("files", Some("index.html"), html.as_slice()),
                ("extraHttpHeaders", None, br#"{"X-A":"v;scope=["}"#),
            ],
            400,
            "extraHttpHeaders",
        ),
        (
            "/forms/chromium/convert/html",
            vec![
                ("files", Some("index.html"), html.as_slice()),
                ("cookies", None, br#"[{"name":"a"}]"#),
            ],
            400,
            "cookies",
        ),
        (
            "/forms/chromium/convert/html",
            vec![
                ("files", Some("index.html"), html.as_slice()),
                ("emulatedMediaType", None, b"screen"),
            ],
            501,
            "emulatedMediaType",
        ),
        (
            "/forms/chromium/convert/html",
            vec![
                ("files", Some("index.html"), html.as_slice()),
                (
                    "emulatedMediaFeatures",
                    None,
                    br#"{"prefers-contrast":"more"}"#,
                ),
            ],
            501,
            "emulatedMediaFeatures",
        ),
        (
            "/forms/chromium/convert/html",
            vec![("files", Some("style.css"), b"body{}".as_slice())],
            400,
            "index.html",
        ),
        (
            "/forms/chromium/convert/html",
            vec![
                ("files", Some("index.html"), html.as_slice()),
                ("stages", None, br#"[{"op":"nope"}]"#),
            ],
            400,
            "unknown stage",
        ),
        (
            "/forms/chromium/convert/html",
            vec![
                ("files", Some("index.html"), html.as_slice()),
                ("stages", None, br#"[{"op":"attach","file":"missing.txt"}]"#),
            ],
            400,
            "missing.txt",
        ),
        (
            "/forms/chromium/convert/url",
            vec![("url", None, b"file:///etc/passwd")],
            400,
            "url",
        ),
        (
            "/forms/chromium/convert/markdown",
            vec![(
                "files",
                Some("index.html"),
                b"<p>{{ .Title }}</p>".as_slice(),
            )],
            400,
            "index.html",
        ),
        (
            "/forms/chromium/convert/markdown",
            vec![(
                "files",
                Some("index.html"),
                b"<p>{{ toHTML \"notes.md\" }}</p>".as_slice(),
            )],
            400,
            "notes.md",
        ),
        (
            "/forms/chromium/screenshot/html",
            vec![
                ("files", Some("index.html"), html.as_slice()),
                ("format", None, b"gif"),
            ],
            400,
            "format",
        ),
        (
            "/forms/chromium/screenshot/html",
            vec![
                ("files", Some("index.html"), html.as_slice()),
                ("quality", None, b"101"),
            ],
            400,
            "quality",
        ),
        (
            "/forms/chromium/screenshot/html",
            vec![
                ("files", Some("index.html"), html.as_slice()),
                ("width", None, b"0"),
            ],
            400,
            "width",
        ),
        (
            "/forms/chromium/screenshot/html",
            vec![
                ("files", Some("index.html"), html.as_slice()),
                ("emulatedMediaType", None, b"print"),
            ],
            501,
            "emulatedMediaType",
        ),
        (
            "/forms/chromium/screenshot/html",
            vec![
                ("files", Some("index.html"), html.as_slice()),
                ("stages", None, b"[]"),
            ],
            400,
            "stages",
        ),
    ];
    for (path, parts, expected_status, needle) in cases {
        let (status, _, body) = send(app(&args), request(path, &parts)).await;
        let text = String::from_utf8_lossy(&body);
        assert_eq!(status.as_u16(), expected_status, "{path} {needle}: {text}");
        assert!(
            text.contains(needle),
            "{path}: expected '{needle}' in {text}"
        );
    }
    assert!(
        !marker.exists(),
        "the renderer was started for invalid input"
    );
}

#[tokio::test]
async fn a_dead_renderer_is_restarted_once_then_answers_503() {
    let temp = tempfile::TempDir::new().unwrap();
    let runs = temp.path().join("runs");
    let script = format!("#!/bin/sh\necho run >> '{}'\nexit 2\n", runs.display());
    let fake = write_script(temp.path(), "obscura", &script);
    let (status, _, body) = send(
        app(&[
            "--renderer-bin",
            fake.to_str().unwrap(),
            "--api-timeout",
            "2s",
        ]),
        request(
            "/forms/chromium/convert/html",
            &[("files", Some("index.html"), b"<h1>x</h1>")],
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::SERVICE_UNAVAILABLE,
        "{}",
        String::from_utf8_lossy(&body)
    );
    let text = String::from_utf8_lossy(&body);
    assert!(text.contains("Obscura"), "{text}");
    let lines = std::fs::read_to_string(&runs).unwrap().lines().count();
    assert_eq!(lines, 2, "one initial attempt plus one restart");
}

#[tokio::test]
async fn a_full_renderer_queue_answers_429_immediately() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (accepted_tx, accepted_rx) = tokio::sync::oneshot::channel::<()>();
    tokio::spawn(async move {
        let mut tx = Some(accepted_tx);
        while let Ok((stream, _)) = listener.accept().await {
            if let Some(channel) = tx.take() {
                let _ = channel.send(());
            }
            // Hold the TCP connection open: the WebSocket handshake never completes.
            tokio::spawn(async move {
                let _stream = stream;
                tokio::time::sleep(Duration::from_secs(5)).await;
            });
        }
    });
    let temp = tempfile::TempDir::new().unwrap();
    let script = format!(
        "#!/bin/sh\nready=''\nwhile [ $# -gt 0 ]; do case \"$1\" in --ready-file) ready=\"$2\"; shift 2;; *) shift;; esac; done\nprintf '{{\"host\":\"127.0.0.1\",\"port\":{},\"websocket_path\":\"/devtools/browser\"}}' > \"$ready\"\nsleep 5\n",
        address.port()
    );
    let fake = write_script(temp.path(), "obscura", &script);
    let renderer = app(&[
        "--renderer-bin",
        fake.to_str().unwrap(),
        "--renderer-max-queue-size",
        "1",
        "--api-timeout",
        "500ms",
    ]);
    let first = tokio::spawn({
        let renderer = renderer.clone();
        async move {
            send(
                renderer,
                request(
                    "/forms/chromium/convert/html",
                    &[("files", Some("index.html"), b"<h1>x</h1>")],
                ),
            )
            .await
            .0
        }
    });
    tokio::time::timeout(Duration::from_secs(5), accepted_rx)
        .await
        .expect("the fake renderer accepted a connection")
        .unwrap();
    let (status, headers, _) = send(
        renderer,
        request(
            "/forms/chromium/convert/html",
            &[("files", Some("index.html"), b"<h1>x</h1>")],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(headers[header::RETRY_AFTER], "1");
    let _ = tokio::time::timeout(Duration::from_secs(5), first).await;
}

#[tokio::test]
async fn cancellation_disposes_the_context_and_closes_the_cdp_connection() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (events_tx, mut events_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let events = events_tx.clone();
            tokio::spawn(async move {
                let Ok(ws) = async_tungstenite::tokio::accept_async(stream).await else {
                    return;
                };
                let (mut sink, mut source) = ws.split();
                while let Some(Ok(message)) = source.next().await {
                    match message {
                        Message::Text(text) => {
                            let Ok(value) =
                                serde_json::from_str::<serde_json::Value>(text.as_str())
                            else {
                                continue;
                            };
                            let id = value["id"].as_u64().unwrap_or(0);
                            let method = value["method"].as_str().unwrap_or("").to_string();
                            let _ = events.send(method.clone());
                            let result = match method.as_str() {
                                "Target.createBrowserContext" => {
                                    serde_json::json!({"browserContextId": "ctx-1"})
                                }
                                "Target.createTarget" => serde_json::json!({"targetId": "page-1"}),
                                "Target.attachToTarget" => {
                                    serde_json::json!({"sessionId": "sess-1"})
                                }
                                "Runtime.evaluate" => {
                                    serde_json::json!({"result": {"type": "boolean", "value": false}})
                                }
                                _ => serde_json::json!({}),
                            };
                            if sink
                                .send(Message::text(
                                    serde_json::json!({"id": id, "result": result}).to_string(),
                                ))
                                .await
                                .is_err()
                            {
                                break;
                            }
                        }
                        Message::Close(_) => {
                            let _ = events.send("CLOSE".into());
                            break;
                        }
                        _ => {}
                    }
                }
            });
        }
    });
    let temp = tempfile::TempDir::new().unwrap();
    let script = format!(
        "#!/bin/sh\nready=''\nwhile [ $# -gt 0 ]; do case \"$1\" in --ready-file) ready=\"$2\"; shift 2;; *) shift;; esac; done\nprintf '{{\"host\":\"127.0.0.1\",\"port\":{},\"websocket_path\":\"/devtools/browser\"}}' > \"$ready\"\nsleep 5\n",
        address.port()
    );
    let fake = write_script(temp.path(), "obscura", &script);
    let (status, _, _) = send(
        app(&[
            "--renderer-bin",
            fake.to_str().unwrap(),
            "--api-timeout",
            "400ms",
        ]),
        request(
            "/forms/chromium/convert/html",
            &[
                ("files", Some("index.html"), b"<h1>x</h1>".as_slice()),
                ("waitForSelector", None, b"#never"),
            ],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let mut seen = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline {
        let Ok(Some(event)) =
            tokio::time::timeout(Duration::from_millis(100), events_rx.recv()).await
        else {
            continue;
        };
        let closed = event == "CLOSE";
        seen.push(event);
        if closed {
            break;
        }
    }
    assert!(
        seen.iter()
            .any(|event| event == "Target.createBrowserContext"),
        "{seen:?}"
    );
    assert!(
        seen.iter()
            .any(|event| event == "Target.disposeBrowserContext"),
        "{seen:?}"
    );
    assert!(seen.iter().any(|event| event == "CLOSE"), "{seen:?}");
}

const TALL_HTML: &[u8] = br#"<!doctype html><html><head><style>
html,body{margin:0;padding:0}
#tall{width:100%;height:1500px;background:linear-gradient(red,blue)}
#sel{width:120px;height:60px;background:#0f0}
</style></head><body><div id="tall">Tall</div><div id="sel">Sel</div>
<script>console.log('hello');</script></body></html>"#;

fn renderer_app(bin: &str, extra: &[&str]) -> axum::Router {
    let mut args = vec!["--renderer-bin", bin];
    args.extend_from_slice(extra);
    app(&args)
}

#[tokio::test]
async fn obscura_converts_html_to_pdf_and_renders_screenshots() {
    let Some(bin) = local_renderer_bin() else {
        eprintln!("skipping: set OBSCURA_BIN or put obscura on PATH");
        return;
    };
    let app = renderer_app(&bin, &[]);
    let (status, headers, pdf) = send(
        app.clone(),
        request(
            "/forms/chromium/convert/html",
            &[("files", Some("index.html"), TALL_HTML)],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&pdf));
    assert_eq!(headers[header::CONTENT_TYPE], "application/pdf");
    assert!(
        headers[header::CONTENT_DISPOSITION]
            .to_str()
            .unwrap()
            .ends_with(".pdf\"")
    );
    assert!(pdf.starts_with(b"%PDF"));
    assert_eq!(page_bbox(&pdf), vec![0.0, 0.0, 612.0, 792.0]);
    assert_eq!(page_count(&pdf), 2);

    // Single page is one page, taller than Letter.
    let (status, _, single) = send(
        app.clone(),
        request(
            "/forms/chromium/convert/html",
            &[
                ("files", Some("index.html"), TALL_HTML),
                ("singlePage", None, b"true"),
            ],
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&single)
    );
    assert_eq!(page_count(&single), 1);
    assert!(page_bbox(&single)[3] > 792.0);

    // A4 landscape.
    let (status, _, a4) = send(
        app.clone(),
        request(
            "/forms/chromium/convert/html",
            &[
                ("files", Some("index.html"), TALL_HTML),
                ("paperSize", None, b"A4"),
                ("landscape", None, b"true"),
                ("marginTop", None, b"0"),
                ("marginBottom", None, b"0"),
                ("marginLeft", None, b"0"),
                ("marginRight", None, b"0"),
            ],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&a4));
    let bbox = page_bbox(&a4);
    assert!((bbox[2] - 841.89).abs() < 1.0, "{bbox:?}");
    assert!((bbox[3] - 595.28).abs() < 1.0, "{bbox:?}");

    // nativePages out of range is 400; valid selection keeps one page.
    let (status, _, body) = send(
        app.clone(),
        request(
            "/forms/chromium/convert/html",
            &[
                ("files", Some("index.html"), TALL_HTML),
                ("nativePages", None, b"9"),
            ],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(String::from_utf8_lossy(&body).contains("nativePages"));
    let (status, _, selected) = send(
        app.clone(),
        request(
            "/forms/chromium/convert/html",
            &[
                ("files", Some("index.html"), TALL_HTML),
                ("nativePages", None, b"2"),
            ],
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&selected)
    );
    assert_eq!(page_count(&selected), 1);

    // Default screenshot is full page (800 wide, taller than 600).
    let (status, headers, png) = send(
        app.clone(),
        request(
            "/forms/chromium/screenshot/html",
            &[("files", Some("index.html"), TALL_HTML)],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&png));
    assert_eq!(headers[header::CONTENT_TYPE], "image/png");
    let image = image::load_from_memory(&png).unwrap();
    assert_eq!(image.width(), 800);
    assert!(image.height() > 600);

    // clip=true captures the viewport only.
    let (_, _, png) = send(
        app.clone(),
        request(
            "/forms/chromium/screenshot/html",
            &[
                ("files", Some("index.html"), TALL_HTML),
                ("clip", None, b"true"),
            ],
        ),
    )
    .await;
    let image = image::load_from_memory(&png).unwrap();
    assert_eq!((image.width(), image.height()), (800, 600));

    // selector overrides clip.
    let (_, _, png) = send(
        app.clone(),
        request(
            "/forms/chromium/screenshot/html",
            &[
                ("files", Some("index.html"), TALL_HTML),
                ("selector", None, b"#sel"),
            ],
        ),
    )
    .await;
    let image = image::load_from_memory(&png).unwrap();
    assert_eq!((image.width(), image.height()), (120, 60));

    // jpeg with quality and webp.
    let (_, headers, jpeg) = send(
        app.clone(),
        request(
            "/forms/chromium/screenshot/html",
            &[
                ("files", Some("index.html"), TALL_HTML),
                ("format", None, b"jpeg"),
                ("quality", None, b"50"),
                ("clip", None, b"true"),
            ],
        ),
    )
    .await;
    assert_eq!(headers[header::CONTENT_TYPE], "image/jpeg");
    assert!(jpeg.starts_with(&[0xff, 0xd8]));
    let (_, headers, webp) = send(
        app.clone(),
        request(
            "/forms/chromium/screenshot/html",
            &[
                ("files", Some("index.html"), TALL_HTML),
                ("format", None, b"webp"),
                ("clip", None, b"true"),
            ],
        ),
    )
    .await;
    assert_eq!(headers[header::CONTENT_TYPE], "image/webp");
    assert!(webp.starts_with(b"RIFF") && &webp[8..12] == b"WEBP");

    // omitBackground keeps the transparent surface when the page has no background.
    let blank = b"<!doctype html><html><body style=\"margin:0\">Hi</body></html>";
    let (_, _, png) = send(
        app.clone(),
        request(
            "/forms/chromium/screenshot/html",
            &[
                ("files", Some("index.html"), blank.as_slice()),
                ("omitBackground", None, b"true"),
                ("clip", None, b"true"),
            ],
        ),
    )
    .await;
    let image = image::load_from_memory(&png).unwrap().to_rgba8();
    assert_eq!(image.get_pixel(790, 590).0[3], 0);

    // failOnConsoleMessageTypes catches the console.log.
    let (status, _, body) = send(
        app.clone(),
        request(
            "/forms/chromium/convert/html",
            &[
                ("files", Some("index.html"), TALL_HTML),
                ("failOnConsoleMessageTypes", None, br#"["log"]"#),
            ],
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "{}",
        String::from_utf8_lossy(&body)
    );

    // Markdown template with sanitized markdown.
    let (status, _, md_pdf) = send(
        app.clone(),
        request(
            "/forms/chromium/convert/markdown",
            &[
                (
                    "files",
                    Some("index.html"),
                    b"<html><body>{{ toHTML \"notes.md\" }}</body></html>".as_slice(),
                ),
                (
                    "files",
                    Some("notes.md"),
                    b"# Title\n\n<script>alert(1)</script>".as_slice(),
                ),
            ],
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&md_pdf)
    );
    assert!(md_pdf.starts_with(b"%PDF"));

    // A CSS compatibility pass runs before printing: the legacy syntax still renders.
    let css_html = b"<html><head><style>.x{width:1in;display:-webkit-box;-webkit-box-orient:vertical}@page{margin:0}</style></head><body><div class=\"x\">Box</div></body></html>";
    let (status, _, css_pdf) = send(
        app.clone(),
        request(
            "/forms/chromium/convert/html",
            &[("files", Some("index.html"), css_html.as_slice())],
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&css_pdf)
    );

    // Convert routes run their PDF stages on the rendered PDF.
    let (status, _, staged) = send(
        app.clone(),
        request(
            "/forms/chromium/convert/html",
            &[
                ("files", Some("index.html"), TALL_HTML),
                ("stages", None, br#"[{"op":"rotate","angle":90}]"#),
            ],
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&staged)
    );
    let doc = lopdf::Document::load_mem(&staged).unwrap();
    let page_id = *doc.get_pages().values().next().unwrap();
    assert_eq!(
        doc.get_dictionary(page_id)
            .unwrap()
            .get(b"Rotate")
            .unwrap()
            .as_i64()
            .unwrap(),
        90
    );

    // Emulated CSS media features reach the page.
    let media_html = b"<!doctype html><html><head><style>html,body{margin:0;background:#fff}@media (prefers-color-scheme: dark){html,body{background:#000}}</style></head><body></body></html>";
    let (status, _, png) = send(
        app.clone(),
        request(
            "/forms/chromium/screenshot/html",
            &[
                ("files", Some("index.html"), media_html.as_slice()),
                ("clip", None, b"true"),
                (
                    "emulatedMediaFeatures",
                    None,
                    br#"{"prefers-color-scheme":"dark"}"#,
                ),
            ],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&png));
    let pixel = image::load_from_memory(&png)
        .unwrap()
        .to_rgb8()
        .get_pixel(10, 10)
        .0;
    assert_eq!(pixel, [0, 0, 0]);

    // A page that throws is a 409 when failOnConsoleExceptions is on.
    let (status, _, _) = send(
        app.clone(),
        request(
            "/forms/chromium/convert/html",
            &[
                (
                    "files",
                    Some("index.html"),
                    b"<html><body><script>throw new Error('boom')</script></body></html>"
                        .as_slice(),
                ),
                ("failOnConsoleExceptions", None, b"true"),
            ],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    // A wait that never matches times out with 503, then the renderer still serves.
    let short = renderer_app(&bin, &["--api-timeout", "1s"]);
    let (status, _, _) = send(
        short.clone(),
        request(
            "/forms/chromium/convert/html",
            &[
                ("files", Some("index.html"), b"<h1>x</h1>".as_slice()),
                ("waitForSelector", None, b"#missing"),
            ],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let (status, _, _) = send(
        short,
        request(
            "/forms/chromium/convert/html",
            &[("files", Some("index.html"), b"<h1>x</h1>".as_slice())],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn obscura_url_route_honours_headers_cookies_fail_on_and_isolation() {
    let Some(bin) = local_renderer_bin() else {
        eprintln!("skipping: set OBSCURA_BIN or put obscura on PATH");
        return;
    };
    #[derive(Clone, Default)]
    struct AppState {
        reports: Arc<Mutex<Vec<(String, String)>>>,
        token: Arc<Mutex<Option<String>>>,
    }
    async fn page() -> axum::response::Html<&'static str> {
        axum::response::Html(
            "<html><body><script>document.cookie='persist=1'; localStorage.setItem('k','v'); fetch('/report?tag=run&cookie='+encodeURIComponent(document.cookie)+'&ls='+encodeURIComponent(localStorage.getItem('k')||'null')).then(()=>document.title='done');</script></body></html>",
        )
    }
    async fn check() -> axum::response::Html<&'static str> {
        axum::response::Html(
            "<html><body><script>fetch('/report?tag=check&cookie='+encodeURIComponent(document.cookie)+'&ls='+encodeURIComponent(localStorage.getItem('k')||'null')).then(()=>document.title='done');</script></body></html>",
        )
    }
    async fn report(
        State(state): State<AppState>,
        headers: axum::http::HeaderMap,
        Query(query): Query<std::collections::HashMap<String, String>>,
    ) -> &'static str {
        if let Some(token) = headers.get("x-token").and_then(|v| v.to_str().ok()) {
            *state.token.lock().unwrap() = Some(token.to_string());
        }
        state.reports.lock().unwrap().push((
            format!("report:{}", query.get("tag").cloned().unwrap_or_default()),
            format!(
                "{}|{}|{}",
                query.get("cookie").cloned().unwrap_or_default(),
                query.get("ls").cloned().unwrap_or_default(),
                headers
                    .get(header::COOKIE)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
            ),
        ));
        "ok"
    }
    async fn status500() -> StatusCode {
        StatusCode::INTERNAL_SERVER_ERROR
    }
    let state = AppState::default();
    let server = AxumRouter::new()
        .route("/", get(page))
        .route("/check", get(check))
        .route("/report", get(report))
        .route("/status500", get(status500))
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, server).await;
    });
    let url = format!("http://{address}/");
    let app = renderer_app(&bin, &["--deny-private-ips=false"]);

    let (status, _, pdf) = send(
        app.clone(),
        request(
            "/forms/chromium/convert/url",
            &[
                ("url", None, url.as_bytes()),
                (
                    "cookies",
                    None,
                    br#"[{"name":"sid","value":"abc","domain":"127.0.0.1"}]"#,
                ),
                (
                    "extraHttpHeaders",
                    None,
                    br#"{"X-Token":"secret","X-Only-Report":"yes;scope=/report"}"#,
                ),
                ("waitForExpression", None, b"document.title === 'done'"),
            ],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&pdf));
    assert_eq!(state.token.lock().unwrap().as_deref(), Some("secret"));
    {
        let reports = state.reports.lock().unwrap();
        let report = reports
            .iter()
            .find(|(tag, _)| tag == "report:run")
            .expect("the page reached /report");
        assert!(report.1.contains("persist=1"), "{report:?}");
        assert!(report.1.contains("|v|"), "{report:?}");
    }

    // A second request is a fresh BrowserContext: no cookie or localStorage from the first.
    state.reports.lock().unwrap().clear();
    let (status, _, pdf) = send(
        app.clone(),
        request(
            "/forms/chromium/convert/url",
            &[
                ("url", None, format!("http://{address}/check").as_bytes()),
                ("waitForExpression", None, b"document.title === 'done'"),
            ],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&pdf));
    {
        let reports = state.reports.lock().unwrap();
        let report = reports
            .iter()
            .find(|(tag, _)| tag == "report:check")
            .expect("the check page reached /report");
        assert!(!report.1.contains("persist=1"), "{report:?}");
        assert!(report.1.contains("|null|"), "{report:?}");
    }

    // failOnHttpStatusCodes catches an error page (409).
    let (status, _, body) = send(
        app.clone(),
        request(
            "/forms/chromium/convert/url",
            &[(
                "url",
                None,
                format!("http://{address}/status500").as_bytes(),
            )],
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "{}",
        String::from_utf8_lossy(&body)
    );
    assert!(String::from_utf8_lossy(&body).contains("500"));

    // Private/loopback URLs are refused by default (Obscura gets --allow-private-network only
    // when --deny-private-ips=false).
    let (status, _, body) = send(
        renderer_app(&bin, &[]),
        request(
            "/forms/chromium/convert/url",
            &[("url", None, format!("http://{address}/plain").as_bytes())],
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "{}",
        String::from_utf8_lossy(&body)
    );
}
