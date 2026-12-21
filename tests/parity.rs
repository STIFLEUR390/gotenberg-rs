//! Parity tests generated from the vendored OpenAPI, status/header coverage and a
//! golden corpus (PDF, DOCX, HTML) checked on status, headers and page count.

use std::collections::BTreeSet;

use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode, header},
};
use clap::Parser;
use gotenberg_rs::{
    api::{self, routes},
    config::Config,
    error::Error,
};
use serde_yaml::Value as Yaml;
use tower::ServiceExt;

fn app() -> Router {
    api::router(Config::parse_from(["gotenberg-rs"]))
}

fn multipart(parts: &[(&str, Option<&str>, &[u8])]) -> (String, Vec<u8>) {
    let boundary = "----gotenberg-rs-parity";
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

fn post(path: &str, parts: &[(&str, Option<&str>, &[u8])]) -> Request<Body> {
    let (content_type, body) = multipart(parts);
    Request::builder()
        .method("POST")
        .uri(path)
        .header(header::CONTENT_TYPE, content_type)
        .body(Body::from(body))
        .unwrap()
}

async fn send(app: Router, request: Request<Body>) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let response = app.oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, headers, body.to_vec())
}

fn mapping<'a>(value: &'a Yaml, key: &str) -> Option<&'a Yaml> {
    value.as_mapping()?.get(Yaml::String(key.to_string()))
}

fn sequence_strings(value: Option<&Yaml>) -> BTreeSet<String> {
    value
        .and_then(Yaml::as_sequence)
        .map(|items| {
            items
                .iter()
                .filter_map(Yaml::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

struct OpenApiRoute {
    path: String,
    fields: BTreeSet<String>,
    required: BTreeSet<String>,
}

fn openapi_routes() -> Vec<OpenApiRoute> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("docs/reference/openapi-gotenberg-9.yaml");
    let raw = std::fs::read_to_string(path).expect("vendored OpenAPI is readable");
    let document: Yaml = serde_yaml::from_str(&raw).expect("vendored OpenAPI is valid YAML");
    let paths = mapping(&document, "paths")
        .and_then(Yaml::as_mapping)
        .expect("OpenAPI has paths");
    let mut routes = Vec::new();
    for (key, value) in paths {
        let Some(path) = key.as_str() else {
            continue;
        };
        if !path.starts_with("/forms/") {
            continue;
        }
        let Some(post) = mapping(value, "post") else {
            continue;
        };
        let schema = mapping(post, "requestBody")
            .and_then(|body| mapping(body, "content"))
            .and_then(|content| content.as_mapping())
            .and_then(|content| {
                content
                    .get(Yaml::String("multipart/form-data".into()))
                    .and_then(|media| mapping(media, "schema"))
            })
            .expect("form route has a multipart schema");
        let fields = mapping(schema, "properties")
            .and_then(Yaml::as_mapping)
            .map(|properties| {
                properties
                    .keys()
                    .filter_map(Yaml::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let required = sequence_strings(mapping(schema, "required"));
        routes.push(OpenApiRoute {
            path: path.to_string(),
            fields,
            required,
        });
    }
    routes
}

#[test]
fn route_table_matches_the_vendored_openapi() {
    let openapi = openapi_routes();
    assert_eq!(openapi.len(), 43);
    assert_eq!(routes::ROUTES.len(), 43);
    for route in &openapi {
        let spec = routes::find(&route.path)
            .unwrap_or_else(|| panic!("{} is missing from routes.rs", route.path));
        let fields: BTreeSet<String> = spec.fields.iter().map(|f| f.to_string()).collect();
        assert_eq!(fields, route.fields, "fields differ for {}", route.path);
        let required: BTreeSet<String> = spec.required.iter().map(|f| f.to_string()).collect();
        assert_eq!(
            required, route.required,
            "required differ for {}",
            route.path
        );
    }
}

#[tokio::test]
async fn every_documented_field_is_accepted_and_unknown_fields_are_rejected() {
    let app = app();
    for route in openapi_routes() {
        let (status, _, body) = send(
            app.clone(),
            post(&route.path, &[("__unknown__", None, b"1")]),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{}", route.path);
        assert!(
            String::from_utf8_lossy(&body).contains("form field '__unknown__' is not allowed"),
            "{}: {}",
            route.path,
            String::from_utf8_lossy(&body)
        );

        for field in &route.fields {
            let upload = field == "files" || field == "archives";
            let parts = if upload {
                vec![(field.as_str(), Some("x.pdf"), b"x".as_slice())]
            } else {
                vec![(field.as_str(), None, b"x".as_slice())]
            };
            let (_, _, body) = send(app.clone(), post(&route.path, &parts)).await;
            let text = String::from_utf8_lossy(&body);
            assert!(
                !text.contains(&format!("form field '{field}' is not allowed")),
                "{}: documented field '{field}' was rejected: {text}",
                route.path
            );
        }
    }
}

#[tokio::test]
async fn every_route_reports_its_missing_required_field() {
    let app = app();
    for route in openapi_routes() {
        let (status, _, body) = send(app.clone(), post(&route.path, &[])).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{}", route.path);
        let text = String::from_utf8_lossy(&body);
        let spec = routes::find(&route.path).unwrap();
        if let Some(required) = spec.required.first() {
            assert!(
                text.contains(&format!("form field '{required}' is required")),
                "{}: expected missing '{required}', got {text}",
                route.path
            );
        }
    }
}

#[test]
fn every_documented_error_code_is_mapped() {
    let cases = [
        (Error::BadRequest(String::new()), 400),
        (Error::Unauthorized(String::new()), 401),
        (Error::Forbidden(String::new()), 403),
        (Error::NotFound(String::new()), 404),
        (Error::MethodNotAllowed(String::new()), 405),
        (Error::Conflict(String::new()), 409),
        (Error::ClientClosed(String::new()), 499),
        (Error::TooLarge(String::new()), 413),
        (Error::UnsupportedMediaType(String::new()), 415),
        (Error::Unprocessable(String::new()), 422),
        (Error::QueueFull(String::new()), 429),
        (Error::Internal(String::new()), 500),
        (Error::Unimplemented(String::new()), 501),
        (Error::Timeout(String::new()), 503),
        (Error::Unavailable(String::new()), 503),
    ];
    for (error, expected) in cases {
        assert_eq!(error.status().as_u16(), expected);
    }
}

#[tokio::test]
async fn contract_headers_are_present_on_a_successful_pdf_route() {
    let src = include_bytes!("corpus/sample.pdf");
    let (content_type, body) =
        multipart(&[("files", Some("sample.pdf"), src), ("angle", None, b"90")]);
    let request = Request::builder()
        .method("POST")
        .uri("/forms/pdf/rotate")
        .header(header::CONTENT_TYPE, content_type)
        .header("Gotenberg-Trace", "trace-123")
        .header("Gotenberg-File-Order", "alnum")
        .body(Body::from(body))
        .unwrap();
    let (status, headers, body) = send(app(), request).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    assert_eq!(headers["Gotenberg-Trace"], "trace-123");
    assert_eq!(headers["Gotenberg-File-Order-Applied"], "alnum");
    assert!(!headers["Gotenberg-Version"].is_empty());
    assert!(!headers["Gotenberg-Queue-Time"].is_empty());
    assert!(
        headers[header::CONTENT_DISPOSITION]
            .to_str()
            .unwrap()
            .contains("sample.pdf")
    );
}

#[derive(Debug, serde::Deserialize)]
struct GoldenExpectation {
    route: String,
    #[serde(default)]
    fields: std::collections::BTreeMap<String, String>,
    status: u16,
    content_type: String,
    filename: Option<String>,
    pages: Option<usize>,
    #[serde(default)]
    requires_renderer: bool,
    #[serde(default)]
    page_bbox: Option<[f64; 4]>,
    #[serde(default)]
    has_image: Option<bool>,
}

fn renderer_binary() -> Option<String> {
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

fn golden_app() -> (Router, bool) {
    match renderer_binary() {
        Some(bin) => (
            api::router(Config::parse_from([
                "gotenberg-rs",
                "--renderer-bin",
                bin.as_str(),
            ])),
            true,
        ),
        None => (api::router(Config::parse_from(["gotenberg-rs"])), false),
    }
}

#[tokio::test]
async fn golden_corpus_checks_status_headers_page_count_and_page_box() {
    let (app, has_renderer) = golden_app();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    let expected: std::collections::BTreeMap<String, GoldenExpectation> =
        serde_json::from_str(&std::fs::read_to_string(root.join("expected.json")).unwrap())
            .unwrap();
    for (fixture, expectation) in expected {
        let bytes = std::fs::read(root.join(&fixture)).unwrap();
        let upload_name = if fixture.ends_with(".html") {
            "index.html".to_string()
        } else {
            fixture.clone()
        };
        let mut parts: Vec<(&str, Option<&str>, &[u8])> = Vec::new();
        parts.push(("files", Some(upload_name.as_str()), bytes.as_slice()));
        for (name, value) in &expectation.fields {
            parts.push((name.as_str(), None, value.as_bytes()));
        }
        let (status, headers, body) = send(app.clone(), post(&expectation.route, &parts)).await;
        if expectation.requires_renderer && !has_renderer {
            assert_eq!(
                status,
                StatusCode::NOT_FOUND,
                "{fixture}: renderer is unavailable"
            );
            continue;
        }
        assert_eq!(
            status.as_u16(),
            expectation.status,
            "{fixture} {}: {}",
            expectation.route,
            String::from_utf8_lossy(&body)
        );
        let content_type = headers
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("");
        assert!(
            content_type.starts_with(&expectation.content_type),
            "{fixture}: content type {content_type}"
        );
        match expectation.filename {
            Some(filename) => {
                let disposition = headers
                    .get(header::CONTENT_DISPOSITION)
                    .and_then(|value| value.to_str().ok())
                    .unwrap_or("");
                assert!(
                    disposition.contains(&filename),
                    "{fixture}: disposition {disposition}"
                );
                if let Some(pages) = expectation.pages {
                    let doc = lopdf::Document::load_mem(&body).unwrap();
                    assert_eq!(doc.get_pages().len(), pages, "{fixture} page count");
                    if let Some(expected_box) = expectation.page_bbox {
                        let page_id = *doc.get_pages().values().next().expect("one page");
                        let page = doc.get_dictionary(page_id).expect("page dictionary");
                        let media_box = page
                            .get(b"MediaBox")
                            .and_then(|value| value.as_array())
                            .expect("MediaBox array");
                        let values: Vec<f64> = media_box
                            .iter()
                            .map(|value| value.as_float().map(|v| v as f64).unwrap_or(0.0))
                            .collect();
                        assert_eq!(values, expected_box.to_vec(), "{fixture} MediaBox");
                    }
                    if expectation.has_image == Some(true) {
                        let image = doc.objects.values().any(|object| match object {
                            lopdf::Object::Stream(stream) => {
                                stream
                                    .dict
                                    .get(b"Subtype")
                                    .ok()
                                    .and_then(|value| value.as_name().ok())
                                    == Some(b"Image")
                            }
                            _ => false,
                        });
                        assert!(image, "{fixture}: raster PDF must embed an image");
                    }
                }
            }
            None => {
                assert!(headers.get(header::CONTENT_DISPOSITION).is_none());
            }
        }
    }
}
