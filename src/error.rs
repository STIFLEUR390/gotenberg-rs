//! Typed errors, rendered as RFC 9457 problem documents.
//!
//! The contract keeps Gotenberg's status codes and wording: `detail` is the exact
//! text a Gotenberg client already reads. A client that asks for `Accept: text/plain`
//! receives that text alone; everybody else receives `application/problem+json`.

use axum::{
    Json,
    extract::FromRequestParts,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Serialize;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Boot-time problem: a flag or an environment variable makes no sense.
    #[error("{0}")]
    Config(String),

    /// A malformed request: field, header or stage.
    #[error("{0}")]
    BadRequest(String),

    #[error("{0}")]
    Unauthorized(String),

    #[error("{0}")]
    Forbidden(String),

    #[error("{0}")]
    NotFound(String),

    #[error("{0}")]
    MethodNotAllowed(String),

    #[error("{0}")]
    Conflict(String),

    /// The client closed the connection before a response could be written. Non-standard
    /// `499`, kept in the status table even though no normal response path returns it.
    #[error("{0}")]
    ClientClosed(String),

    /// The engine's queue is full: the caller should retry shortly.
    #[error("{0}")]
    QueueFull(String),

    #[error("{0}")]
    TooLarge(String),

    #[error("{0}")]
    UnsupportedMediaType(String),

    #[error("{0}")]
    Unprocessable(String),

    #[error("{0}")]
    Timeout(String),

    /// The renderer is unreachable even after a restart, or its process crashed mid-request.
    #[error("{0}")]
    Unavailable(String),

    /// The route exists but its engine is not built yet. Never a silent degradation.
    #[error("{0}")]
    Unimplemented(String),

    #[error("{0}")]
    Internal(String),
}

impl Error {
    pub fn status(&self) -> StatusCode {
        match self {
            Error::Config(_) | Error::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
            Error::BadRequest(_) => StatusCode::BAD_REQUEST,
            Error::Unauthorized(_) => StatusCode::UNAUTHORIZED,
            Error::Forbidden(_) => StatusCode::FORBIDDEN,
            Error::NotFound(_) => StatusCode::NOT_FOUND,
            Error::MethodNotAllowed(_) => StatusCode::METHOD_NOT_ALLOWED,
            Error::Conflict(_) => StatusCode::CONFLICT,
            Error::ClientClosed(_) => StatusCode::from_u16(499).unwrap_or(StatusCode::BAD_REQUEST),
            Error::QueueFull(_) => StatusCode::TOO_MANY_REQUESTS,
            Error::TooLarge(_) => StatusCode::PAYLOAD_TOO_LARGE,
            Error::UnsupportedMediaType(_) => StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Error::Unprocessable(_) => StatusCode::UNPROCESSABLE_ENTITY,
            Error::Timeout(_) | Error::Unavailable(_) => StatusCode::SERVICE_UNAVAILABLE,
            Error::Unimplemented(_) => StatusCode::NOT_IMPLEMENTED,
        }
    }

    fn slug(&self) -> &'static str {
        match self {
            Error::Config(_) => "configuration",
            Error::BadRequest(_) => "invalid-request",
            Error::Unauthorized(_) => "unauthorized",
            Error::Forbidden(_) => "forbidden",
            Error::NotFound(_) => "not-found",
            Error::MethodNotAllowed(_) => "method-not-allowed",
            Error::Conflict(_) => "conflict",
            Error::ClientClosed(_) => "client-closed",
            Error::QueueFull(_) => "queue-full",
            Error::TooLarge(_) => "payload-too-large",
            Error::UnsupportedMediaType(_) => "unsupported-media-type",
            Error::Unprocessable(_) => "unprocessable",
            Error::Timeout(_) => "timeout",
            Error::Unavailable(_) => "unavailable",
            Error::Unimplemented(_) => "unimplemented",
            Error::Internal(_) => "internal",
        }
    }

    fn title(&self) -> &'static str {
        match self {
            Error::Config(_) => "Configuration error",
            Error::BadRequest(_) => "Invalid form data",
            Error::Unauthorized(_) => "Unauthorized",
            Error::Forbidden(_) => "Forbidden",
            Error::NotFound(_) => "Not found",
            Error::MethodNotAllowed(_) => "Method not allowed",
            Error::Conflict(_) => "Conflict",
            Error::ClientClosed(_) => "Client closed request",
            Error::QueueFull(_) => "Queue full",
            Error::TooLarge(_) => "Request too large",
            Error::UnsupportedMediaType(_) => "Unsupported media type",
            Error::Unprocessable(_) => "Unprocessable request",
            Error::Timeout(_) => "Request timeout",
            Error::Unavailable(_) => "Service unavailable",
            Error::Unimplemented(_) => "Not implemented",
            Error::Internal(_) => "Internal error",
        }
    }

    pub fn detail(&self) -> String {
        match self {
            Error::Config(m)
            | Error::BadRequest(m)
            | Error::QueueFull(m)
            | Error::Unauthorized(m)
            | Error::Forbidden(m)
            | Error::NotFound(m)
            | Error::MethodNotAllowed(m)
            | Error::Conflict(m)
            | Error::ClientClosed(m)
            | Error::TooLarge(m)
            | Error::UnsupportedMediaType(m)
            | Error::Unprocessable(m)
            | Error::Timeout(m)
            | Error::Unavailable(m)
            | Error::Unimplemented(m)
            | Error::Internal(m) => m.clone(),
        }
    }
}

/// A 5xx is an incident worth a Sentry event; `501` is not. It is the declared state of a
/// route whose engine is not written yet, and reporting it would bury real failures under
/// one event per conversion request.
fn should_report(error: &Error) -> bool {
    error.status().is_server_error() && !matches!(error, Error::Unimplemented(_))
}

/// Sends one event per reportable 5xx: status, a stable title, the detail and the
/// correlation id. Never the request body, never an authorization header — those are not
/// even in scope here.
fn report(error: &Error, trace: Option<&str>) {
    let status = error.status();
    let mut event = sentry::protocol::Event {
        level: sentry::Level::Error,
        message: Some(format!("HTTP {}: {}", status.as_u16(), error.title())),
        ..Default::default()
    };
    event
        .tags
        .insert("http.status".to_string(), status.as_u16().to_string());
    if let Some(trace) = trace {
        event
            .tags
            .insert("gotenberg.trace".to_string(), trace.to_string());
    }
    event
        .extra
        .insert("detail".to_string(), error.detail().into());
    sentry::capture_event(event);
}

#[derive(Debug, Serialize)]
struct Problem {
    #[serde(rename = "type")]
    kind: String,
    title: &'static str,
    status: u16,
    detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    trace: Option<String>,
}

/// `Accept: text/plain` alone selects the legacy plain-text body.
fn wants_plain_text(headers: &HeaderMap) -> bool {
    let Some(accept) = headers.get(header::ACCEPT).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let accept = accept.to_ascii_lowercase();
    accept.contains("text/plain")
        && !accept.contains("application/json")
        && !accept.contains("application/problem+json")
}

pub fn response(error: &Error, headers: &HeaderMap) -> Response {
    let status = error.status();
    let trace = headers
        .get("Gotenberg-Trace")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    if should_report(error) {
        report(error, trace.as_deref());
    }
    if wants_plain_text(headers) {
        return (
            status,
            [(header::CONTENT_TYPE, "text/plain; charset=UTF-8")],
            error.detail(),
        )
            .into_response();
    }
    let problem = Problem {
        kind: format!("https://gotenberg.rs/problems/{}", error.slug()),
        title: error.title(),
        status: status.as_u16(),
        detail: error.detail(),
        trace,
    };
    let mut response = (status, Json(problem)).into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/problem+json"),
    );
    if status == StatusCode::TOO_MANY_REQUESTS {
        // The contract asks for an immediate retry hint, never a silent 503 later.
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, header::HeaderValue::from_static("1"));
    }
    response
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        if let Error::Config(message) = &self {
            // Configuration failures never happen on the request path; log them as the
            // operator error they are instead of inventing an HTTP answer.
            tracing::error!("{message}");
            return (self.status(), self.detail()).into_response();
        }
        let problem = Problem {
            kind: format!("https://gotenberg.rs/problems/{}", self.slug()),
            title: self.title(),
            status: self.status().as_u16(),
            detail: self.detail(),
            trace: None,
        };
        (self.status(), Json(problem)).into_response()
    }
}

/// Axum extractor wrapper so a handler can return `Error` and keep the request headers
/// for content negotiation.
pub struct AcceptHeaders {
    pub headers: HeaderMap,
}

impl<S: Send + Sync> FromRequestParts<S> for AcceptHeaders {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        _state: &S,
    ) -> Result<Self, Self::Rejection> {
        Ok(Self {
            headers: parts.headers.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;

    fn headers_with_accept(value: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(header::ACCEPT, value.parse().unwrap());
        headers
    }

    #[tokio::test]
    async fn problem_json_is_the_default() {
        let error = Error::BadRequest("Invalid form data: nope".into());
        let response = response(&error, &HeaderMap::new());
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "application/problem+json"
        );
        let body = to_bytes(response.into_body(), 8192).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["status"], 400);
        assert_eq!(json["detail"], "Invalid form data: nope");
        assert_eq!(
            json["type"],
            "https://gotenberg.rs/problems/invalid-request"
        );
    }

    #[tokio::test]
    async fn plain_text_keeps_the_gotenberg_body() {
        let error = Error::BadRequest("Invalid form data: nope".into());
        let headers = headers_with_accept("text/plain");
        let response = response(&error, &headers);
        let body = to_bytes(response.into_body(), 8192).await.unwrap();
        assert_eq!(body.as_ref(), b"Invalid form data: nope");
    }

    #[test]
    fn wildcard_accept_keeps_json() {
        assert!(!wants_plain_text(&headers_with_accept("*/*")));
        assert!(!wants_plain_text(&headers_with_accept(
            "text/plain, application/json"
        )));
    }

    #[test]
    fn unimplemented_routes_never_reach_sentry() {
        assert!(!should_report(&Error::Unimplemented("not built".into())));
        assert!(should_report(&Error::Internal("boom".into())));
        assert!(should_report(&Error::Timeout("too slow".into())));
        assert!(!should_report(&Error::BadRequest("nope".into())));
    }

    #[tokio::test]
    async fn a_500_is_reported_without_a_sentry_client_and_stays_typed() {
        // No `sentry::init` in tests: `capture_event` must be a harmless no-op.
        let error = Error::Internal("boom".into());
        let mut headers = HeaderMap::new();
        headers.insert("Gotenberg-Trace", "trace-1".parse().unwrap());
        let response = response(&error, &headers);
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "application/problem+json"
        );
    }

    #[test]
    fn unimplemented_is_501() {
        assert_eq!(
            Error::Unimplemented("x".into()).status(),
            StatusCode::NOT_IMPLEMENTED
        );
    }
}
