//! Optional authentication: HTTP Basic and a static bearer token.
//!
//! `/`, `/health` and `/version` stay reachable without credentials, as in Gotenberg, so
//! an orchestrator probe keeps working. A missing or wrong credential answers 401 with
//! `WWW-Authenticate`.

use std::sync::Arc;

use axum::{
    extract::{Request, State},
    http::{HeaderMap, header},
    middleware::Next,
    response::Response,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};

use crate::{api::AppState, error};

pub async fn require(State(state): State<Arc<AppState>>, req: Request, next: Next) -> Response {
    if !state.config.auth_enabled() {
        return next.run(req).await;
    }
    let public = state.config.is_public_path(req.uri().path());
    if public || authorised(&state, req.headers()) {
        return next.run(req).await;
    }
    let mut response = error::response(
        &error::Error::Unauthorized("the request requires valid credentials".into()),
        req.headers(),
    );
    response.headers_mut().insert(
        header::WWW_AUTHENTICATE,
        header::HeaderValue::from_static("Basic realm=\"Gotenberg\""),
    );
    response
}

fn authorised(state: &AppState, headers: &HeaderMap) -> bool {
    let Some(value) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    if let Some(token) = value.strip_prefix("Bearer ") {
        return state
            .config
            .api_bearer_token
            .as_deref()
            .is_some_and(|expected| constant_time_eq(token.as_bytes(), expected.as_bytes()));
    }
    let Some(encoded) = value.strip_prefix("Basic ") else {
        return false;
    };
    if !state.config.api_enable_basic_auth {
        return false;
    }
    let Ok(decoded) = STANDARD.decode(encoded.trim()) else {
        return false;
    };
    let Ok(pair) = String::from_utf8(decoded) else {
        return false;
    };
    let Some((user, password)) = pair.split_once(':') else {
        return false;
    };
    let expected_user = state
        .config
        .api_basic_auth_username
        .as_deref()
        .unwrap_or_default();
    let expected_password = state
        .config
        .api_basic_auth_password
        .as_deref()
        .unwrap_or_default();
    constant_time_eq(user.as_bytes(), expected_user.as_bytes())
        & constant_time_eq(password.as_bytes(), expected_password.as_bytes())
}

/// Compares without an early exit, so the compare time does not leak the prefix.
fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.iter()
        .zip(right)
        .fold(0u8, |acc, (a, b)| acc | (a ^ b))
        == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comparisons_do_not_leak_by_length_or_prefix() {
        assert!(constant_time_eq(b"secret", b"secret"));
        assert!(!constant_time_eq(b"secret", b"secreT"));
        assert!(!constant_time_eq(b"secret", b"secret-longer"));
    }
}
