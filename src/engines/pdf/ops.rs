//! Remaining PDF operations: insert, metadata, flow stages, encryption, stamps and the
//! `/forms/pdf/pipe` stage executor.

use std::{collections::BTreeMap, sync::Arc};

use lopdf::{
    Dictionary, Document, EncryptionState, EncryptionVersion, Object, ObjectId, Permissions,
    SaveOptions, decode_text_string,
    encryption::crypt_filters::{Aes128CryptFilter, Aes256CryptFilter, CryptFilter},
    text_string,
};
use serde_json::{Map, Value};

use super::{
    OwnedRequest, OwnedUpload, all_pages, assemble, load_document, output_name, pages,
    save_document,
};
use crate::{api::output::Output, error::Error};

pub(super) fn handles(route: &str) -> bool {
    matches!(
        route,
        "/forms/pdf/insert"
            | "/forms/pdf/metadata"
            | "/forms/pdf/set-metadata"
            | "/forms/pdf/optimize"
            | "/forms/pdf/encrypt"
            | "/forms/pdf/decrypt"
            | "/forms/pdf/detach"
            | "/forms/pdf/stamp-text"
            | "/forms/pdf/stamp-image"
            | "/forms/pdf/stamp-pdf"
            | "/forms/pdf/pipe"
    )
}

pub(super) fn run(req: OwnedRequest) -> Result<Vec<Output>, Error> {
    match req.route {
        "/forms/pdf/insert" => insert_route(&req),
        "/forms/pdf/metadata" => metadata_route(&req),
        "/forms/pdf/set-metadata" => set_metadata_route(&req),
        "/forms/pdf/optimize" => optimize_route(&req),
        "/forms/pdf/encrypt" => encrypt_route(&req),
        "/forms/pdf/decrypt" => decrypt_route(&req),
        "/forms/pdf/detach" => detach_route(&req),
        "/forms/pdf/stamp-text" => super::stamps::stamp_text_route(&req),
        "/forms/pdf/stamp-image" => super::stamps::stamp_image_route(&req),
        "/forms/pdf/stamp-pdf" => super::stamps::stamp_pdf_route(&req),
        "/forms/pdf/pipe" => super::pipe::pipe_route(&req),
        other => Err(Error::Unimplemented(format!(
            "{other} is part of the Gotenberg 9 contract, but its engine is not implemented in \
             gotenberg-rs {}: no conversion was attempted",
            env!("CARGO_PKG_VERSION")
        ))),
    }
}

pub(super) fn field_str<'a>(req: &'a OwnedRequest, name: &str) -> Option<&'a str> {
    req.fields
        .get(name)
        .map(String::as_str)
        .filter(|value| !value.is_empty())
}

fn bad_number(name: &str, raw: &str, what: &str) -> Error {
    Error::BadRequest(format!(
        "Invalid form data: form field '{name}' is invalid (got '{raw}', want {what})"
    ))
}

pub(super) fn field_f64(req: &OwnedRequest, name: &str) -> Result<Option<f64>, Error> {
    let Some(raw) = field_str(req, name) else {
        return Ok(None);
    };
    let value: f64 = raw
        .trim()
        .parse()
        .map_err(|_| bad_number(name, raw, "a number"))?;
    if !value.is_finite() {
        return Err(bad_number(name, raw, "a number"));
    }
    Ok(Some(value))
}

pub(super) fn field_i64(req: &OwnedRequest, name: &str) -> Result<Option<i64>, Error> {
    let Some(raw) = field_str(req, name) else {
        return Ok(None);
    };
    let value: i64 = raw
        .trim()
        .parse()
        .map_err(|_| bad_number(name, raw, "an integer"))?;
    Ok(Some(value))
}

pub(super) fn field_bool(req: &OwnedRequest, name: &str) -> Result<Option<bool>, Error> {
    let Some(raw) = field_str(req, name) else {
        return Ok(None);
    };
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "t" | "true" => Ok(Some(true)),
        "0" | "f" | "false" => Ok(Some(false)),
        _ => Err(bad_number(name, raw, "true or false")),
    }
}

pub(super) fn ensure_pdf_uploads(req: &OwnedRequest) -> Result<(), Error> {
    if req.uploads.is_empty() {
        return Err(Error::BadRequest(
            "Invalid form data: form field 'files' is required".into(),
        ));
    }
    Ok(())
}

pub(super) fn reject_options(req: &OwnedRequest, allowed: &[&str]) -> Result<(), Error> {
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

pub(super) fn write_json_output(
    temp: &std::path::Path,
    name: &str,
    value: &Value,
) -> Result<Output, Error> {
    let path = temp.join(name);
    let bytes = serde_json::to_vec(value)
        .map_err(|e| Error::Internal(format!("cannot encode the JSON answer: {e}")))?;
    std::fs::write(&path, bytes)
        .map_err(|e| Error::Internal(format!("cannot write the JSON answer: {e}")))?;
    Ok(Output::json(name, path))
}

// ---------------------------------------------------------------------------------------------
// Insert, detach, metadata

fn insert_route(req: &OwnedRequest) -> Result<Vec<Output>, Error> {
    reject_options(req, &["source", "at", "sourcePages", "dropSignatures"])?;
    let drop_signatures = field_bool(req, "dropSignatures")?.unwrap_or(false);
    let source_name = field_str(req, "source").ok_or_else(|| {
        Error::BadRequest("Invalid form data: form field 'source' is required".into())
    })?;
    let at = field_i64(req, "at")?.unwrap_or(0);
    if at < 0 {
        return Err(Error::BadRequest(format!(
            "Invalid form data: form field 'at' is invalid (got '{at}', want 0 or a page number)"
        )));
    }
    let source_upload = req
        .uploads
        .iter()
        .find(|upload| upload.filename == source_name)
        .ok_or_else(|| {
            Error::BadRequest(format!(
                "Invalid form data: form field 'source' names '{source_name}', which was not uploaded"
            ))
        })?;
    let source = load_document(source_upload, drop_signatures, true)?;
    let source_count = source.get_pages().len() as u32;
    let source_pages = match field_str(req, "sourcePages") {
        Some(spec) => pages::parse(spec, source_count).map_err(|err| {
            Error::BadRequest(format!(
                "Invalid form data: form field 'sourcePages' is invalid ({err})"
            ))
        })?,
        None => all_pages(source_count),
    };
    let mut outputs = Vec::new();
    for upload in &req.uploads {
        if upload.filename == source_name {
            continue;
        }
        let target = load_document(upload, drop_signatures, true)?;
        let count = target.get_pages().len() as u32;
        if at > count as i64 {
            return Err(Error::BadRequest(format!(
                "Invalid form data: form field 'at' is invalid (got '{at}', after the last page {count})"
            )));
        }
        let mut parts = Vec::new();
        if at > 0 {
            parts.push((target.clone(), (1..=at as u32).collect()));
        }
        parts.push((source.clone(), source_pages.clone()));
        if (at as u32) < count {
            parts.push((target, ((at as u32 + 1)..=count).collect()));
        }
        let mut out = assemble(parts)?;
        let path = req.temp.join(format!("pdf-insert-{}.pdf", outputs.len()));
        save_document(&mut out, &path)?;
        outputs.push(Output::new(output_name(&upload.filename), path));
    }
    ensure_pdf_uploads(req)?;
    if outputs.is_empty() {
        return Err(Error::BadRequest(
            "Invalid form data: form field 'files' is required".into(),
        ));
    }
    Ok(outputs)
}

fn detach_route(req: &OwnedRequest) -> Result<Vec<Output>, Error> {
    reject_options(req, &["name"])?;
    let name = field_str(req, "name").ok_or_else(|| {
        Error::BadRequest("Invalid form data: form field 'name' is required".into())
    })?;
    ensure_pdf_uploads(req)?;
    let mut outputs = Vec::new();
    for upload in &req.uploads {
        let mut doc = load_document(upload, false, false)?;
        detach_document(&mut doc, name, &upload.filename)?;
        let path = req.temp.join(format!("pdf-detach-{}.pdf", outputs.len()));
        save_document(&mut doc, &path)?;
        outputs.push(Output::new(output_name(&upload.filename), path));
    }
    Ok(outputs)
}

pub(super) fn detach_document(doc: &mut Document, name: &str, filename: &str) -> Result<(), Error> {
    let root_id = doc
        .trailer
        .get(b"Root")
        .and_then(Object::as_reference)
        .map_err(|_| Error::BadRequest(format!("Invalid PDF: '{filename}' has no catalog")))?;
    let names_id = {
        let catalog = doc
            .get_dictionary(root_id)
            .map_err(|e| Error::BadRequest(format!("Invalid PDF: {e}")))?;
        match catalog.get(b"Names") {
            Ok(Object::Reference(id)) => Some(*id),
            _ => None,
        }
    };
    let Some(names_id) = names_id else {
        return Err(Error::BadRequest(format!(
            "Invalid form data: '{filename}' has no attachment named '{name}'"
        )));
    };
    let embedded_id = doc
        .get_dictionary(names_id)
        .ok()
        .and_then(|names| names.get(b"EmbeddedFiles").ok())
        .and_then(|value| value.as_reference().ok())
        .ok_or_else(|| {
            Error::BadRequest(format!(
                "Invalid form data: '{filename}' has no attachment named '{name}'"
            ))
        })?;
    let removed = remove_from_name_tree(doc, embedded_id, name, 0)?;
    let Some(filespec_id) = removed else {
        return Err(Error::BadRequest(format!(
            "Invalid form data: '{filename}' has no attachment named '{name}'"
        )));
    };
    // Drop the file spec from the catalog's AF array, if any.
    if let Ok(catalog) = doc.get_dictionary_mut(root_id)
        && let Ok(Object::Array(array)) = catalog.get_mut(b"AF")
    {
        array.retain(|item| item.as_reference().ok() != Some(filespec_id));
    }
    let _ = doc.prune_objects();
    Ok(())
}

fn remove_from_name_tree(
    doc: &mut Document,
    node_id: ObjectId,
    name: &str,
    depth: usize,
) -> Result<Option<ObjectId>, Error> {
    if depth >= super::MAX_TREE_DEPTH {
        return Err(Error::BadRequest(
            "Invalid PDF: the embedded-file name tree is too deep".into(),
        ));
    }
    let (kids, names) = {
        let node = doc
            .get_dictionary(node_id)
            .map_err(|e| Error::BadRequest(format!("Invalid PDF name tree: {e}")))?;
        let kids = match node.get(b"Kids") {
            Ok(Object::Array(array)) => array
                .iter()
                .filter_map(|item| item.as_reference().ok())
                .collect::<Vec<_>>(),
            _ => Vec::new(),
        };
        let names = match node.get(b"Names") {
            Ok(Object::Array(array)) => array.clone(),
            _ => Vec::new(),
        };
        (kids, names)
    };
    if !kids.is_empty() {
        for kid in kids {
            if let Some(id) = remove_from_name_tree(doc, kid, name, depth + 1)? {
                return Ok(Some(id));
            }
        }
        return Ok(None);
    }
    let mut removed = None;
    let mut kept = Vec::new();
    for pair in names.chunks(2) {
        let [key, value] = pair else {
            continue;
        };
        let listed = decode_text_string(key).ok();
        if removed.is_none() && listed.as_deref() == Some(name) {
            if let Ok(id) = value.as_reference() {
                removed = Some(id);
            }
            continue;
        }
        kept.push(key.clone());
        kept.push(value.clone());
    }
    if removed.is_some() {
        if let Ok(node) = doc.get_dictionary_mut(node_id) {
            if kept.is_empty() {
                node.remove(b"Names");
            } else {
                node.set("Names", Object::Array(kept));
            }
        }
    }
    Ok(removed)
}

fn metadata_route(req: &OwnedRequest) -> Result<Vec<Output>, Error> {
    reject_options(req, &["password"])?;
    ensure_pdf_uploads(req)?;
    let mut answers = Map::new();
    for upload in &req.uploads {
        let doc = load_with_optional_password(upload, field_str(req, "password"))?;
        answers.insert(upload.filename.clone(), Value::Object(read_metadata(&doc)));
    }
    Ok(vec![write_json_output(
        &req.temp,
        "metadata.json",
        &Value::Object(answers),
    )?])
}

fn load_with_optional_password(
    upload: &OwnedUpload,
    password: Option<&str>,
) -> Result<Document, Error> {
    match password {
        Some(password) => Document::load_with_password(&upload.path, password).map_err(|e| {
            Error::BadRequest(format!(
                "Invalid form data: '{}' cannot be opened with this password ({e})",
                upload.filename
            ))
        }),
        None => Document::load(&upload.path).map_err(|e| {
            Error::BadRequest(format!(
                "Invalid form data: '{}' is not a readable PDF ({e})",
                upload.filename
            ))
        }),
    }
}

fn info_dictionary(doc: &Document) -> Option<&Dictionary> {
    let info = doc.trailer.get(b"Info").ok()?;
    let (_, info) = doc.dereference(info).ok()?;
    info.as_dict().ok()
}

fn read_metadata(doc: &Document) -> Map<String, Value> {
    let mut out = Map::new();
    let Some(info) = info_dictionary(doc) else {
        return out;
    };
    let fields = [
        ("Title", "title"),
        ("Author", "author"),
        ("Subject", "subject"),
        ("Keywords", "keywords"),
        ("Creator", "creator"),
        ("Producer", "producer"),
        ("CreationDate", "creationDate"),
        ("ModDate", "modDate"),
    ];
    for (pdf_key, json_key) in fields {
        if let Ok(value) = info.get(pdf_key.as_bytes()) {
            let text = match value {
                Object::String(bytes, _) => decode_text_string(value)
                    .unwrap_or_else(|_| String::from_utf8_lossy(bytes).into_owned()),
                Object::Name(bytes) => String::from_utf8_lossy(bytes).into_owned(),
                _ => continue,
            };
            out.insert(json_key.to_string(), Value::String(text));
        }
    }
    out
}

fn set_metadata_route(req: &OwnedRequest) -> Result<Vec<Output>, Error> {
    reject_options(
        req,
        &[
            "title",
            "author",
            "subject",
            "keywords",
            "creator",
            "producer",
            "creationDate",
            "modDate",
        ],
    )?;
    ensure_pdf_uploads(req)?;
    let fields = MetadataFields {
        title: field_str(req, "title").map(str::to_string),
        author: field_str(req, "author").map(str::to_string),
        subject: field_str(req, "subject").map(str::to_string),
        keywords: field_str(req, "keywords").map(str::to_string),
        creator: field_str(req, "creator").map(str::to_string),
        producer: field_str(req, "producer").map(str::to_string),
        creation_date: field_str(req, "creationDate").map(str::to_string),
        mod_date: field_str(req, "modDate").map(str::to_string),
    };
    validate_metadata_dates(&fields)?;
    let mut outputs = Vec::new();
    for upload in &req.uploads {
        let mut doc = load_document(upload, false, false)?;
        set_metadata(&mut doc, &fields)?;
        let path = req.temp.join(format!("pdf-metadata-{}.pdf", outputs.len()));
        save_document(&mut doc, &path)?;
        outputs.push(Output::new(output_name(&upload.filename), path));
    }
    Ok(outputs)
}

#[derive(Debug, Default, Clone)]
pub(super) struct MetadataFields {
    pub(super) title: Option<String>,
    pub(super) author: Option<String>,
    pub(super) subject: Option<String>,
    pub(super) keywords: Option<String>,
    pub(super) creator: Option<String>,
    pub(super) producer: Option<String>,
    pub(super) creation_date: Option<String>,
    pub(super) mod_date: Option<String>,
}

fn validate_pdf_date(field: &str, value: &str) -> Result<(), Error> {
    let Some(rest) = value.strip_prefix("D:") else {
        return Err(Error::BadRequest(format!(
            "Invalid form data: form field '{field}' is invalid (got '{value}', want a PDF date such as \"D:20260101120000Z\")"
        )));
    };
    if rest.len() < 4 || !rest.as_bytes()[..4].iter().all(u8::is_ascii_digit) {
        return Err(Error::BadRequest(format!(
            "Invalid form data: form field '{field}' is invalid (got '{value}', want a PDF date such as \"D:20260101120000Z\")"
        )));
    }
    let bytes = rest.as_bytes();
    let mut index = 4;
    let mut pairs = 0;
    while index + 2 <= bytes.len()
        && bytes[index].is_ascii_digit()
        && bytes[index + 1].is_ascii_digit()
        && pairs < 5
    {
        index += 2;
        pairs += 1;
    }
    let tail = &rest[index..];
    let valid_tail = tail.is_empty()
        || tail == "Z"
        || tail
            .strip_prefix('+')
            .or_else(|| tail.strip_prefix('-'))
            .is_some_and(|offset| {
                !offset.is_empty()
                    && offset.len() <= 5
                    && offset.bytes().all(|b| b.is_ascii_digit() || b == b'\'')
            });
    if !valid_tail {
        return Err(Error::BadRequest(format!(
            "Invalid form data: form field '{field}' is invalid (got '{value}', want a PDF date such as \"D:20260101120000Z\")"
        )));
    }
    Ok(())
}

pub(super) fn validate_metadata_dates(fields: &MetadataFields) -> Result<(), Error> {
    if let Some(value) = &fields.creation_date {
        validate_pdf_date("creationDate", value)?;
    }
    if let Some(value) = &fields.mod_date {
        validate_pdf_date("modDate", value)?;
    }
    Ok(())
}

pub(super) fn set_metadata(doc: &mut Document, fields: &MetadataFields) -> Result<(), Error> {
    let info_id = match doc.trailer.get(b"Info") {
        Ok(Object::Reference(id)) => *id,
        _ => {
            let id = doc
                .try_add_object(Object::Dictionary(Dictionary::new()))
                .map_err(|e| Error::Internal(format!("cannot create the info dictionary: {e}")))?;
            doc.trailer.set("Info", Object::Reference(id));
            id
        }
    };
    let info = doc
        .get_dictionary_mut(info_id)
        .map_err(|e| Error::Internal(format!("cannot update the info dictionary: {e}")))?;
    for (key, value) in [
        ("Title", &fields.title),
        ("Author", &fields.author),
        ("Subject", &fields.subject),
        ("Keywords", &fields.keywords),
        ("Creator", &fields.creator),
        ("Producer", &fields.producer),
        ("CreationDate", &fields.creation_date),
        ("ModDate", &fields.mod_date),
    ] {
        if let Some(value) = value {
            info.set(key, text_string(value));
        }
    }
    Ok(())
}

pub(super) fn clear_metadata(doc: &mut Document) {
    let info_id = doc
        .trailer
        .get(b"Info")
        .ok()
        .and_then(|value| value.as_reference().ok());
    if let Some(id) = info_id
        && let Ok(info) = doc.get_dictionary_mut(id)
    {
        info.remove(b"Title");
        info.remove(b"Author");
        info.remove(b"Subject");
        info.remove(b"Keywords");
        info.remove(b"Creator");
        info.remove(b"Producer");
        info.remove(b"CreationDate");
        info.remove(b"ModDate");
    }
    if let Ok(catalog) = doc.catalog_mut() {
        catalog.remove(b"Metadata");
    }
}

// ---------------------------------------------------------------------------------------------
// Flow stages: optimize, compress, uncompress, encrypt, decrypt

fn optimize_route(req: &OwnedRequest) -> Result<Vec<Output>, Error> {
    reject_options(
        req,
        &[
            "objectStreams",
            "dedup",
            "recompressImages",
            "compressStreams",
            "subsetFonts",
            "dropSignatures",
        ],
    )?;
    let drop_signatures = field_bool(req, "dropSignatures")?.unwrap_or(false);
    let options = OptimizeOptions {
        object_streams: field_bool(req, "objectStreams")?.unwrap_or(true),
        dedup: field_bool(req, "dedup")?.unwrap_or(true),
        recompress_images: field_bool(req, "recompressImages")?.unwrap_or(true),
        compress_streams: field_bool(req, "compressStreams")?.unwrap_or(true),
        subset_fonts: field_bool(req, "subsetFonts")?.unwrap_or(true),
    };
    ensure_pdf_uploads(req)?;
    verify_unimplemented_optimize(
        req.fields.contains_key("dedup").then_some(true),
        req.fields.contains_key("recompressImages").then_some(true),
        req.fields.contains_key("subsetFonts").then_some(true),
    )?;
    let mut outputs = Vec::new();
    for upload in &req.uploads {
        let mut doc = load_document(upload, drop_signatures, true)?;
        optimize_document(&mut doc, &options);
        let path = req.temp.join(format!("pdf-optimize-{}.pdf", outputs.len()));
        save_document_with_options(&mut doc, &path, &options)?;
        outputs.push(Output::new(output_name(&upload.filename), path));
    }
    Ok(outputs)
}

#[derive(Debug, Clone, Copy)]
pub(super) struct OptimizeOptions {
    pub(super) object_streams: bool,
    pub(super) dedup: bool,
    pub(super) recompress_images: bool,
    pub(super) compress_streams: bool,
    pub(super) subset_fonts: bool,
}

impl Default for OptimizeOptions {
    fn default() -> Self {
        Self {
            object_streams: true,
            dedup: true,
            recompress_images: true,
            compress_streams: true,
            subset_fonts: true,
        }
    }
}

pub(super) fn verify_unimplemented_optimize(
    dedup: Option<bool>,
    recompress_images: Option<bool>,
    subset_fonts: Option<bool>,
) -> Result<(), Error> {
    for (field, present) in [
        ("dedup", dedup.is_some()),
        ("recompressImages", recompress_images.is_some()),
        ("subsetFonts", subset_fonts.is_some()),
    ] {
        if present {
            return Err(Error::Unimplemented(format!(
                "Invalid form data: form field '{field}' is part of the Gotenberg contract but \
                 its PDF optimize option is not implemented yet: no conversion was attempted"
            )));
        }
    }
    Ok(())
}

pub(super) fn optimize_document(doc: &mut Document, options: &OptimizeOptions) {
    let _ = options.dedup;
    let _ = options.recompress_images;
    let _ = options.subset_fonts;
    doc.prune_objects();
    if options.compress_streams {
        doc.compress();
    }
}

pub(super) fn save_document_with_options(
    doc: &mut Document,
    path: &std::path::Path,
    options: &OptimizeOptions,
) -> Result<(), Error> {
    let save_options = SaveOptions::builder()
        .use_object_streams(options.object_streams)
        .use_xref_streams(options.object_streams)
        .build();
    let mut file = std::fs::File::create(path)
        .map_err(|e| Error::Internal(format!("cannot create the PDF output: {e}")))?;
    doc.save_with_options(&mut file, save_options)
        .map_err(|e| Error::Internal(format!("cannot write the PDF output: {e}")))
}

fn encrypt_route(req: &OwnedRequest) -> Result<Vec<Output>, Error> {
    reject_options(
        req,
        &[
            "userPassword",
            "ownerPassword",
            "algorithm",
            "permissions",
            "dropSignatures",
        ],
    )?;
    ensure_pdf_uploads(req)?;
    let drop_signatures = field_bool(req, "dropSignatures")?.unwrap_or(false);
    let config = EncryptConfig {
        user_password: field_str(req, "userPassword").unwrap_or("").to_string(),
        owner_password: field_str(req, "ownerPassword").unwrap_or("").to_string(),
        algorithm: field_str(req, "algorithm").unwrap_or("aes256").to_string(),
        permissions: parse_permissions(field_str(req, "permissions"))?,
    };
    validate_encrypt(&config)?;
    let mut outputs = Vec::new();
    for upload in &req.uploads {
        let mut doc = load_document(upload, drop_signatures, true)?;
        encrypt_document(&mut doc, &config)?;
        let path = req.temp.join(format!("pdf-encrypt-{}.pdf", outputs.len()));
        save_document(&mut doc, &path)?;
        outputs.push(Output::new(output_name(&upload.filename), path));
    }
    Ok(outputs)
}

fn decrypt_route(req: &OwnedRequest) -> Result<Vec<Output>, Error> {
    reject_options(req, &["password", "dropSignatures"])?;
    ensure_pdf_uploads(req)?;
    let drop_signatures = field_bool(req, "dropSignatures")?.unwrap_or(false);
    let password = field_str(req, "password").unwrap_or("");
    let mut outputs = Vec::new();
    for upload in &req.uploads {
        let mut doc = decrypt_document(upload, password, drop_signatures)?;
        let path = req.temp.join(format!("pdf-decrypt-{}.pdf", outputs.len()));
        save_document(&mut doc, &path)?;
        outputs.push(Output::new(output_name(&upload.filename), path));
    }
    Ok(outputs)
}

pub(super) fn decrypt_document(
    upload: &OwnedUpload,
    password: &str,
    drop_signatures: bool,
) -> Result<Document, Error> {
    let mut doc = Document::load_with_password(&upload.path, password).map_err(|e| {
        Error::BadRequest(format!(
            "Invalid form data: '{}' cannot be decrypted with this password ({e})",
            upload.filename
        ))
    })?;
    if doc.is_encrypted() {
        doc.decrypt(password).map_err(|e| {
            Error::BadRequest(format!(
                "Invalid form data: '{}' cannot be decrypted ({e})",
                upload.filename
            ))
        })?;
    }
    if super::is_signed(&doc) && !drop_signatures {
        return Err(Error::BadRequest(format!(
            "Invalid form data: '{}' is signed and this stage rewrites it; set \
             dropSignatures=true to drop the signature",
            upload.filename
        )));
    }
    Ok(doc)
}

#[derive(Debug, Clone)]
pub(super) struct EncryptConfig {
    pub(super) user_password: String,
    pub(super) owner_password: String,
    pub(super) algorithm: String,
    pub(super) permissions: Permissions,
}

pub(super) fn parse_permissions(raw: Option<&str>) -> Result<Permissions, Error> {
    let mut permissions = Permissions::all();
    let Some(raw) = raw.filter(|value| !value.trim().is_empty()) else {
        return Ok(permissions);
    };
    let value: Value = serde_json::from_str(raw).map_err(|e| {
        Error::BadRequest(format!(
            "Invalid form data: form field 'permissions' is invalid (not JSON: {e})"
        ))
    })?;
    let object = value.as_object().ok_or_else(|| {
        Error::BadRequest(
            "Invalid form data: form field 'permissions' is invalid (want a JSON object)".into(),
        )
    })?;
    let keys = [
        ("print", Permissions::PRINTABLE),
        ("printHighQuality", Permissions::PRINTABLE_IN_HIGH_QUALITY),
        ("modifyContent", Permissions::MODIFIABLE),
        ("extractText", Permissions::COPYABLE),
        ("modifyAnnotations", Permissions::ANNOTABLE),
        ("fillForms", Permissions::FILLABLE),
        ("assemble", Permissions::ASSEMBLABLE),
    ];
    for (key, value) in object {
        if !keys.iter().any(|(name, _)| name == key) {
            let names = keys.map(|(name, _)| name).join(", ");
            return Err(Error::BadRequest(format!(
                "Invalid form data: form field 'permissions' has an unknown key '{key}'; the keys are {names}"
            )));
        }
        let allowed = value.as_bool().ok_or_else(|| {
            Error::BadRequest(format!(
                "Invalid form data: form field 'permissions' value for '{key}' must be true or false"
            ))
        })?;
        if !allowed {
            let flag = keys
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, flag)| *flag)
                .unwrap_or(Permissions::empty());
            permissions.remove(flag);
        }
    }
    Ok(permissions)
}

pub(super) fn validate_encrypt(config: &EncryptConfig) -> Result<(), Error> {
    if config.user_password.is_empty() && config.owner_password.is_empty() {
        return Err(Error::BadRequest(
            "Invalid form data: set 'userPassword', 'ownerPassword', or both".into(),
        ));
    }
    if !matches!(
        config.algorithm.as_str(),
        "" | "aes256" | "aes128" | "rc4-128" | "rc4-40"
    ) {
        return Err(Error::BadRequest(format!(
            "Invalid form data: form field 'algorithm' is invalid (got '{}', want aes256, aes128, rc4-128 or rc4-40)",
            config.algorithm
        )));
    }
    Ok(())
}

fn ensure_trailer_id(doc: &mut Document) -> Result<(), Error> {
    if doc.trailer.get(b"ID").is_ok() {
        return Ok(());
    }
    let mut id = [0u8; 16];
    getrandom::fill(&mut id)
        .map_err(|e| Error::Internal(format!("cannot generate a document identifier: {e}")))?;
    let value = Object::String(id.to_vec(), lopdf::StringFormat::Hexadecimal);
    doc.trailer
        .set("ID", Object::Array(vec![value.clone(), value]));
    Ok(())
}

pub(super) fn encrypt_document(doc: &mut Document, config: &EncryptConfig) -> Result<(), Error> {
    ensure_trailer_id(doc)?;
    let owner_password = if config.owner_password.is_empty() {
        config.user_password.as_str()
    } else {
        config.owner_password.as_str()
    };
    let user_password = config.user_password.as_str();
    let state = match config.algorithm.as_str() {
        "" | "aes256" => {
            let mut key = [0u8; 32];
            getrandom::fill(&mut key)
                .map_err(|e| Error::Internal(format!("cannot generate an encryption key: {e}")))?;
            let crypt_filters: BTreeMap<Vec<u8>, Arc<dyn CryptFilter>> = BTreeMap::from([(
                b"StdCF".to_vec(),
                Arc::new(Aes256CryptFilter) as Arc<dyn CryptFilter>,
            )]);
            EncryptionState::try_from(EncryptionVersion::V5 {
                encrypt_metadata: true,
                crypt_filters,
                file_encryption_key: &key,
                stream_filter: b"StdCF".to_vec(),
                string_filter: b"StdCF".to_vec(),
                owner_password,
                user_password,
                permissions: config.permissions,
            })
            .map_err(|e| Error::Internal(format!("cannot build the encryption state: {e}")))?
        }
        "aes128" => {
            let crypt_filters: BTreeMap<Vec<u8>, Arc<dyn CryptFilter>> = BTreeMap::from([(
                b"StdCF".to_vec(),
                Arc::new(Aes128CryptFilter) as Arc<dyn CryptFilter>,
            )]);
            EncryptionState::try_from(EncryptionVersion::V4 {
                document: doc,
                encrypt_metadata: true,
                crypt_filters,
                stream_filter: b"StdCF".to_vec(),
                string_filter: b"StdCF".to_vec(),
                owner_password,
                user_password,
                permissions: config.permissions,
            })
            .map_err(|e| Error::Internal(format!("cannot build the encryption state: {e}")))?
        }
        "rc4-128" => EncryptionState::try_from(EncryptionVersion::V2 {
            document: doc,
            owner_password,
            user_password,
            key_length: 128,
            permissions: config.permissions,
        })
        .map_err(|e| Error::Internal(format!("cannot build the encryption state: {e}")))?,
        "rc4-40" => EncryptionState::try_from(EncryptionVersion::V1 {
            document: doc,
            owner_password,
            user_password,
            permissions: config.permissions,
        })
        .map_err(|e| Error::Internal(format!("cannot build the encryption state: {e}")))?,
        other => {
            return Err(Error::BadRequest(format!(
                "Invalid form data: form field 'algorithm' is invalid (got '{other}')"
            )));
        }
    };
    doc.encrypt(&state)
        .map_err(|e| Error::BadRequest(format!("cannot encrypt the PDF: {e}")))
}
