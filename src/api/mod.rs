//! HTTP surface: the router, the form handlers and the shared state.

pub mod auth;
pub mod download;
pub mod middleware;
pub mod output;
pub mod request;
pub mod routes;
pub mod system;

use std::{any::Any, sync::Arc};

use axum::{
    Extension, Router,
    extract::{FromRequest, Multipart, Request, State},
    http::{HeaderMap, HeaderName, HeaderValue, Method, Uri, header},
    middleware::from_fn_with_state,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use tower_http::catch_panic::CatchPanicLayer;

use crate::{config::Config, error};

#[derive(Debug)]
pub struct AppState {
    pub config: Config,
}

/// Builds the whole surface. Form routes share one handler: the route table decides what
/// it accepts.
pub fn router(config: Config) -> Router {
    let state = Arc::new(AppState { config });

    let mut router = Router::new()
        .route("/", get(system::root))
        .route("/health", get(system::health))
        .route("/version", get(system::version))
        .route("/debug", get(system::debug));
    for route in routes::ROUTES {
        router = router.route(route.path, post(handle).layer(Extension(route)));
    }

    let root_path = state.config.api_root_path.trim_end_matches('/').to_owned();
    let router = router.fallback(fallback_not_found);
    let router = if root_path.is_empty() {
        router
    } else {
        Router::new()
            .nest(&root_path, router)
            .fallback(fallback_not_found)
    };

    router
        .method_not_allowed_fallback(fallback_method_not_allowed)
        .layer(from_fn_with_state(state.clone(), auth::require))
        .layer(from_fn_with_state(state.clone(), middleware::timeout))
        .layer(from_fn_with_state(state.clone(), middleware::observe))
        .layer(CatchPanicLayer::custom(panicked))
        .with_state(state)
}

/// One `POST` form route: parse, assemble the inputs, run the engine, answer.
async fn handle(
    State(state): State<Arc<AppState>>,
    Extension(route): Extension<&'static routes::RouteSpec>,
    req: Request,
) -> Response {
    let headers = req.headers().clone();
    match run(&state, route, req).await {
        Ok(response) => response,
        Err(error) => error::response(&error, &headers),
    }
}

async fn run(
    state: &AppState,
    route: &'static routes::RouteSpec,
    req: Request,
) -> Result<Response, error::Error> {
    let order = req
        .headers()
        .get("Gotenberg-File-Order")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let requested_name = req
        .headers()
        .get("Gotenberg-Output-Filename")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);

    let multipart = Multipart::from_request(req, &()).await.map_err(|_| {
        error::Error::UnsupportedMediaType(
            "the request must be multipart/form-data, with a boundary".into(),
        )
    })?;
    let temp = Arc::new(
        tempfile::Builder::new()
            .prefix("gotenberg-")
            .tempdir()
            .map_err(|e| {
                error::Error::Internal(format!("cannot create the temp directory: {e}"))
            })?,
    );

    let mut job = request::parse(multipart, route, &state.config, temp).await?;
    let applied_order = job.apply_file_order(order.as_deref());
    let job = download::extend(job, &state.config).await?;
    let outputs = engines::execute(&job).await?;

    let temp = job.temp.clone();
    let mut response = output::respond(outputs, requested_name.as_deref(), temp).await?;
    response.headers_mut().insert(
        HeaderName::from_static("gotenberg-file-order-applied"),
        HeaderValue::from_static(applied_order),
    );
    Ok(response)
}

async fn fallback_not_found() -> error::Error {
    error::Error::NotFound("404 page not found".into())
}

async fn fallback_method_not_allowed(
    State(state): State<Arc<AppState>>,
    method: Method,
    uri: Uri,
) -> Response {
    let root = state.config.api_root_path.trim_end_matches('/');
    let path = uri.path().strip_prefix(root).unwrap_or(uri.path());
    let allowed = if routes::find(path).is_some() {
        "POST"
    } else if matches!(path, "" | "/" | "/health" | "/version" | "/debug") {
        "GET, HEAD"
    } else {
        ""
    };
    let mut response = error::response(
        &error::Error::MethodNotAllowed(format!(
            "method {method} is not allowed on {path}, allowed: {allowed}"
        )),
        &HeaderMap::new(),
    );
    if !allowed.is_empty() {
        response
            .headers_mut()
            .insert(header::ALLOW, HeaderValue::from_static(allowed));
    }
    response
}

/// A panic on the request path is a 500, never a dropped connection.
fn panicked(payload: Box<dyn Any + Send + 'static>) -> Response {
    let message = payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown panic".into());
    tracing::error!("request handler panicked: {message}");
    error::Error::Internal("the request handler panicked, look the trace up in the logs".into())
        .into_response()
}

/// Conversion engines. None is built into this binary yet: every conversion route answers
/// 501 with a typed document instead of pretending to convert.
mod engines {
    use crate::{api::output::Output, api::request::Job, error::Error};

    pub async fn execute(job: &Job) -> Result<Vec<Output>, Error> {
        Err(Error::Unimplemented(format!(
            "{} is part of the Gotenberg 9 contract, but its engine is not implemented in \
             gotenberg-rs {}: no conversion was attempted",
            job.route.path,
            env!("CARGO_PKG_VERSION")
        )))
    }
}
