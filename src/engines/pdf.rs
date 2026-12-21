//! In-process PDF engine backed by `lopdf`.
//!
//! Implemented so far: page selections (grammar in [`pages`]), structural stages (`merge`,
//! `split`, `select`, `delete`, `rotate`, `flatten-form`), attachments (`attach`,
//! `extract-attachments`) and text extraction (`extract-text`), plus `set-bookmarks`.
//! Every other `/forms/pdf/*` route keeps answering a typed `501`.

pub mod pages;

mod ops;
pub(crate) mod pipe;
mod stamps;

use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
};

use lopdf::{
    Bookmark, Dictionary, Document, Object, ObjectId, Stream, content::Content, content::Operation,
    decode_text_string, dictionary, text_string,
};
use serde::Deserialize;

use crate::{
    api::{
        output::{Output, safe_name},
        request::Job,
    },
    config::Config,
    error::Error,
};

/// Honest `/health` value while the 36 PDF routes are only partly implemented.
pub const STATUS: &str = "lopdf (partial)";

const MAX_TREE_DEPTH: usize = 32;
const MAX_STREAM_BYTES: usize = 256 * 1024 * 1024;

#[derive(Debug)]
pub(crate) struct OwnedUpload {
    pub(crate) filename: String,
    pub(crate) path: PathBuf,
}

#[derive(Debug)]
pub(crate) struct OwnedRequest {
    pub(crate) route: &'static str,
    pub(crate) temp: PathBuf,
    pub(crate) uploads: Vec<OwnedUpload>,
    pub(crate) fields: BTreeMap<String, String>,
}

/// Applies a PDF stage pipeline to a rendered PDF (used by `/forms/chromium/convert/*`).
pub(crate) fn pipe_route_for_render(req: OwnedRequest) -> Result<Vec<Output>, Error> {
    pipe::pipe_route(&req)
}

/// File names referenced by a `stages` field, validated before anything is rendered.
pub(crate) fn pipe_referenced_files(raw: &str) -> Result<Vec<String>, Error> {
    pipe::referenced_file_names(raw)
}

pub async fn convert(job: &Job, config: &Config) -> Result<Vec<Output>, Error> {
    if !is_supported(job.route.path) && !ops::handles(job.route.path) {
        return Err(Error::Unimplemented(format!(
            "{} is part of the Gotenberg 9 contract, but its engine is not implemented in \
             gotenberg-rs {}: no conversion was attempted",
            job.route.path,
            env!("CARGO_PKG_VERSION")
        )));
    }
    let request = OwnedRequest {
        route: job.route.path,
        temp: job.temp.path().to_path_buf(),
        uploads: job
            .uploads
            .iter()
            .map(|upload| OwnedUpload {
                filename: upload.filename.clone(),
                path: upload.path.clone(),
            })
            .collect(),
        fields: job.fields.clone(),
    };
    let budget = config.api_timeout;
    let task = tokio::task::spawn_blocking(move || run(request));
    match tokio::time::timeout(budget, task).await {
        Err(_) => Err(Error::Timeout(format!(
            "PDF processing did not finish within {}",
            humantime::format_duration(budget)
        ))),
        Ok(joined) => joined.map_err(|e| Error::Internal(format!("the PDF task failed: {e}")))?,
    }
}

fn is_supported(route: &str) -> bool {
    matches!(
        route,
        "/forms/pdf/merge"
            | "/forms/pdf/split"
            | "/forms/pdf/select"
            | "/forms/pdf/delete"
            | "/forms/pdf/rotate"
            | "/forms/pdf/flatten-form"
            | "/forms/pdf/attach"
            | "/forms/pdf/set-bookmarks"
            | "/forms/pdf/extract-text"
            | "/forms/pdf/extract-attachments"
    )
}

fn run(req: OwnedRequest) -> Result<Vec<Output>, Error> {
    if ops::handles(req.route) {
        return ops::run(req);
    }
    match req.route {
        "/forms/pdf/merge" => merge(&req),
        "/forms/pdf/split" => split(&req),
        "/forms/pdf/select" => select(&req),
        "/forms/pdf/delete" => delete(&req),
        "/forms/pdf/rotate" => rotate(&req),
        "/forms/pdf/flatten-form" => flatten_form(&req),
        "/forms/pdf/attach" => attach(&req),
        "/forms/pdf/set-bookmarks" => set_bookmarks(&req),
        "/forms/pdf/extract-text" => extract_text(&req),
        "/forms/pdf/extract-attachments" => extract_attachments(&req),
        other => Err(Error::Unimplemented(format!(
            "{other} is part of the Gotenberg 9 contract, but its engine is not implemented in \
             gotenberg-rs {}: no conversion was attempted",
            env!("CARGO_PKG_VERSION")
        ))),
    }
}

fn reject_unsupported(req: &OwnedRequest, allowed: &[&str]) -> Result<(), Error> {
    for field in req.fields.keys() {
        if matches!(field.as_str(), "files" | "archives" | "downloadFrom") {
            continue;
        }
        if !allowed.contains(&field.as_str()) {
            return Err(Error::Unimplemented(format!(
                "Invalid form data: form field '{field}' is part of the Gotenberg contract but \
                 its PDF option is not implemented yet: no conversion was attempted"
            )));
        }
    }
    Ok(())
}

fn bool_field(req: &OwnedRequest, name: &str) -> Result<Option<bool>, Error> {
    let Some(raw) = req.fields.get(name) else {
        return Ok(None);
    };
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "t" | "true" => Ok(Some(true)),
        "0" | "f" | "false" => Ok(Some(false)),
        _ => Err(Error::BadRequest(format!(
            "Invalid form data: form field '{name}' is invalid (got '{raw}', want a boolean)"
        ))),
    }
}

fn all_pages(page_count: u32) -> Vec<u32> {
    (1..=page_count).collect()
}

fn load_document(
    upload: &OwnedUpload,
    drop_signatures: bool,
    may_rewrite_signed: bool,
) -> Result<Document, Error> {
    let doc = Document::load(&upload.path).map_err(|e| {
        Error::BadRequest(format!(
            "Invalid form data: '{}' is not a readable PDF ({e})",
            upload.filename
        ))
    })?;
    if is_signed(&doc) {
        if !may_rewrite_signed {
            return Err(Error::BadRequest(format!(
                "Invalid form data: '{}' is signed; this route cannot preserve a signature yet",
                upload.filename
            )));
        }
        if !drop_signatures {
            return Err(Error::BadRequest(format!(
                "Invalid form data: '{}' is signed and this stage rewrites it; set \
                 dropSignatures=true to drop the signature",
                upload.filename
            )));
        }
    }
    Ok(doc)
}

fn is_signed(doc: &Document) -> bool {
    doc.objects.values().any(|object| {
        let dict = match object {
            Object::Dictionary(dict) => dict,
            Object::Stream(stream) => &stream.dict,
            _ => return false,
        };
        dict.get(b"Type")
            .ok()
            .and_then(|value| value.as_name().ok())
            == Some(b"Sig")
            || dict.has(b"ByteRange") && dict.has(b"Contents")
    })
}

fn save_document(doc: &mut Document, path: &Path) -> Result<(), Error> {
    doc.save(path)
        .map(|_| ())
        .map_err(|e| Error::Internal(format!("cannot write the PDF output: {e}")))
}

fn output_name(input: &str) -> String {
    input.to_string()
}

fn stem(name: &str) -> String {
    Path::new(name)
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("document")
        .to_string()
}

fn unique_output_name(taken: &mut HashMap<String, usize>, name: String) -> String {
    let count = taken.entry(name.clone()).or_insert(0);
    *count += 1;
    if *count == 1 {
        return name;
    }
    let path = Path::new(&name);
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| format!(".{e}"))
        .unwrap_or_default();
    let base = path.file_stem().and_then(|s| s.to_str()).unwrap_or(&name);
    format!("{base}-{}{ext}", *count - 1)
}

fn merge(req: &OwnedRequest) -> Result<Vec<Output>, Error> {
    reject_unsupported(req, &["dropSignatures"])?;
    let drop_signatures = bool_field(req, "dropSignatures")?.unwrap_or(false);
    if req.uploads.is_empty() {
        return Err(Error::BadRequest(
            "Invalid form data: form field 'files' is required".into(),
        ));
    }
    let mut parts = Vec::with_capacity(req.uploads.len());
    for upload in &req.uploads {
        let doc = load_document(upload, drop_signatures, true)?;
        let count = doc.get_pages().len() as u32;
        if count == 0 {
            return Err(Error::BadRequest(format!(
                "Invalid form data: '{}' has no page",
                upload.filename
            )));
        }
        parts.push((doc, all_pages(count)));
    }
    let mut merged = assemble(parts)?;
    let first_name = req
        .uploads
        .first()
        .map(|upload| output_name(&upload.filename))
        .unwrap_or_else(|| "merged.pdf".into());
    let path = req.temp.join("pdf-merge.pdf");
    save_document(&mut merged, &path)?;
    Ok(vec![Output::new(first_name, path)])
}

fn split(req: &OwnedRequest) -> Result<Vec<Output>, Error> {
    reject_unsupported(req, &["every", "ranges", "dropSignatures"])?;
    let drop_signatures = bool_field(req, "dropSignatures")?.unwrap_or(false);
    let every = match req.fields.get("every") {
        Some(raw) => {
            let value: u32 = raw.trim().parse().map_err(|_| {
                Error::BadRequest(format!(
                    "Invalid form data: form field 'every' is invalid (got '{raw}', want an integer of at least 1)"
                ))
            })?;
            if value == 0 {
                return Err(Error::BadRequest(
                    "Invalid form data: form field 'every' is invalid (want an integer of at least 1)"
                        .into(),
                ));
            }
            Some(value)
        }
        None => None,
    };
    let ranges = match req.fields.get("ranges") {
        Some(raw) => {
            let value: serde_json::Value = serde_json::from_str(raw).map_err(|e| {
                Error::BadRequest(format!(
                    "Invalid form data: form field 'ranges' is invalid (not JSON: {e})"
                ))
            })?;
            let items = value.as_array().ok_or_else(|| {
                Error::BadRequest(
                    "Invalid form data: form field 'ranges' is invalid (want a JSON array of page selections)"
                        .into(),
                )
            })?;
            if items.is_empty() {
                return Err(Error::BadRequest(
                    "Invalid form data: form field 'ranges' must select at least one page".into(),
                ));
            }
            let mut ranges = Vec::with_capacity(items.len());
            for (index, item) in items.iter().enumerate() {
                let raw = match item {
                    serde_json::Value::String(text) => text.clone(),
                    serde_json::Value::Number(number) => number.to_string(),
                    _ => {
                        return Err(Error::BadRequest(format!(
                            "Invalid form data: 'ranges' entry {index} must select pages, such as \"1-3\""
                        )));
                    }
                };
                ranges.push(raw);
            }
            Some(ranges)
        }
        None => None,
    };
    if every.is_some() && ranges.is_some() {
        return Err(Error::BadRequest(
            "Invalid form data: set 'every' or 'ranges', not both".into(),
        ));
    }
    if every.is_none() && ranges.is_none() {
        return Err(Error::BadRequest(
            "Invalid form data: set 'every' or 'ranges'".into(),
        ));
    }
    if req.uploads.is_empty() {
        return Err(Error::BadRequest(
            "Invalid form data: form field 'files' is required".into(),
        ));
    }

    let mut outputs = Vec::new();
    let mut taken = HashMap::new();
    for upload in &req.uploads {
        let doc = load_document(upload, drop_signatures, true)?;
        let count = doc.get_pages().len() as u32;
        if count == 0 {
            return Err(Error::BadRequest(format!(
                "Invalid form data: '{}' has no page",
                upload.filename
            )));
        }
        let selections: Vec<Vec<u32>> = if let Some(size) = every {
            let mut selections = Vec::new();
            let mut start = 1u32;
            while start <= count {
                let end = (start + size - 1).min(count);
                selections.push((start..=end).collect());
                start = end + 1;
            }
            selections
        } else {
            let mut selections = Vec::new();
            for spec in ranges.as_deref().unwrap_or(&[]) {
                selections.push(pages::parse(spec, count).map_err(|err| {
                    Error::BadRequest(format!(
                        "Invalid form data: form field 'ranges' is invalid ({err})"
                    ))
                })?);
            }
            selections
        };
        let base = stem(&upload.filename);
        for (index, selection) in selections.into_iter().enumerate() {
            let mut part = assemble(vec![(doc.clone(), selection)])?;
            let name = unique_output_name(&mut taken, format!("{base}_{index}.pdf"));
            let path = req.temp.join(format!("pdf-split-{}.pdf", outputs.len()));
            save_document(&mut part, &path)?;
            outputs.push(Output::new(name, path));
        }
    }
    Ok(outputs)
}

fn select(req: &OwnedRequest) -> Result<Vec<Output>, Error> {
    reject_unsupported(req, &["pages", "dropSignatures"])?;
    let drop_signatures = bool_field(req, "dropSignatures")?.unwrap_or(false);
    let spec = req.fields.get("pages").ok_or_else(|| {
        Error::BadRequest("Invalid form data: form field 'pages' is required".into())
    })?;
    let mut outputs = Vec::new();
    for upload in &req.uploads {
        let doc = load_document(upload, drop_signatures, true)?;
        let count = doc.get_pages().len() as u32;
        let selected = pages::parse(spec, count).map_err(|err| {
            Error::BadRequest(format!(
                "Invalid form data: form field 'pages' is invalid ({err})"
            ))
        })?;
        let mut out = assemble(vec![(doc, selected)])?;
        let path = req.temp.join(format!("pdf-select-{}.pdf", outputs.len()));
        save_document(&mut out, &path)?;
        outputs.push(Output::new(output_name(&upload.filename), path));
    }
    if outputs.is_empty() {
        return Err(Error::BadRequest(
            "Invalid form data: form field 'files' is required".into(),
        ));
    }
    Ok(outputs)
}

fn delete(req: &OwnedRequest) -> Result<Vec<Output>, Error> {
    reject_unsupported(req, &["pages", "dropSignatures"])?;
    let drop_signatures = bool_field(req, "dropSignatures")?.unwrap_or(false);
    let spec = req.fields.get("pages").ok_or_else(|| {
        Error::BadRequest("Invalid form data: form field 'pages' is required".into())
    })?;
    let mut outputs = Vec::new();
    for upload in &req.uploads {
        let doc = load_document(upload, drop_signatures, true)?;
        let count = doc.get_pages().len() as u32;
        let removed = pages::parse(spec, count).map_err(|err| {
            Error::BadRequest(format!(
                "Invalid form data: form field 'pages' is invalid ({err})"
            ))
        })?;
        let remaining: Vec<u32> = (1..=count).filter(|page| !removed.contains(page)).collect();
        if remaining.is_empty() {
            return Err(Error::BadRequest(
                "Invalid form data: form field 'pages' removes every page".into(),
            ));
        }
        let mut out = assemble(vec![(doc, remaining)])?;
        let path = req.temp.join(format!("pdf-delete-{}.pdf", outputs.len()));
        save_document(&mut out, &path)?;
        outputs.push(Output::new(output_name(&upload.filename), path));
    }
    if outputs.is_empty() {
        return Err(Error::BadRequest(
            "Invalid form data: form field 'files' is required".into(),
        ));
    }
    Ok(outputs)
}

fn rotate(req: &OwnedRequest) -> Result<Vec<Output>, Error> {
    reject_unsupported(req, &["angle", "pages"])?;
    let raw_angle = req.fields.get("angle").ok_or_else(|| {
        Error::BadRequest("Invalid form data: form field 'angle' is required".into())
    })?;
    let angle: i64 = raw_angle.trim().parse().map_err(|_| {
        Error::BadRequest(format!(
            "Invalid form data: form field 'angle' is invalid (got '{raw_angle}', want a multiple of 90)"
        ))
    })?;
    if angle % 90 != 0 {
        return Err(Error::BadRequest(format!(
            "Invalid form data: form field 'angle' is invalid (got '{raw_angle}', want a multiple of 90)"
        )));
    }
    let mut outputs = Vec::new();
    for upload in &req.uploads {
        let mut doc = load_document(upload, false, false)?;
        let count = doc.get_pages().len() as u32;
        let selected = match &req.fields.get("pages") {
            Some(spec) if !spec.trim().is_empty() => pages::parse(spec, count).map_err(|err| {
                Error::BadRequest(format!(
                    "Invalid form data: form field 'pages' is invalid ({err})"
                ))
            })?,
            _ => all_pages(count),
        };
        let page_map = doc.get_pages();
        let mut updates = Vec::new();
        for page in selected {
            let Some(id) = page_map.get(&page).copied() else {
                continue;
            };
            let current = inherited_rotation(&doc, id);
            let next = (current + angle).rem_euclid(360);
            updates.push((id, next));
        }
        for (id, next) in updates {
            doc.get_dictionary_mut(id)
                .map_err(|e| Error::BadRequest(format!("cannot rotate page: {e}")))?
                .set("Rotate", Object::Integer(next));
        }
        let path = req.temp.join(format!("pdf-rotate-{}.pdf", outputs.len()));
        save_document(&mut doc, &path)?;
        outputs.push(Output::new(output_name(&upload.filename), path));
    }
    if outputs.is_empty() {
        return Err(Error::BadRequest(
            "Invalid form data: form field 'files' is required".into(),
        ));
    }
    Ok(outputs)
}

fn inherited_rotation(doc: &Document, page_id: ObjectId) -> i64 {
    let mut current = Some(page_id);
    let mut depth = 0;
    while let Some(id) = current {
        if depth >= MAX_TREE_DEPTH {
            break;
        }
        depth += 1;
        let Ok(dict) = doc.get_dictionary(id) else {
            break;
        };
        if let Ok(value) = dict.get(b"Rotate").and_then(Object::as_i64) {
            return value;
        }
        current = dict.get(b"Parent").and_then(Object::as_reference).ok();
    }
    0
}

fn flatten_form(req: &OwnedRequest) -> Result<Vec<Output>, Error> {
    reject_unsupported(req, &["dropSignatures"])?;
    let drop_signatures = bool_field(req, "dropSignatures")?.unwrap_or(false);
    let mut outputs = Vec::new();
    for upload in &req.uploads {
        let mut doc = load_document(upload, drop_signatures, true)?;
        flatten_document(&mut doc)?;
        let path = req.temp.join(format!("pdf-flatten-{}.pdf", outputs.len()));
        save_document(&mut doc, &path)?;
        outputs.push(Output::new(output_name(&upload.filename), path));
    }
    if outputs.is_empty() {
        return Err(Error::BadRequest(
            "Invalid form data: form field 'files' is required".into(),
        ));
    }
    Ok(outputs)
}

fn flatten_document(doc: &mut Document) -> Result<(), Error> {
    let page_ids: Vec<(u32, ObjectId)> = doc.get_pages().into_iter().collect();
    for (page_number, page_id) in page_ids {
        let annots = page_annotation_refs(doc, page_id);
        let mut kept = Vec::new();
        let mut removed = Vec::new();
        for annot_id in annots {
            let dict = doc
                .get_dictionary(annot_id)
                .map_err(|e| Error::BadRequest(format!("cannot read annotation: {e}")))?
                .clone();
            let is_widget = dict
                .get(b"Subtype")
                .and_then(Object::as_name)
                .map(|name| name == b"Widget")
                .unwrap_or(false);
            if !is_widget {
                kept.push(Object::Reference(annot_id));
                continue;
            }
            if let Some(rect) = annotation_rect(&dict) {
                if let Some(stream) = appearance_stream(doc, &dict)? {
                    let xobject_id = doc
                        .try_add_object(Object::Stream(stream))
                        .map_err(|e| Error::Internal(format!("cannot add form appearance: {e}")))?;
                    let name = format!("GotenbergForm{}", xobject_id.0);
                    doc.add_xobject(page_id, name.as_bytes(), xobject_id)
                        .map_err(|e| {
                            Error::Internal(format!("cannot attach form appearance: {e}"))
                        })?;
                    let width = (rect[2] - rect[0]).abs().max(1.0);
                    let height = (rect[3] - rect[1]).abs().max(1.0);
                    let content = Content {
                        operations: vec![
                            Operation::new("q", vec![]),
                            Operation::new(
                                "cm",
                                vec![
                                    width.into(),
                                    0.into(),
                                    0.into(),
                                    height.into(),
                                    rect[0].into(),
                                    rect[1].into(),
                                ],
                            ),
                            Operation::new("Do", vec![Object::Name(name.into_bytes())]),
                            Operation::new("Q", vec![]),
                        ],
                    };
                    doc.add_to_page_content(page_id, content).map_err(|e| {
                        Error::Internal(format!(
                            "cannot draw form appearance on page {page_number}: {e}"
                        ))
                    })?;
                }
            }
            removed.push(annot_id);
        }
        if !removed.is_empty() {
            let remaining = if kept.is_empty() { None } else { Some(kept) };
            if let Ok(page) = doc.get_dictionary_mut(page_id) {
                match remaining {
                    Some(remaining) => page.set("Annots", remaining),
                    None => {
                        page.remove(b"Annots");
                    }
                }
            }
            for id in removed {
                let _ = doc.remove_object(&id);
            }
        }
    }
    if let Ok(catalog) = doc.catalog_mut() {
        catalog.remove(b"AcroForm");
    }
    Ok(())
}

fn page_annotation_refs(doc: &Document, page_id: ObjectId) -> Vec<ObjectId> {
    let Ok(page) = doc.get_dictionary(page_id) else {
        return Vec::new();
    };
    let Ok(annots) = page.get(b"Annots") else {
        return Vec::new();
    };
    let array = match annots {
        Object::Array(array) => array.clone(),
        Object::Reference(id) => doc
            .get_object(*id)
            .ok()
            .and_then(|object| object.as_array().ok())
            .cloned()
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    array
        .into_iter()
        .filter_map(|object| object.as_reference().ok())
        .collect()
}

fn annotation_rect(dict: &Dictionary) -> Option<[f32; 4]> {
    let rect = dict.get(b"Rect").ok()?.as_array().ok()?;
    if rect.len() != 4 {
        return None;
    }
    let number = |object: &Object| match object {
        Object::Integer(value) => Some(*value as f32),
        Object::Real(value) => Some(*value),
        _ => None,
    };
    Some([
        number(&rect[0])?,
        number(&rect[1])?,
        number(&rect[2])?,
        number(&rect[3])?,
    ])
}

fn appearance_stream(doc: &Document, dict: &Dictionary) -> Result<Option<Stream>, Error> {
    let Some(ap) = dict.get(b"AP").ok() else {
        return Ok(None);
    };
    let (_, ap) = doc
        .dereference(ap)
        .map_err(|e| Error::BadRequest(format!("cannot read form appearance: {e}")))?;
    let Ok(ap) = ap.as_dict() else {
        return Ok(None);
    };
    let Some(normal) = ap.get(b"N").ok() else {
        return Ok(None);
    };
    let (_, normal) = doc
        .dereference(normal)
        .map_err(|e| Error::BadRequest(format!("cannot read form appearance: {e}")))?;
    let stream_object = match normal {
        Object::Stream(stream) => Some(stream.clone()),
        Object::Dictionary(states) => {
            let mut found = None;
            for (_, value) in states.iter() {
                if let Ok((_, Object::Stream(stream))) = doc.dereference(value) {
                    found = Some(stream.clone());
                    break;
                }
            }
            found
        }
        _ => None,
    };
    Ok(stream_object.map(|mut stream| {
        stream.dict.set("Type", Object::Name(b"XObject".to_vec()));
        stream.dict.set("Subtype", Object::Name(b"Form".to_vec()));
        if !stream.dict.has(b"BBox") {
            stream.dict.set(
                "BBox",
                vec![
                    Object::Integer(1),
                    Object::Integer(1),
                    Object::Integer(1),
                    Object::Integer(1),
                ],
            );
        }
        stream
    }))
}

fn attach(req: &OwnedRequest) -> Result<Vec<Output>, Error> {
    reject_unsupported(req, &["file", "name", "mimeType", "relationship"])?;
    let file_name = req.fields.get("file").ok_or_else(|| {
        Error::BadRequest("Invalid form data: form field 'file' is required".into())
    })?;
    let attachment = req
        .uploads
        .iter()
        .find(|upload| upload.filename == *file_name)
        .ok_or_else(|| {
            Error::BadRequest(format!(
                "Invalid form data: form field 'file' names '{file_name}', which was not uploaded"
            ))
        })?;
    let relationship = match req.fields.get("relationship").map(|s| s.trim()) {
        None | Some("") => None,
        Some(value @ ("Source" | "Data" | "Alternative" | "Supplement" | "Unspecified")) => {
            Some(value.to_string())
        }
        Some(other) => {
            return Err(Error::BadRequest(format!(
                "Invalid form data: form field 'relationship' is invalid (got '{other}', want \
                 Source, Data, Alternative, Supplement or Unspecified)"
            )));
        }
    };
    let attachment_name = req
        .fields
        .get("name")
        .map(|name| portable_name(name))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| portable_name(&attachment.filename));
    let mime_type = req
        .fields
        .get("mimeType")
        .cloned()
        .filter(|mime| !mime.trim().is_empty())
        .unwrap_or_else(|| {
            mime_guess::from_path(&attachment_name)
                .first_or_octet_stream()
                .to_string()
        });
    let data = std::fs::read(&attachment.path)
        .map_err(|e| Error::Internal(format!("cannot read the attachment: {e}")))?;

    let mut outputs = Vec::new();
    for upload in &req.uploads {
        if upload.filename == *file_name {
            continue;
        }
        let mut doc = load_document(upload, false, false)?;
        add_attachment(
            &mut doc,
            &attachment_name,
            &mime_type,
            relationship.as_deref(),
            &data,
        )?;
        let path = req.temp.join(format!("pdf-attach-{}.pdf", outputs.len()));
        save_document(&mut doc, &path)?;
        outputs.push(Output::new(output_name(&upload.filename), path));
    }
    if outputs.is_empty() {
        return Err(Error::BadRequest(
            "Invalid form data: form field 'files' is required".into(),
        ));
    }
    Ok(outputs)
}

fn portable_name(name: &str) -> String {
    let cleaned = safe_name(name);
    if cleaned == "output" && name.trim().is_empty() {
        String::new()
    } else {
        cleaned
    }
}

fn add_attachment(
    doc: &mut Document,
    name: &str,
    mime_type: &str,
    relationship: Option<&str>,
    data: &[u8],
) -> Result<(), Error> {
    let mut params = Dictionary::new();
    params.set("Size", Object::Integer(data.len() as i64));
    let mut stream_dict = Dictionary::new();
    stream_dict.set("Type", Object::Name(b"EmbeddedFile".to_vec()));
    stream_dict.set("Subtype", Object::Name(mime_type.as_bytes().to_vec()));
    stream_dict.set("Params", params);
    let stream = Stream::new(stream_dict, data.to_vec());
    let stream_id = doc
        .try_add_object(Object::Stream(stream))
        .map_err(|e| Error::Internal(format!("cannot add attachment stream: {e}")))?;
    let mut ef = Dictionary::new();
    ef.set("F", Object::Reference(stream_id));
    ef.set("UF", Object::Reference(stream_id));
    let mut filespec = Dictionary::new();
    filespec.set("Type", Object::Name(b"Filespec".to_vec()));
    filespec.set("F", text_string(name));
    filespec.set("UF", text_string(name));
    filespec.set("EF", ef);
    if let Some(relationship) = relationship {
        filespec.set(
            "AFRelationship",
            Object::Name(relationship.as_bytes().to_vec()),
        );
    }
    let filespec_id = doc
        .try_add_object(Object::Dictionary(filespec))
        .map_err(|e| Error::Internal(format!("cannot add attachment file spec: {e}")))?;

    let root_id = doc
        .trailer
        .get(b"Root")
        .and_then(Object::as_reference)
        .map_err(|_| Error::Internal("the PDF has no catalog".into()))?;
    let names_id = match doc
        .get_dictionary(root_id)
        .and_then(|catalog| catalog.get(b"Names"))
    {
        Ok(Object::Reference(id)) => Some(*id),
        _ => None,
    };
    let names_id = match names_id {
        Some(id) => id,
        None => {
            let id = doc
                .try_add_object(Object::Dictionary(Dictionary::new()))
                .map_err(|e| Error::Internal(format!("cannot add the names dictionary: {e}")))?;
            doc.get_dictionary_mut(root_id)
                .map_err(|e| Error::Internal(format!("cannot update the PDF catalog: {e}")))?
                .set("Names", Object::Reference(id));
            id
        }
    };

    add_to_name_tree(doc, names_id, b"EmbeddedFiles", name, filespec_id)?;

    if relationship.is_some() {
        let catalog = doc
            .get_dictionary_mut(root_id)
            .map_err(|e| Error::Internal(format!("cannot update the PDF catalog: {e}")))?;
        match catalog.get_mut(b"AF") {
            Ok(Object::Array(array)) => array.push(Object::Reference(filespec_id)),
            Ok(Object::Reference(id)) => {
                let id = *id;
                if let Ok(array) = doc.get_object_mut(id).and_then(Object::as_array_mut) {
                    array.push(Object::Reference(filespec_id));
                }
            }
            _ => {
                catalog.set("AF", Object::Array(vec![Object::Reference(filespec_id)]));
            }
        }
    }
    Ok(())
}

fn add_to_name_tree(
    doc: &mut Document,
    parent_id: ObjectId,
    key: &[u8],
    name: &str,
    filespec_id: ObjectId,
) -> Result<(), Error> {
    let tree_id = {
        let parent = doc
            .get_dictionary(parent_id)
            .map_err(|e| Error::Internal(format!("cannot read the names dictionary: {e}")))?;
        match parent.get(key) {
            Ok(Object::Reference(id)) => *id,
            Ok(Object::Dictionary(dict)) => {
                let dict = dict.clone();
                let id = doc
                    .try_add_object(Object::Dictionary(dict))
                    .map_err(|e| Error::Internal(format!("cannot add the name tree: {e}")))?;
                doc.get_dictionary_mut(parent_id)
                    .map_err(|e| Error::Internal(format!("cannot update the name tree: {e}")))?
                    .set(key, Object::Reference(id));
                id
            }
            _ => {
                let id = doc
                    .try_add_object(Object::Dictionary(Dictionary::new()))
                    .map_err(|e| Error::Internal(format!("cannot add the name tree: {e}")))?;
                doc.get_dictionary_mut(parent_id)
                    .map_err(|e| Error::Internal(format!("cannot update the name tree: {e}")))?
                    .set(key, Object::Reference(id));
                id
            }
        }
    };
    add_to_name_tree_node(doc, tree_id, name, filespec_id, 0)
}

fn add_to_name_tree_node(
    doc: &mut Document,
    node_id: ObjectId,
    name: &str,
    filespec_id: ObjectId,
    depth: usize,
) -> Result<(), Error> {
    if depth >= MAX_TREE_DEPTH {
        return Err(Error::BadRequest(
            "Invalid PDF: the embedded-file name tree is too deep".into(),
        ));
    }
    let kids = doc
        .get_dictionary(node_id)
        .ok()
        .and_then(|node| node.get(b"Kids").ok())
        .and_then(|kids| kids.as_array().ok())
        .and_then(|kids| kids.last())
        .and_then(|kid| kid.as_reference().ok());
    if let Some(kid) = kids {
        return add_to_name_tree_node(doc, kid, name, filespec_id, depth + 1);
    }
    let node = doc
        .get_dictionary_mut(node_id)
        .map_err(|e| Error::Internal(format!("cannot update the name tree: {e}")))?;
    let mut names = match node.get(b"Names") {
        Ok(Object::Array(array)) => array.clone(),
        _ => Vec::new(),
    };
    names.push(text_string(name));
    names.push(Object::Reference(filespec_id));
    node.set("Names", Object::Array(names));
    Ok(())
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct BookmarkInput {
    title: String,
    #[serde(rename = "pageNumber")]
    page_number: u32,
    #[serde(default)]
    children: Vec<BookmarkInput>,
}

fn set_bookmarks(req: &OwnedRequest) -> Result<Vec<Output>, Error> {
    reject_unsupported(req, &["bookmarks"])?;
    let raw = req.fields.get("bookmarks").ok_or_else(|| {
        Error::BadRequest("Invalid form data: form field 'bookmarks' is required".into())
    })?;
    let bookmarks: Vec<BookmarkInput> = serde_json::from_str(raw).map_err(|e| {
        Error::BadRequest(format!(
            "Invalid form data: form field 'bookmarks' is invalid (not a bookmark list: {e})"
        ))
    })?;
    let mut outputs = Vec::new();
    for upload in &req.uploads {
        let mut doc = load_document(upload, false, false)?;
        let count = doc.get_pages().len() as u32;
        validate_bookmarks(&bookmarks, count)?;
        doc.delete_outlines()
            .map_err(|e| Error::BadRequest(format!("cannot replace bookmarks: {e}")))?;
        doc.bookmarks.clear();
        doc.bookmark_table.clear();
        doc.max_bookmark_id = 0;
        add_bookmarks(&mut doc, &bookmarks, None)?;
        if let Some(outline_id) = doc.build_outline() {
            doc.catalog_mut()
                .map_err(|e| Error::Internal(format!("cannot update the PDF catalog: {e}")))?
                .set("Outlines", outline_id);
        }
        let path = req
            .temp
            .join(format!("pdf-bookmarks-{}.pdf", outputs.len()));
        save_document(&mut doc, &path)?;
        outputs.push(Output::new(output_name(&upload.filename), path));
    }
    if outputs.is_empty() {
        return Err(Error::BadRequest(
            "Invalid form data: form field 'files' is required".into(),
        ));
    }
    Ok(outputs)
}

fn validate_bookmarks(bookmarks: &[BookmarkInput], page_count: u32) -> Result<(), Error> {
    for bookmark in bookmarks {
        if bookmark.title.trim().is_empty() {
            return Err(Error::BadRequest(
                "Invalid form data: form field 'bookmarks' has an item without a title".into(),
            ));
        }
        if bookmark.page_number == 0 || bookmark.page_number > page_count {
            return Err(Error::BadRequest(format!(
                "Invalid form data: form field 'bookmarks' names page {} past the end of the \
                 {page_count}-page document",
                bookmark.page_number
            )));
        }
        validate_bookmarks(&bookmark.children, page_count)?;
    }
    Ok(())
}

fn add_bookmarks(
    doc: &mut Document,
    bookmarks: &[BookmarkInput],
    parent: Option<u32>,
) -> Result<(), Error> {
    let pages = doc.get_pages();
    for bookmark in bookmarks {
        let page_id = pages.get(&bookmark.page_number).copied().ok_or_else(|| {
            Error::BadRequest(format!(
                "Invalid form data: form field 'bookmarks' names page {} past the end",
                bookmark.page_number
            ))
        })?;
        let id = doc.add_bookmark(
            Bookmark::new(bookmark.title.clone(), [0.0, 0.0, 0.0], 0, page_id),
            parent,
        );
        add_bookmarks(doc, &bookmark.children, Some(id))?;
    }
    Ok(())
}

fn extract_text(req: &OwnedRequest) -> Result<Vec<Output>, Error> {
    reject_unsupported(
        req,
        &["pages", "format", "invisible", "artifacts", "annotations"],
    )?;
    if let Some(format) = req.fields.get("format") {
        if !format.trim().is_empty() && !format.trim().eq_ignore_ascii_case("text") {
            return Err(Error::Unimplemented(format!(
                "Invalid form data: form field 'format' value '{format}' is part of the \
                 Gotenberg contract but is not implemented yet: no conversion was attempted"
            )));
        }
    }
    for flag in ["invisible", "artifacts", "annotations"] {
        if bool_field(req, flag)? == Some(true) {
            return Err(Error::Unimplemented(format!(
                "Invalid form data: form field '{flag}' is part of the Gotenberg contract but \
                 its PDF text option is not implemented yet: no conversion was attempted"
            )));
        }
    }
    let spec = req.fields.get("pages").cloned();
    let mut outputs = Vec::new();
    for upload in &req.uploads {
        let doc = load_document(upload, false, false)?;
        let count = doc.get_pages().len() as u32;
        let selected = match &spec {
            Some(raw) if !raw.trim().is_empty() => pages::parse(raw, count).map_err(|err| {
                Error::BadRequest(format!(
                    "Invalid form data: form field 'pages' is invalid ({err})"
                ))
            })?,
            _ => all_pages(count),
        };
        let chunks = doc.extract_text_chunks(&selected);
        let mut text = String::new();
        for (index, chunk) in chunks.into_iter().enumerate() {
            if index > 0 {
                text.push('\u{000C}');
            }
            let chunk = chunk.map_err(|e| {
                Error::BadRequest(format!(
                    "Invalid form data: '{}' text cannot be extracted ({e})",
                    upload.filename
                ))
            })?;
            text.push_str(&chunk);
        }
        let path = req.temp.join(format!("pdf-text-{}.txt", outputs.len()));
        std::fs::write(&path, text)
            .map_err(|e| Error::Internal(format!("cannot write extracted text: {e}")))?;
        outputs.push(Output::new(format!("{}.txt", stem(&upload.filename)), path));
    }
    if outputs.is_empty() {
        return Err(Error::BadRequest(
            "Invalid form data: form field 'files' is required".into(),
        ));
    }
    Ok(outputs)
}

fn extract_attachments(req: &OwnedRequest) -> Result<Vec<Output>, Error> {
    reject_unsupported(req, &["name"])?;
    let wanted = req
        .fields
        .get("name")
        .map(|name| name.trim())
        .filter(|name| !name.is_empty());
    let mut outputs = Vec::new();
    let mut taken = HashMap::new();
    for upload in &req.uploads {
        let doc = load_document(upload, false, false)?;
        let mut attachments = Vec::new();
        collect_attachments(&doc, &mut attachments)?;
        if attachments.is_empty() {
            return Err(Error::BadRequest(format!(
                "Invalid form data: '{}' has no attachments",
                upload.filename
            )));
        }
        let selected: Vec<(String, ObjectId)> = match wanted {
            Some(name) => {
                let matches: Vec<_> = attachments
                    .iter()
                    .filter(|(attachment_name, _)| attachment_name == name)
                    .cloned()
                    .collect();
                if matches.is_empty() {
                    let names: Vec<&str> = attachments
                        .iter()
                        .map(|(attachment_name, _)| attachment_name.as_str())
                        .collect();
                    return Err(Error::BadRequest(format!(
                        "Invalid form data: '{}' has no attachment named '{name}' (attachments: {})",
                        upload.filename,
                        names.join(", ")
                    )));
                }
                matches
            }
            None => attachments,
        };
        let base = stem(&upload.filename);
        for (attachment_name, stream_id) in selected {
            let bytes = match doc.get_object(stream_id) {
                Ok(Object::Stream(stream)) => stream
                    .decompressed_content_with_limit(MAX_STREAM_BYTES)
                    .map_err(|e| {
                        Error::BadRequest(format!(
                            "Invalid form data: attachment '{attachment_name}' cannot be read ({e})"
                        ))
                    })?,
                _ => {
                    return Err(Error::BadRequest(format!(
                        "Invalid form data: attachment '{attachment_name}' has no content"
                    )));
                }
            };
            let name = unique_output_name(
                &mut taken,
                format!("{base}_{}", portable_name(&attachment_name)),
            );
            let path = req.temp.join(format!("pdf-attachment-{}", outputs.len()));
            std::fs::write(&path, bytes)
                .map_err(|e| Error::Internal(format!("cannot write the attachment: {e}")))?;
            outputs.push(Output::new(name, path));
        }
    }
    if outputs.is_empty() {
        return Err(Error::BadRequest(
            "Invalid form data: form field 'files' is required".into(),
        ));
    }
    Ok(outputs)
}

fn collect_attachments(doc: &Document, out: &mut Vec<(String, ObjectId)>) -> Result<(), Error> {
    let catalog = doc
        .catalog()
        .map_err(|e| Error::BadRequest(format!("Invalid PDF: no catalog ({e})")))?;
    let Ok(names) = catalog.get(b"Names") else {
        return Ok(());
    };
    let (_, names) = doc
        .dereference(names)
        .map_err(|e| Error::BadRequest(format!("Invalid PDF names tree: {e}")))?;
    let Ok(names) = names.as_dict() else {
        return Ok(());
    };
    let Ok(embedded) = names.get(b"EmbeddedFiles") else {
        return Ok(());
    };
    let (_, embedded) = doc
        .dereference(embedded)
        .map_err(|e| Error::BadRequest(format!("Invalid PDF embedded-file tree: {e}")))?;
    let Ok(embedded) = embedded.as_dict() else {
        return Ok(());
    };
    collect_name_tree(doc, embedded, out, 0)
}

fn collect_name_tree(
    doc: &Document,
    node: &Dictionary,
    out: &mut Vec<(String, ObjectId)>,
    depth: usize,
) -> Result<(), Error> {
    if depth >= MAX_TREE_DEPTH {
        return Err(Error::BadRequest(
            "Invalid PDF: the embedded-file name tree is too deep".into(),
        ));
    }
    if let Ok(Object::Array(kids)) = node.get(b"Kids") {
        for kid in kids {
            let (_, kid) = doc
                .dereference(kid)
                .map_err(|e| Error::BadRequest(format!("Invalid PDF name tree kid: {e}")))?;
            let Ok(kid) = kid.as_dict() else {
                continue;
            };
            collect_name_tree(doc, kid, out, depth + 1)?;
        }
        return Ok(());
    }
    let Ok(Object::Array(names)) = node.get(b"Names") else {
        return Ok(());
    };
    for pair in names.chunks(2) {
        let [key, value] = pair else {
            continue;
        };
        let tree_name = decode_text_string(key)
            .or_else(|_| {
                key.as_str()
                    .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
            })
            .unwrap_or_default();
        let (_, filespec) = doc
            .dereference(value)
            .map_err(|e| Error::BadRequest(format!("Invalid PDF embedded file: {e}")))?;
        let Ok(filespec) = filespec.as_dict() else {
            continue;
        };
        let listed_name = filespec
            .get(b"UF")
            .or_else(|_| filespec.get(b"F"))
            .ok()
            .and_then(|name| decode_text_string(name).ok())
            .filter(|name| !name.is_empty())
            .unwrap_or(tree_name);
        let Ok(ef) = filespec.get(b"EF") else {
            continue;
        };
        let (_, ef) = doc
            .dereference(ef)
            .map_err(|e| Error::BadRequest(format!("Invalid PDF file spec: {e}")))?;
        let Ok(ef) = ef.as_dict() else {
            continue;
        };
        let Some(stream_ref) = ef
            .get(b"UF")
            .or_else(|_| ef.get(b"F"))
            .ok()
            .and_then(|value| value.as_reference().ok())
        else {
            continue;
        };
        out.push((listed_name, stream_ref));
    }
    Ok(())
}

/// Builds a clean PDF from selected pages of one or more documents.
fn assemble(parts: Vec<(Document, Vec<u32>)>) -> Result<Document, Error> {
    let mut result = Document::with_version("1.7");
    let mut max_id = 0u32;
    let mut page_ids: Vec<ObjectId> = Vec::new();

    for (mut doc, selected) in parts {
        if selected.is_empty() {
            continue;
        }
        materialize_page_attributes(&mut doc)?;
        let start = max_id + 1;
        doc.renumber_objects_with(start);
        max_id = doc.max_id;
        let pages_after = doc.get_pages();
        for page in selected {
            let id = pages_after.get(&page).copied().ok_or_else(|| {
                Error::BadRequest(format!(
                    "Invalid form data: page {page} is past the end of the document"
                ))
            })?;
            page_ids.push(id);
        }
        for (id, object) in doc.objects {
            result.objects.insert(id, object);
        }
    }

    if page_ids.is_empty() {
        return Err(Error::BadRequest(
            "Invalid form data: the page selection leaves no page".into(),
        ));
    }

    let mut seen = HashMap::<ObjectId, usize>::new();
    let mut final_pages = Vec::with_capacity(page_ids.len());
    for id in page_ids {
        let count = seen.entry(id).or_insert(0);
        *count += 1;
        if *count == 1 {
            final_pages.push(id);
        } else {
            let object = result
                .objects
                .get(&id)
                .cloned()
                .ok_or_else(|| Error::Internal("selected page disappeared".into()))?;
            let new_id = result
                .try_add_object(object)
                .map_err(|e| Error::Internal(format!("cannot duplicate a page: {e}")))?;
            max_id = max_id.max(new_id.0);
            final_pages.push(new_id);
        }
    }
    result.max_id = result.max_id.max(max_id);

    let pages_id = result
        .try_add_object(Object::Dictionary(Dictionary::new()))
        .map_err(|e| Error::Internal(format!("cannot create the page tree: {e}")))?;
    let kids: Vec<Object> = final_pages
        .iter()
        .map(|id| Object::Reference(*id))
        .collect();
    let count = final_pages.len() as i64;
    let mut pages_dict = Dictionary::new();
    pages_dict.set("Type", Object::Name(b"Pages".to_vec()));
    pages_dict.set("Kids", Object::Array(kids));
    pages_dict.set("Count", Object::Integer(count));
    result
        .objects
        .insert(pages_id, Object::Dictionary(pages_dict));

    for id in &final_pages {
        if let Ok(page) = result.get_dictionary_mut(*id) {
            page.set("Parent", Object::Reference(pages_id));
        }
    }

    let catalog_id = result
        .try_add_object(Object::Dictionary(dictionary! {
            "Type" => Object::Name(b"Catalog".to_vec()),
            "Pages" => Object::Reference(pages_id),
        }))
        .map_err(|e| Error::Internal(format!("cannot create the catalog: {e}")))?;
    result.trailer.set("Root", Object::Reference(catalog_id));
    result.prune_objects();
    Ok(result)
}

fn materialize_page_attributes(doc: &mut Document) -> Result<(), Error> {
    let pages = doc.get_pages();
    let keys: [&[u8]; 4] = [b"MediaBox", b"CropBox", b"Resources", b"Rotate"];
    let mut updates = Vec::new();
    for (_, page_id) in pages {
        let mut inherited = Vec::new();
        for key in keys {
            let page = doc
                .get_dictionary(page_id)
                .map_err(|e| Error::BadRequest(format!("Invalid PDF page: {e}")))?;
            if page.has(key) {
                continue;
            }
            let mut current = page.get(b"Parent").and_then(Object::as_reference).ok();
            let mut depth = 0;
            while let Some(parent_id) = current {
                if depth >= MAX_TREE_DEPTH {
                    break;
                }
                depth += 1;
                let parent = doc
                    .get_dictionary(parent_id)
                    .map_err(|e| Error::BadRequest(format!("Invalid PDF page tree: {e}")))?;
                if let Ok(value) = parent.get(key) {
                    inherited.push((key, value.clone()));
                    break;
                }
                current = parent.get(b"Parent").and_then(Object::as_reference).ok();
            }
        }
        if !inherited.is_empty() {
            updates.push((page_id, inherited));
        }
    }
    for (page_id, inherited) in updates {
        let page = doc
            .get_dictionary_mut(page_id)
            .map_err(|e| Error::BadRequest(format!("Invalid PDF page: {e}")))?;
        for (key, value) in inherited {
            page.set(key, value);
        }
    }
    Ok(())
}
