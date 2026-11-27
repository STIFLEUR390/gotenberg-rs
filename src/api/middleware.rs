//! Response headers, correlation, latency and the request budget middleware.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use axum::{
    extract::{Request, State},
    http::{HeaderName, HeaderValue, StatusCode, header},
    middleware::Next,
    response::Response,
};
use uuid::Uuid;

use crate::{api::AppState, error};

/// Echoes (or invents) the correlation id, stamps the version, logs one line per request.
pub async fn observe(State(state): State<Arc<AppState>>, mut req: Request, next: Next) -> Response {
    let name = &state.config.api_correlation_id_header;
    let Ok(header_name) = HeaderName::from_bytes(name.as_bytes()) else {
        // Validated at boot; unreachable in practice.
        return next.run(req).await;
    };
    let provided = req
        .headers()
        .get(&header_name)
        .and_then(|value| value.to_str().ok())
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    let trace = provided
        .clone()
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    if provided.is_none()
        && let Ok(value) = HeaderValue::from_str(&trace)
    {
        req.headers_mut().insert(header_name.clone(), value);
    }

    let method = req.method().clone();
    let path = req.uri().path().to_owned();
    let started = Instant::now();
    let mut response = next.run(req).await;
    let elapsed = started.elapsed();
    let status = response.status();

    if let Ok(value) = HeaderValue::from_str(&trace) {
        response.headers_mut().insert(header_name, value);
    }
    // A caller without credentials learns no version from 401/404/405.
    if !(state.config.auth_enabled()
        && matches!(
            status,
            StatusCode::UNAUTHORIZED | StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED
        ))
    {
        response.headers_mut().insert(
            header::HeaderName::from_static("gotenberg-version"),
            HeaderValue::from_static(env!("CARGO_PKG_VERSION")),
        );
    }
    // Nothing queues yet: the value is real, not a placeholder for a queue that exists.
    response.headers_mut().insert(
        HeaderName::from_static("gotenberg-queue-time"),
        HeaderValue::from_static("0"),
    );

    tracing::info!(
        target: "gotenberg_rs::http",
        method = %method,
        path = %path,
        status = status.as_u16(),
        latency_ms = elapsed.as_millis() as u64,
        trace = %trace,
        "request"
    );
    response
}

/// Caps one request at `--api-timeout`, answering 503 as the contract asks.
pub async fn timeout(State(state): State<Arc<AppState>>, req: Request, next: Next) -> Response {
    let headers = req.headers().clone();
    match tokio::time::timeout(state.config.api_timeout, next.run(req)).await {
        Ok(response) => response,
        Err(_) => error::response(
            &error::Error::Timeout(format!(
                "the request took longer than {}",
                humantime::format_duration(state.config.api_timeout)
            )),
            &headers,
        ),
    }
}

/// Human readable duration for logs and problem documents.
pub fn format_duration(duration: Duration) -> String {
    humantime::format_duration(duration).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duration_rendering_is_readable() {
        assert_eq!(format_duration(Duration::from_secs(30)), "30s");
    }
}
