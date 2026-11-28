//! Engine tests: LibreOffice driven as a subprocess, queue refusal, budgets, cancellation.

use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode, header},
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

/// A `soffice` stand-in: parses the flags the driver sends and writes a PDF where it expects
/// one. `delay` simulates a slow conversion.
fn fake_soffice(dir: &Path, delay: &str) -> PathBuf {
    let path = dir.join("soffice");
    let script = format!(
        r#"#!/bin/sh
outdir=''
input=''
while [ $# -gt 0 ]; do
  case "$1" in
    --outdir) outdir="$2"; shift 2 ;;
    --convert-to) shift 2 ;;
    -env:*) shift ;;
    --*) shift ;;
    *) input="$1"; shift ;;
  esac
done
sleep {delay}
base=$(basename "$input")
printf '%%PDF-1.7 fake' > "$outdir/$base.pdf"
"#
    );
    std::fs::write(&path, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    path
}

fn multipart(parts: &[(&str, Option<&str>, &[u8])]) -> (String, Vec<u8>) {
    let boundary = "----gotenberg-rs-engine";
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

async fn send(app: Router, request: Request<Body>) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let response = app.oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, headers, body.to_vec())
}

/// A ZIP holding `entries`, built in memory.
fn archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut buffer = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut buffer);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for (name, content) in entries {
            zip.start_file(*name, options).unwrap();
            std::io::Write::write_all(&mut zip, content).unwrap();
        }
        zip.finish().unwrap();
    }
    buffer.into_inner()
}

fn zip_names(bytes: &[u8]) -> Vec<String> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    (0..archive.len())
        .map(|index| {
            archive
                .by_index(index)
                .unwrap()
                .name()
                .unwrap()
                .into_owned()
        })
        .collect()
}

/// A minimal valid DOCX: one paragraph, enough for office2pdf to lay out a page.
fn docx() -> Vec<u8> {
    archive(&[
        (
            "[Content_Types].xml",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
<Default Extension="xml" ContentType="application/xml"/>
<Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
</Types>"#,
        ),
        (
            "_rels/.rels",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#,
        ),
        (
            "word/document.xml",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
<w:body><w:p><w:r><w:t>Hello from office2pdf</w:t></w:r></w:p></w:body>
</w:document>"#,
        ),
    ])
}

#[tokio::test]
async fn a_docx_is_converted_without_soffice() {
    // No --libreoffice-bin: the built-in office2pdf engine must carry the route.
    let (status, headers, body) = send(
        app(&[]),
        request(
            "/forms/libreoffice/convert",
            &[("files", Some("report.docx"), &docx())],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    assert_eq!(headers[header::CONTENT_TYPE], "application/pdf");
    assert_eq!(
        headers[header::CONTENT_DISPOSITION],
        "attachment; filename=\"report.docx.pdf\""
    );
    assert!(body.starts_with(b"%PDF"));
}

#[tokio::test]
async fn an_unsupported_format_without_soffice_names_libreoffice() {
    let (status, _, body) = send(
        app(&[]),
        request(
            "/forms/libreoffice/convert",
            &[("files", Some("report.odt"), b"odt bytes")],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
    let body = String::from_utf8_lossy(&body);
    assert!(body.contains("report.odt"), "{body}");
    assert!(body.contains("--libreoffice-bin"), "{body}");
}

#[tokio::test]
async fn a_document_is_converted_and_named_after_itself() {
    let temp = tempfile::TempDir::new().unwrap();
    let soffice = fake_soffice(temp.path(), "0");
    let (status, headers, body) = send(
        app(&["--libreoffice-bin", soffice.to_str().unwrap()]),
        request(
            "/forms/libreoffice/convert",
            &[("files", Some("report.docx"), b"docx")],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    assert_eq!(headers[header::CONTENT_TYPE], "application/pdf");
    assert_eq!(
        headers[header::CONTENT_DISPOSITION],
        "attachment; filename=\"report.docx.pdf\""
    );
    assert!(body.starts_with(b"%PDF-1.7 fake"));
}

#[tokio::test]
async fn several_documents_give_one_pdf_each_in_an_archive() {
    let temp = tempfile::TempDir::new().unwrap();
    let soffice = fake_soffice(temp.path(), "0");
    let (status, headers, body) = send(
        app(&["--libreoffice-bin", soffice.to_str().unwrap()]),
        request(
            "/forms/libreoffice/convert",
            &[
                ("files", Some("a.docx"), b"a"),
                ("files", Some("b.docx"), b"b"),
            ],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    assert_eq!(headers[header::CONTENT_TYPE], "application/zip");
    let mut names = zip_names(&body);
    names.sort();
    assert_eq!(names, vec!["a.docx.pdf", "b.docx.pdf"]);
}

#[tokio::test]
async fn a_merge_stage_is_not_pretended() {
    let temp = tempfile::TempDir::new().unwrap();
    let soffice = fake_soffice(temp.path(), "0");
    let (status, _, body) = send(
        app(&["--libreoffice-bin", soffice.to_str().unwrap()]),
        request(
            "/forms/libreoffice/convert",
            &[
                ("files", Some("a.docx"), b"a"),
                ("files", Some("b.docx"), b"b"),
                ("stages", None, br#"[{"op":"merge"}]"#),
            ],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
    assert!(String::from_utf8_lossy(&body).contains("'stages'"));
}

#[tokio::test]
async fn an_unimplemented_libreoffice_option_names_itself() {
    let temp = tempfile::TempDir::new().unwrap();
    let soffice = fake_soffice(temp.path(), "0");
    let (status, _, body) = send(
        app(&["--libreoffice-bin", soffice.to_str().unwrap()]),
        request(
            "/forms/libreoffice/convert",
            &[
                ("files", Some("a.docx"), b"a"),
                ("nativePdfa", None, b"PDF/A-2b"),
            ],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
    assert!(String::from_utf8_lossy(&body).contains("'nativePdfa'"));
}

#[tokio::test]
async fn a_full_queue_answers_429_immediately() {
    let temp = tempfile::TempDir::new().unwrap();
    let soffice = fake_soffice(temp.path(), "0.5");
    let app = app(&[
        "--libreoffice-bin",
        soffice.to_str().unwrap(),
        "--libreoffice-max-queue-size",
        "1",
    ]);
    let first = send(
        app.clone(),
        request(
            "/forms/libreoffice/convert",
            &[("files", Some("a.docx"), b"a")],
        ),
    );
    let second = send(
        app,
        request(
            "/forms/libreoffice/convert",
            &[("files", Some("b.docx"), b"b")],
        ),
    );
    let (first, second) = tokio::join!(first, second);
    let statuses = [first.0, second.0];
    assert!(
        statuses.contains(&StatusCode::OK) && statuses.contains(&StatusCode::TOO_MANY_REQUESTS),
        "expected one success and one 429, got {statuses:?}"
    );
    let refuses = if first.0 == StatusCode::TOO_MANY_REQUESTS {
        first
    } else {
        second
    };
    assert_eq!(refuses.1[header::RETRY_AFTER], "1");
}

#[tokio::test]
async fn a_conversion_that_overruns_is_killed_and_answers_503() {
    let temp = tempfile::TempDir::new().unwrap();
    let soffice = fake_soffice(temp.path(), "5");
    let started = Instant::now();
    let (status, _, body) = send(
        app(&[
            "--libreoffice-bin",
            soffice.to_str().unwrap(),
            "--api-timeout",
            "300ms",
        ]),
        request(
            "/forms/libreoffice/convert",
            &[("files", Some("a.docx"), b"a")],
        ),
    )
    .await;
    let elapsed = started.elapsed();
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(String::from_utf8_lossy(&body).contains("300ms"));
    assert!(
        elapsed < Duration::from_secs(3),
        "the child was not killed: {elapsed:?}"
    );
}

#[tokio::test]
async fn archives_are_expanded_and_each_entry_is_converted() {
    let temp = tempfile::TempDir::new().unwrap();
    let soffice = fake_soffice(temp.path(), "0");
    let zip = archive(&[("a.docx", b"a"), ("sub/b.docx", b"b")]);
    let (status, headers, body) = send(
        app(&["--libreoffice-bin", soffice.to_str().unwrap()]),
        request(
            "/forms/libreoffice/convert",
            &[("archives", Some("docs.zip"), &zip)],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    assert_eq!(headers[header::CONTENT_TYPE], "application/zip");
    let mut names = zip_names(&body);
    names.sort();
    // `sub/b.docx` loses its directory: an entry can never escape the request's temp dir.
    assert_eq!(names, vec!["a.docx.pdf", "b.docx.pdf"]);
}

#[tokio::test]
async fn a_zip_bomb_is_a_413_not_an_oom() {
    let temp = tempfile::TempDir::new().unwrap();
    let soffice = fake_soffice(temp.path(), "0");
    let zeros = vec![0u8; 1024 * 1024];
    let zip = archive(&[("bomb.docx", &zeros)]);
    let (status, _, body) = send(
        app(&["--libreoffice-bin", soffice.to_str().unwrap()]),
        request(
            "/forms/libreoffice/convert",
            &[("archives", Some("bomb.zip"), &zip)],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert!(
        String::from_utf8_lossy(&body).contains("expands more than"),
        "{}",
        String::from_utf8_lossy(&body)
    );
}

#[tokio::test]
async fn health_reports_which_office_engine_serves_the_route() {
    let temp = tempfile::TempDir::new().unwrap();
    let soffice = fake_soffice(temp.path(), "0");
    let (status, _, body) = send(
        app(&["--libreoffice-bin", soffice.to_str().unwrap()]),
        Request::builder()
            .uri("/health")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["details"]["engines"]["libreoffice"], "libreoffice");
    assert_eq!(json["details"]["engines"]["pdf"], "not-implemented");

    // Without soffice the built-in engine carries the route, and says so.
    let (_, _, body) = send(
        app(&[]),
        Request::builder()
            .uri("/health")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["details"]["engines"]["libreoffice"], "office2pdf");
}

#[tokio::test]
async fn an_allow_list_limits_download_from_hosts() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let server = axum::Router::new().route("/file.pdf", axum::routing::get(|| async { "x" }));
        let _ = axum::serve(listener, server).await;
    });
    let json = format!(r#""http://{address}/file.pdf""#);

    let (status, _, _) = send(
        app(&["--deny-private-ips=false", "--allow-list", "example.com"]),
        request(
            "/forms/pdf/merge",
            &[
                ("files", Some("a.pdf"), b"%PDF"),
                ("downloadFrom", None, json.as_bytes()),
            ],
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "the host is not on the allow-list"
    );

    let (status, _, _) = send(
        app(&["--deny-private-ips=false", "--deny-list", "127.0.0.1"]),
        request(
            "/forms/pdf/merge",
            &[
                ("files", Some("a.pdf"), b"%PDF"),
                ("downloadFrom", None, json.as_bytes()),
            ],
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "the host is on the deny-list"
    );
}
