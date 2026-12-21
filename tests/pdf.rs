//! PDF engine tests: structural stages, page grammar integration, attachments, bookmarks, text.

use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode, header},
};
use clap::Parser;
use gotenberg_rs::{api, config::Config};
use lopdf::{Document, Object, Stream, content::Content, content::Operation, dictionary};
use tower::ServiceExt;

fn app() -> Router {
    api::router(Config::parse_from(["gotenberg-rs"]))
}

fn multipart(parts: &[(&str, Option<&str>, &[u8])]) -> (String, Vec<u8>) {
    let boundary = "----gotenberg-rs-pdf";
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

async fn send(request: Request<Body>) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let response = app().oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, headers, body.to_vec())
}

fn base_document(pages: &[&str]) -> Document {
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let font_id = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Courier",
    });
    let resources_id = doc.add_object(dictionary! {
        "Font" => dictionary! { "F1" => font_id },
    });
    let mut kids = Vec::new();
    for text in pages {
        let content = Content {
            operations: vec![
                Operation::new("BT", vec![]),
                Operation::new("Tf", vec!["F1".into(), 18.into()]),
                Operation::new("Td", vec![72.into(), 720.into()]),
                Operation::new("Tj", vec![Object::string_literal(*text)]),
                Operation::new("ET", vec![]),
            ],
        };
        let content_id = doc.add_object(Stream::new(dictionary! {}, content.encode().unwrap()));
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => content_id,
        });
        kids.push(Object::Reference(page_id));
    }
    let pages = dictionary! {
        "Type" => "Pages",
        "Kids" => Object::Array(kids),
        "Count" => pages.len() as i64,
        "Resources" => Object::Reference(resources_id),
        "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
    };
    doc.objects.insert(pages_id, Object::Dictionary(pages));
    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", catalog_id);
    doc
}

fn pdf(pages: &[&str]) -> Vec<u8> {
    let mut doc = base_document(pages);
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).unwrap();
    bytes
}

fn load(bytes: &[u8]) -> Document {
    Document::load_mem(bytes).unwrap()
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

fn zip_entry(bytes: &[u8], name: &str) -> Vec<u8> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut entry = archive.by_name(name).unwrap();
    let mut data = Vec::new();
    std::io::Read::read_to_end(&mut entry, &mut data).unwrap();
    data
}

#[tokio::test]
async fn merge_appends_pdfs_and_names_the_result_after_the_first() {
    let a = pdf(&["a1", "a2"]);
    let b = pdf(&["b1"]);
    let (status, headers, body) = send(request(
        "/forms/pdf/merge",
        &[("files", Some("a.pdf"), &a), ("files", Some("b.pdf"), &b)],
    ))
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    assert_eq!(headers[header::CONTENT_TYPE], "application/pdf");
    assert_eq!(
        headers[header::CONTENT_DISPOSITION],
        "attachment; filename=\"a.pdf\""
    );
    let merged = load(&body);
    assert_eq!(merged.get_pages().len(), 3);
    let text = merged.extract_text(&[1, 2, 3]).unwrap();
    let a1 = text.find("a1").unwrap();
    let a2 = text.find("a2").unwrap();
    let b1 = text.find("b1").unwrap();
    assert!(a1 < a2 && a2 < b1, "{text}");
}

#[tokio::test]
async fn invalid_pdf_is_a_400_problem() {
    let (status, headers, body) = send(request(
        "/forms/pdf/merge",
        &[("files", Some("bad.pdf"), b"%PDF-not-really")],
    ))
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(headers[header::CONTENT_TYPE], "application/problem+json");
    let text = String::from_utf8_lossy(&body);
    assert!(text.contains("bad.pdf"), "{text}");
    assert!(text.contains("not a readable PDF"), "{text}");
}

#[tokio::test]
async fn select_reorders_pages_and_delete_removes_them() {
    let src = pdf(&["one", "two", "three"]);
    let (status, _, body) = send(request(
        "/forms/pdf/select",
        &[("files", Some("doc.pdf"), &src), ("pages", None, b"3,1")],
    ))
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let selected = load(&body);
    assert_eq!(selected.get_pages().len(), 2);
    let text = selected.extract_text(&[1, 2]).unwrap();
    let three = text.find("three").unwrap();
    let one = text.find("one").unwrap();
    assert!(three < one, "{text}");

    let (status, _, body) = send(request(
        "/forms/pdf/delete",
        &[("files", Some("doc.pdf"), &src), ("pages", None, b"2")],
    ))
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let deleted = load(&body);
    assert_eq!(deleted.get_pages().len(), 2);
    let text = deleted.extract_text(&[1, 2]).unwrap();
    assert!(text.contains("one") && text.contains("three"), "{text}");
    assert!(!text.contains("two"), "{text}");
}

#[tokio::test]
async fn page_errors_are_typed_400() {
    let src = pdf(&["one", "two"]);
    let (status, _, body) = send(request(
        "/forms/pdf/select",
        &[("files", Some("doc.pdf"), &src), ("pages", None, b"5")],
    ))
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(String::from_utf8_lossy(&body).contains("exceedsPageCount"));
    let (status, _, body) = send(request(
        "/forms/pdf/select",
        &[("files", Some("doc.pdf"), &src), ("pages", None, b"boom")],
    ))
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(String::from_utf8_lossy(&body).contains("nativePagesSyntaxError"));
}

#[tokio::test]
async fn rotate_sets_rotation_and_rejects_other_angles() {
    let src = pdf(&["one", "two"]);
    let (status, _, body) = send(request(
        "/forms/pdf/rotate",
        &[
            ("files", Some("doc.pdf"), &src),
            ("angle", None, b"90"),
            ("pages", None, b"2"),
        ],
    ))
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let rotated = load(&body);
    let pages = rotated.get_pages();
    assert!(
        !rotated
            .get_dictionary(*pages.get(&1).unwrap())
            .unwrap()
            .has(b"Rotate")
    );
    assert_eq!(
        rotated
            .get_dictionary(*pages.get(&2).unwrap())
            .unwrap()
            .get(b"Rotate")
            .unwrap()
            .as_i64()
            .unwrap(),
        90
    );

    let (status, _, body) = send(request(
        "/forms/pdf/rotate",
        &[("files", Some("doc.pdf"), &src), ("angle", None, b"45")],
    ))
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(String::from_utf8_lossy(&body).contains("multiple of 90"));
}

#[tokio::test]
async fn split_every_and_ranges_produce_named_parts() {
    let src = pdf(&["one", "two", "three"]);
    let (status, headers, body) = send(request(
        "/forms/pdf/split",
        &[("files", Some("report.pdf"), &src), ("every", None, b"1")],
    ))
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    assert_eq!(headers[header::CONTENT_TYPE], "application/zip");
    let mut names = zip_names(&body);
    names.sort();
    assert_eq!(names, vec!["report_0.pdf", "report_1.pdf", "report_2.pdf"]);
    let part1 = load(&zip_entry(&body, "report_1.pdf"));
    assert_eq!(part1.get_pages().len(), 1);
    assert!(part1.extract_text(&[1]).unwrap().contains("two"));

    let (status, headers, body) = send(request(
        "/forms/pdf/split",
        &[
            ("files", Some("report.pdf"), &src),
            ("ranges", None, br#"["2","3"]"#),
        ],
    ))
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    assert_eq!(headers[header::CONTENT_TYPE], "application/zip");
    assert_eq!(zip_names(&body).len(), 2);

    let (status, _, body) = send(request(
        "/forms/pdf/split",
        &[
            ("files", Some("report.pdf"), &src),
            ("every", None, b"1"),
            ("ranges", None, br#"["1"]"#),
        ],
    ))
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(String::from_utf8_lossy(&body).contains("not both"));
}

#[tokio::test]
async fn flatten_form_burns_widgets_and_drops_the_form() {
    let mut doc = base_document(&["form"]);
    let page_id = *doc.get_pages().get(&1).unwrap();
    let appearance = Stream::new(
        dictionary! {
            "Type" => Object::Name(b"XObject".to_vec()),
            "Subtype" => Object::Name(b"Form".to_vec()),
            "BBox" => vec![0.into(), 0.into(), 100.into(), 20.into()],
        },
        b"0 0 1 rg 0 0 100 20 re f".to_vec(),
    );
    let appearance_id = doc.add_object(appearance);
    let annot_id = doc.add_object(dictionary! {
        "Type" => Object::Name(b"Annot".to_vec()),
        "Subtype" => Object::Name(b"Widget".to_vec()),
        "Rect" => vec![10.into(), 10.into(), 110.into(), 30.into()],
        "AP" => dictionary! { "N" => appearance_id },
        "FT" => Object::Name(b"Tx".to_vec()),
        "T" => Object::string_literal("field1"),
    });
    doc.get_dictionary_mut(page_id)
        .unwrap()
        .set("Annots", vec![Object::Reference(annot_id)]);
    let catalog_id = doc.trailer.get(b"Root").unwrap().as_reference().unwrap();
    doc.get_dictionary_mut(catalog_id).unwrap().set(
        "AcroForm",
        dictionary! { "Fields" => vec![Object::Reference(annot_id)] },
    );
    let mut src = Vec::new();
    doc.save_to(&mut src).unwrap();

    let (status, _, body) = send(request(
        "/forms/pdf/flatten-form",
        &[("files", Some("form.pdf"), &src)],
    ))
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let flat = load(&body);
    let catalog = flat.catalog().unwrap();
    assert!(!catalog.has(b"AcroForm"));
    let page_id = *flat.get_pages().get(&1).unwrap();
    let page = flat.get_dictionary(page_id).unwrap();
    assert!(!page.has(b"Annots"));
    let content = flat.get_page_content(page_id);
    assert!(
        String::from_utf8_lossy(&content).contains("Do"),
        "{}",
        String::from_utf8_lossy(&content)
    );
}

#[tokio::test]
async fn attach_then_extract_attachment_roundtrips() {
    let src = pdf(&["invoice"]);
    let (status, _, body) = send(request(
        "/forms/pdf/attach",
        &[
            ("files", Some("invoice.pdf"), &src),
            ("files", Some("factur-x.xml"), b"<invoice/>"),
            ("file", None, b"factur-x.xml"),
            ("name", None, b"readme.xml"),
            ("relationship", None, b"Source"),
        ],
    ))
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let attached = load(&body);
    assert!(attached.catalog().unwrap().has(b"AF"));
    assert!(attached.catalog().unwrap().has(b"Names"));

    let (status, headers, body) = send(request(
        "/forms/pdf/extract-attachments",
        &[
            ("files", Some("invoice.pdf"), &body),
            ("name", None, b"readme.xml"),
        ],
    ))
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    assert_eq!(body, b"<invoice/>");
    assert!(
        headers[header::CONTENT_DISPOSITION]
            .to_str()
            .unwrap()
            .contains("invoice_readme.xml")
    );
}

#[tokio::test]
async fn extract_text_respects_page_order_and_separates_with_form_feed() {
    let src = pdf(&["alpha", "beta", "gamma"]);
    let (status, headers, body) = send(request(
        "/forms/pdf/extract-text",
        &[("files", Some("report.pdf"), &src), ("pages", None, b"3,1")],
    ))
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    assert!(
        headers[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("text/plain")
    );
    let text = String::from_utf8_lossy(&body);
    let gamma = text.find("gamma").unwrap();
    let alpha = text.find("alpha").unwrap();
    assert!(gamma < alpha, "{text}");
    assert!(text.contains('\u{000C}'), "{text:?}");
    assert!(
        headers[header::CONTENT_DISPOSITION]
            .to_str()
            .unwrap()
            .contains("report.txt")
    );
}

#[tokio::test]
async fn set_bookmarks_writes_an_outline_tree() {
    let src = pdf(&["one", "two"]);
    let (status, _, body) = send(request(
        "/forms/pdf/set-bookmarks",
        &[
            ("files", Some("doc.pdf"), &src),
            (
                "bookmarks",
                None,
                br#"[
                    {"title":"Chapter 1","pageNumber":1,"children":[
                        {"title":"Section 1.1","pageNumber":2}
                    ]},
                    {"title":"Chapter 2","pageNumber":2}
                ]"#,
            ),
        ],
    ))
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let doc = load(&body);
    assert!(doc.catalog().unwrap().has(b"Outlines"));
    assert!(String::from_utf8_lossy(&body).contains("Chapter 1"));
    assert!(String::from_utf8_lossy(&body).contains("Section 1.1"));
}

#[tokio::test]
async fn unsupported_documented_option_is_a_typed_501() {
    let src = pdf(&["one"]);
    let (status, _, body) = send(request(
        "/forms/pdf/merge",
        &[
            ("files", Some("a.pdf"), &src),
            ("fileBookmarks", None, b"{}"),
        ],
    ))
    .await;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
    assert!(String::from_utf8_lossy(&body).contains("fileBookmarks"));
}

#[tokio::test]
async fn extract_attachments_without_any_is_a_400() {
    let src = pdf(&["one"]);
    let (status, _, body) = send(request(
        "/forms/pdf/extract-attachments",
        &[("files", Some("a.pdf"), &src)],
    ))
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(String::from_utf8_lossy(&body).contains("has no attachments"));
}
