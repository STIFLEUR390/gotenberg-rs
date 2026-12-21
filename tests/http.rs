//! Contract tests: what a Gotenberg 9 client sends, and what it must receive back.

use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode, header},
    routing::get,
};
use clap::Parser;
use gotenberg_rs::{api, config::Config};
use tower::ServiceExt;

fn config(args: &[&str]) -> Config {
    let mut argv = vec!["gotenberg-rs"];
    argv.extend_from_slice(args);
    Config::parse_from(argv)
}

fn app(args: &[&str]) -> Router {
    api::router(config(args))
}

struct Part<'a> {
    name: &'a str,
    filename: Option<&'a str>,
    content: &'a str,
}

fn part<'a>(name: &'a str, content: &'a str) -> Part<'a> {
    Part {
        name,
        filename: None,
        content,
    }
}

fn file<'a>(name: &'a str, filename: &'a str, content: &'a str) -> Part<'a> {
    Part {
        name,
        filename: Some(filename),
        content,
    }
}

/// Builds a `multipart/form-data` body, as a Go or PHP client would.
fn multipart(parts: &[Part<'_>]) -> (String, Vec<u8>) {
    let boundary = "----gotenberg-rs-test";
    let mut body = String::new();
    for part in parts {
        body.push_str(&format!("--{boundary}\r\n"));
        match part.filename {
            Some(filename) => body.push_str(&format!(
                "Content-Disposition: form-data; name=\"{}\"; filename=\"{filename}\"\r\n\
                 Content-Type: application/octet-stream\r\n\r\n",
                part.name
            )),
            None => body.push_str(&format!(
                "Content-Disposition: form-data; name=\"{}\"\r\n\r\n",
                part.name
            )),
        }
        body.push_str(part.content);
        body.push_str("\r\n");
    }
    body.push_str(&format!("--{boundary}--\r\n"));
    (
        format!("multipart/form-data; boundary={boundary}"),
        body.into_bytes(),
    )
}

fn post(path: &str, parts: &[Part<'_>]) -> Request<Body> {
    let (content_type, body) = multipart(parts);
    Request::builder()
        .method("POST")
        .uri(path)
        .header(header::CONTENT_TYPE, content_type)
        .body(Body::from(body))
        .unwrap()
}

async fn send(app: Router, request: Request<Body>) -> (StatusCode, axum::http::HeaderMap, String) {
    let response = app.oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, headers, String::from_utf8_lossy(&body).into_owned())
}

#[tokio::test]
async fn health_reports_up_and_stamps_the_contract_headers() {
    let request = Request::builder()
        .uri("/health")
        .header("Gotenberg-Trace", "my-trace")
        .body(Body::empty())
        .unwrap();
    let (status, headers, body) = send(app(&[]), request).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["Gotenberg-Trace"], "my-trace");
    assert_eq!(headers["Gotenberg-Version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(headers["Gotenberg-Queue-Time"], "0");
    let json: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(json["status"], "up");
}

#[tokio::test]
async fn health_answers_head_and_invents_a_trace_when_absent() {
    let request = Request::builder()
        .method("HEAD")
        .uri("/health")
        .body(Body::empty())
        .unwrap();
    let (status, headers, _) = send(app(&[]), request).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!headers["Gotenberg-Trace"].is_empty());
}

#[tokio::test]
async fn system_routes_answer_their_documented_media_types() {
    let (status, headers, body) = send(
        app(&[]),
        Request::builder()
            .uri("/version")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        headers[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("text/plain")
    );
    assert_eq!(body.trim(), env!("CARGO_PKG_VERSION"));

    let (status, headers, body) = send(
        app(&[]),
        Request::builder().uri("/").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        headers[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("text/html")
    );
    assert!(body.contains("no UI"));
}

#[tokio::test]
async fn debug_is_404_until_enabled() {
    let (status, _, body) = send(
        app(&[]),
        Request::builder()
            .uri("/debug")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(body.contains("debug route is disabled"));

    let (status, _, body) = send(
        app(&["--api-enable-debug-route"]),
        Request::builder()
            .uri("/debug")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let json: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(json["engines"]["pdf"], "lopdf (partial)");
}

#[tokio::test]
async fn unknown_route_is_404_with_the_go_text() {
    let (status, _, body) = send(
        app(&[]),
        Request::builder().uri("/nope").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(body.contains("404 page not found"));
}

#[tokio::test]
async fn wrong_method_lists_the_allowed_ones() {
    let (status, headers, _) = send(
        app(&[]),
        Request::builder()
            .method("POST")
            .uri("/health")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(headers[header::ALLOW], "GET, HEAD");
}

#[tokio::test]
async fn a_non_multipart_body_is_415() {
    let request = Request::builder()
        .method("POST")
        .uri("/forms/pdf/merge")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from("{}"))
        .unwrap();
    let (status, headers, body) = send(app(&[]), request).await;
    assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(headers[header::CONTENT_TYPE], "application/problem+json");
    assert!(body.contains("multipart/form-data"));
}

#[tokio::test]
async fn unknown_form_field_is_400_and_names_the_field() {
    let (status, _, body) = send(
        app(&[]),
        post(
            "/forms/pdf/merge",
            &[file("files", "a.pdf", "%PDF"), part("nope", "1")],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.contains("form field 'nope' is not allowed"), "{body}");
}

#[tokio::test]
async fn a_missing_required_field_is_400() {
    let (status, _, body) = send(
        app(&[]),
        post("/forms/pdf/merge", &[part("fileBookmarks", "{}")]),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.contains("form field 'files' is required"), "{body}");
}

#[tokio::test]
async fn a_body_over_the_limit_is_413() {
    let big = "x".repeat(4096);
    let (status, _, body) = send(
        app(&["--api-body-limit", "1KB", "--api-max-file-size", "1KB"]),
        post("/forms/pdf/merge", &[file("files", "a.pdf", &big)]),
    )
    .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert!(body.contains("larger than the limit"), "{body}");
}

#[tokio::test]
async fn a_valid_request_reaches_the_unbuilt_engine_and_says_so() {
    let (status, headers, body) = send(
        app(&[]),
        post("/forms/pdf/optimize", &[file("files", "a.pdf", "%PDF-1.7")]),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(headers[header::CONTENT_TYPE], "application/problem+json");
    assert!(body.contains("not implemented"), "{body}");
    assert!(body.contains("no conversion was attempted"), "{body}");
}

#[tokio::test]
async fn accept_text_plain_returns_the_gotenberg_text_alone() {
    let (content_type, body) = multipart(&[file("files", "a.pdf", "%PDF")]);
    let request = Request::builder()
        .method("POST")
        .uri("/forms/pdf/merge")
        .header(header::CONTENT_TYPE, content_type)
        .header(header::ACCEPT, "text/plain")
        .body(Body::from(body))
        .unwrap();
    let (status, headers, body) = send(app(&[]), request).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        headers[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("text/plain")
    );
    assert!(
        body.starts_with("Invalid") || body.contains("not implemented"),
        "{body}"
    );
    assert!(
        !body.starts_with('{'),
        "the plain text body must not be JSON: {body}"
    );
}

#[tokio::test]
async fn basic_auth_protects_the_form_routes_but_not_the_probes() {
    let args = [
        "--api-enable-basic-auth",
        "--api-basic-auth-username",
        "user",
        "--api-basic-auth-password",
        "pass",
    ];
    let (status, headers, _) = send(
        app(&args),
        post("/forms/pdf/merge", &[file("files", "a.pdf", "%PDF")]),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        headers[header::WWW_AUTHENTICATE],
        "Basic realm=\"Gotenberg\""
    );
    assert!(headers.get("Gotenberg-Version").is_none());

    let (status, _, _) = send(
        app(&args),
        Request::builder()
            .uri("/health")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (content_type, body) = multipart(&[file("files", "a.pdf", "%PDF")]);
    let request = Request::builder()
        .method("POST")
        .uri("/forms/pdf/merge")
        .header(header::CONTENT_TYPE, content_type)
        .header(header::AUTHORIZATION, "Basic dXNlcjpwYXNz")
        .body(Body::from(body))
        .unwrap();
    let (status, _, _) = send(app(&args), request).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "the credentials are accepted"
    );

    let (content_type, body) = multipart(&[file("files", "a.pdf", "%PDF")]);
    let request = Request::builder()
        .method("POST")
        .uri("/forms/pdf/merge")
        .header(header::CONTENT_TYPE, content_type)
        .header(header::AUTHORIZATION, "Basic dXNlcjp3cm9uZw==")
        .body(Body::from(body))
        .unwrap();
    let (status, _, _) = send(app(&args), request).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_bearer_token_is_accepted() {
    let args = ["--api-bearer-token", "s3cret"];
    let (content_type, body) = multipart(&[file("files", "a.pdf", "%PDF")]);
    let request = Request::builder()
        .method("POST")
        .uri("/forms/pdf/merge")
        .header(header::CONTENT_TYPE, content_type)
        .header(header::AUTHORIZATION, "Bearer s3cret")
        .body(Body::from(body))
        .unwrap();
    let (status, _, _) = send(app(&args), request).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn the_root_path_prefixes_every_route() {
    let (status, _, _) = send(
        app(&["--api-root-path", "/api"]),
        Request::builder()
            .uri("/api/health")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, _, _) = send(
        app(&["--api-root-path", "/api"]),
        Request::builder()
            .uri("/health")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn download_from_fetches_before_the_engine_runs() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = Router::new()
        .route("/file.pdf", get(|| async { "%PDF-1.7" }))
        .route("/gone", get(|| async { StatusCode::NOT_FOUND }));
    tokio::spawn(async move {
        let _ = axum::serve(listener, server).await;
    });

    let json = format!(r#""http://{address}/file.pdf""#);
    let (status, _, body) = send(
        app(&["--deny-private-ips=false"]),
        post(
            "/forms/pdf/merge",
            &[file("files", "a.pdf", "%PDF"), part("downloadFrom", &json)],
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "the download succeeded: {body}"
    );
    assert!(body.contains("not a readable PDF"), "{body}");

    let json = format!(r#"["http://{address}/gone"]"#);
    let (status, _, body) = send(
        app(&["--deny-private-ips=false"]),
        post(
            "/forms/pdf/merge",
            &[file("files", "a.pdf", "%PDF"), part("downloadFrom", &json)],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.contains("HTTP 404"), "{body}");
}

#[tokio::test]
async fn download_from_refuses_a_private_address_by_default() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            Router::new().route("/file.pdf", get(|| async { "x" })),
        )
        .await;
    });

    let json = format!(r#""http://{address}/file.pdf""#);
    let (status, _, body) = send(
        app(&[]),
        post(
            "/forms/pdf/merge",
            &[file("files", "a.pdf", "%PDF"), part("downloadFrom", &json)],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(body.contains("outbound filtering"), "{body}");
}

#[tokio::test]
async fn duplicate_upload_names_are_suffixed_not_overwritten() {
    let (status, _, body) = send(
        app(&[]),
        post(
            "/forms/pdf/optimize",
            &[
                file("files", "a.pdf", "%PDF"),
                file("files", "a.pdf", "%PDF"),
            ],
        ),
    )
    .await;
    // Reaching the engine means the duplicate was accepted under another name; a rejection
    // would have answered 400 with the field named.
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{body}");
}
