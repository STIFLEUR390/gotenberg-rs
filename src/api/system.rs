//! System routes: the root note, `/health`, `/version` and `/debug`.

use std::sync::Arc;

use axum::{
    Json,
    extract::State,
    http::header,
    response::{Html, IntoResponse, Response},
};
use serde_json::json;

use crate::{api::AppState, error::Error};

/// Gotenberg has no UI; neither do we.
pub async fn root() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/html; charset=UTF-8")],
        Html("<!doctype html><html><body><p>Gotenberg has no UI, use the API.</p></body></html>"),
    )
}

/// Reports the server as up, and what each engine can do today.
pub async fn health(State(state): State<Arc<AppState>>) -> Response {
    Json(json!({
        "status": "up",
        "details": {
            "version": crate::config::Config::version(),
            "engines": {
                "obscura": state.engines.renderer_status(),
                "libreoffice": state.engines.office_status(),
                "pdf": crate::engines::pdf::STATUS,
            },
            "root_path": state.config.api_root_path,
        }
    }))
    .into_response()
}

pub async fn version() -> Response {
    (
        [(header::CONTENT_TYPE, "text/plain; charset=UTF-8")],
        concat!(env!("CARGO_PKG_VERSION"), "\n"),
    )
        .into_response()
}

pub async fn debug(State(state): State<Arc<AppState>>) -> Result<Json<serde_json::Value>, Error> {
    if !state.config.api_enable_debug_route {
        return Err(Error::NotFound(
            "the debug route is disabled, start with --api-enable-debug-route".into(),
        ));
    }
    let config = &state.config;
    Ok(Json(json!({
        "version": crate::config::Config::version(),
        "modules": ["api"],
        "engines": {
            "obscura": state.engines.renderer_status(),
            "libreoffice": state.engines.office_status(),
            "pdf": crate::engines::pdf::STATUS,
        },
        "flags": {
            "apiPort": config.api_port,
            "apiBindIp": config.api_bind_ip.to_string(),
            "apiRootPath": config.api_root_path,
            "apiTimeout": super::middleware::format_duration(config.api_timeout),
            "apiBodyLimit": config.api_body_limit,
            "apiMaxFileSize": config.api_max_file_size,
            "apiCorrelationIdHeader": config.api_correlation_id_header,
            "apiEnableDebugRoute": config.api_enable_debug_route,
            "apiEnableBasicAuth": config.api_enable_basic_auth,
            "apiBearerAuth": config.api_bearer_token.is_some(),
            "denyPrivateIps": config.deny_private_ips,
            "downloadFromMaxRedirects": config.download_from_max_redirects,
            "renderer": config.renderer,
            "rendererBin": config.renderer_bin.as_ref().map(|path| path.display().to_string()),
            "rendererMaxQueueSize": config.renderer_max_queue_size,
        }
    })))
}
