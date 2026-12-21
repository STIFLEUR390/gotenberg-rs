//! `/forms/pdf/pipe`: typed stages, order validation and one execution path.

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
};

use lopdf::{Document, Object};
use serde::Deserialize;
use serde_json::Value;

use super::ops::{
    EncryptConfig, MetadataFields, OptimizeOptions, clear_metadata, detach_document,
    encrypt_document, field_str, optimize_document, parse_permissions, reject_options,
    save_document_with_options, set_metadata, validate_encrypt, validate_metadata_dates,
    verify_unimplemented_optimize,
};
use super::stamps::{
    StampImage, StampPdf, StampText, stamp_image_document, stamp_pdf_document, stamp_text_document,
};
use super::{
    BookmarkInput, OwnedRequest, add_bookmarks, all_pages, assemble, collect_attachments, pages,
    portable_name, save_document, stem, unique_output_name, validate_bookmarks,
};
use crate::{api::output::Output, error::Error};

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct MergeStage {
    #[serde(default, rename = "fileBookmarks")]
    file_bookmarks: Option<Value>,
    #[serde(default, rename = "dropSignatures")]
    drop_signatures: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct SplitStage {
    #[serde(default)]
    every: Option<u32>,
    #[serde(default)]
    ranges: Vec<String>,
    #[serde(default, rename = "dropSignatures")]
    drop_signatures: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct SelectStage {
    pages: String,
    #[serde(default, rename = "dropSignatures")]
    drop_signatures: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct DeleteStage {
    pages: String,
    #[serde(default, rename = "dropSignatures")]
    drop_signatures: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct InsertStage {
    source: String,
    #[serde(default)]
    at: i64,
    #[serde(default, rename = "sourcePages")]
    source_pages: String,
    #[serde(default, rename = "dropSignatures")]
    drop_signatures: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct RotateStage {
    angle: i64,
    #[serde(default)]
    pages: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct StampTextStage {
    text: String,
    #[serde(default)]
    pages: Option<String>,
    #[serde(default)]
    x: Option<f64>,
    #[serde(default)]
    y: Option<f64>,
    #[serde(default)]
    position: Option<String>,
    #[serde(default, rename = "fontSize")]
    font_size: Option<f64>,
    #[serde(default)]
    font: Option<String>,
    #[serde(default)]
    color: Option<String>,
    #[serde(default)]
    opacity: Option<f64>,
    #[serde(default)]
    rotation: Option<f64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct StampImageStage {
    image: String,
    #[serde(default)]
    pages: Option<String>,
    #[serde(default)]
    x: Option<f64>,
    #[serde(default)]
    y: Option<f64>,
    #[serde(default)]
    position: Option<String>,
    #[serde(default)]
    width: Option<f64>,
    #[serde(default)]
    height: Option<f64>,
    #[serde(default)]
    opacity: Option<f64>,
    #[serde(default)]
    rotation: Option<f64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct StampPdfStage {
    source: String,
    #[serde(default, rename = "sourcePage")]
    source_page: Option<u32>,
    #[serde(default)]
    pages: Option<String>,
    #[serde(default)]
    x: Option<f64>,
    #[serde(default)]
    y: Option<f64>,
    #[serde(default)]
    position: Option<String>,
    #[serde(default)]
    scale: Option<f64>,
    #[serde(default)]
    opacity: Option<f64>,
    #[serde(default)]
    rotation: Option<f64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct WatermarkStage {
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    image: Option<String>,
    #[serde(default)]
    pages: Option<String>,
    #[serde(default)]
    opacity: Option<f64>,
    #[serde(default)]
    rotation: Option<f64>,
    #[serde(default)]
    x: Option<f64>,
    #[serde(default)]
    y: Option<f64>,
    #[serde(default)]
    position: Option<String>,
    #[serde(default, rename = "fontSize")]
    font_size: Option<f64>,
    #[serde(default)]
    font: Option<String>,
    #[serde(default)]
    color: Option<String>,
    #[serde(default)]
    width: Option<f64>,
    #[serde(default)]
    height: Option<f64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct SetMetadataStage {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    author: Option<String>,
    #[serde(default)]
    subject: Option<String>,
    #[serde(default)]
    keywords: Option<String>,
    #[serde(default)]
    creator: Option<String>,
    #[serde(default)]
    producer: Option<String>,
    #[serde(default, rename = "creationDate")]
    creation_date: Option<String>,
    #[serde(default, rename = "modDate")]
    mod_date: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct ClearMetadataStage {
    #[serde(default, rename = "dropSignatures")]
    drop_signatures: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct SetBookmarksStage {
    bookmarks: Vec<BookmarkInput>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct FlattenFormStage {
    #[serde(default, rename = "dropSignatures")]
    drop_signatures: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct AttachStage {
    file: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default, rename = "mimeType")]
    mime_type: Option<String>,
    #[serde(default)]
    relationship: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct DetachStage {
    name: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct OptimizeStage {
    #[serde(default, rename = "objectStreams")]
    object_streams: Option<bool>,
    #[serde(default)]
    dedup: Option<bool>,
    #[serde(default, rename = "recompressImages")]
    recompress_images: Option<bool>,
    #[serde(default, rename = "compressStreams")]
    compress_streams: Option<bool>,
    #[serde(default, rename = "subsetFonts")]
    subset_fonts: Option<bool>,
    #[serde(default, rename = "dropSignatures")]
    drop_signatures: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct CompressStage {}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct UncompressStage {}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct EncryptStage {
    #[serde(default, rename = "userPassword")]
    user_password: Option<String>,
    #[serde(default, rename = "ownerPassword")]
    owner_password: Option<String>,
    #[serde(default)]
    algorithm: Option<String>,
    #[serde(default)]
    permissions: Option<Value>,
    #[serde(default, rename = "dropSignatures")]
    drop_signatures: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct DecryptStage {
    #[serde(default)]
    password: Option<String>,
    #[serde(default, rename = "dropSignatures")]
    drop_signatures: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct ExtractAttachmentsStage {
    #[serde(default)]
    name: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct ExtractTextStage {
    #[serde(default)]
    pages: Option<String>,
    #[serde(default)]
    format: Option<String>,
    #[serde(default)]
    invisible: Option<bool>,
    #[serde(default)]
    artifacts: Option<bool>,
    #[serde(default)]
    annotations: Option<bool>,
}

#[derive(Debug, Clone)]
enum Stage {
    Merge(MergeStage),
    Split(SplitStage),
    Select(SelectStage),
    Delete(DeleteStage),
    Insert(InsertStage),
    Rotate(RotateStage),
    StampText(StampTextStage),
    StampImage(StampImageStage),
    StampPdf(StampPdfStage),
    Watermark(WatermarkStage),
    SetMetadata(SetMetadataStage),
    ClearMetadata(ClearMetadataStage),
    SetBookmarks(SetBookmarksStage),
    FlattenForm(FlattenFormStage),
    Attach(AttachStage),
    Detach(DetachStage),
    Optimize(OptimizeStage),
    Compress,
    Uncompress,
    Encrypt(EncryptStage),
    Decrypt(DecryptStage),
    ExtractAttachments(ExtractAttachmentsStage),
    ExtractText(ExtractTextStage),
    Unsupported(String),
}

impl Stage {
    fn op(&self) -> &str {
        match self {
            Self::Merge(_) => "merge",
            Self::Split(_) => "split",
            Self::Select(_) => "select",
            Self::Delete(_) => "delete",
            Self::Insert(_) => "insert",
            Self::Rotate(_) => "rotate",
            Self::StampText(_) => "stamp-text",
            Self::StampImage(_) => "stamp-image",
            Self::StampPdf(_) => "stamp-pdf",
            Self::Watermark(_) => "watermark",
            Self::SetMetadata(_) => "set-metadata",
            Self::ClearMetadata(_) => "clear-metadata",
            Self::SetBookmarks(_) => "set-bookmarks",
            Self::FlattenForm(_) => "flatten-form",
            Self::Attach(_) => "attach",
            Self::Detach(_) => "detach",
            Self::Optimize(_) => "optimize",
            Self::Compress => "compress",
            Self::Uncompress => "uncompress",
            Self::Encrypt(_) => "encrypt",
            Self::Decrypt(_) => "decrypt",
            Self::ExtractAttachments(_) => "extract-attachments",
            Self::ExtractText(_) => "extract-text",
            Self::Unsupported(op) => op,
        }
    }

    fn drop_signatures(&self) -> Option<bool> {
        match self {
            Self::Merge(stage) => Some(stage.drop_signatures),
            Self::Split(stage) => Some(stage.drop_signatures),
            Self::Select(stage) => Some(stage.drop_signatures),
            Self::Delete(stage) => Some(stage.drop_signatures),
            Self::Insert(stage) => Some(stage.drop_signatures),
            Self::FlattenForm(stage) => Some(stage.drop_signatures),
            Self::ClearMetadata(stage) => Some(stage.drop_signatures),
            Self::Optimize(stage) => Some(stage.drop_signatures),
            Self::Encrypt(stage) => Some(stage.drop_signatures),
            Self::Decrypt(stage) => Some(stage.drop_signatures),
            _ => None,
        }
    }
}

fn parse_stage(value: Value, index: usize) -> Result<Stage, Error> {
    let Value::Object(mut object) = value else {
        return Err(Error::BadRequest(format!(
            "Invalid form data: stage {index} must be a JSON object"
        )));
    };
    let op = object
        .remove("op")
        .and_then(|value| value.as_str().map(str::to_string))
        .filter(|op| !op.is_empty())
        .ok_or_else(|| {
            Error::BadRequest("Invalid form data: stages must each carry an \"op\"".into())
        })?;
    let value = Value::Object(object);
    let parse = |result: Result<Stage, serde_json::Error>| {
        result.map_err(|error| {
            Error::BadRequest(format!("Invalid form data: stage {index} ({op}): {error}"))
        })
    };
    let supported = matches!(
        op.as_str(),
        "merge"
            | "split"
            | "select"
            | "delete"
            | "insert"
            | "rotate"
            | "stamp-text"
            | "stamp-image"
            | "stamp-pdf"
            | "watermark"
            | "set-metadata"
            | "clear-metadata"
            | "set-bookmarks"
            | "flatten-form"
            | "attach"
            | "detach"
            | "optimize"
            | "compress"
            | "uncompress"
            | "encrypt"
            | "decrypt"
            | "extract-attachments"
            | "extract-text"
            | "remediate"
            | "sign"
            | "timestamp"
            | "pdfa"
            | "render"
            | "compose"
            | "redact"
            | "autotag"
            | "flatten-transparency"
            | "convert-colors"
            | "set-form"
            | "form"
            | "validate"
    );
    if !supported {
        return Err(Error::BadRequest(format!(
            "Invalid form data: unknown stage operation '{op}'"
        )));
    }
    let known_unsupported = matches!(
        op.as_str(),
        "remediate"
            | "sign"
            | "timestamp"
            | "pdfa"
            | "render"
            | "compose"
            | "redact"
            | "autotag"
            | "flatten-transparency"
            | "convert-colors"
            | "set-form"
            | "form"
            | "validate"
    );
    if known_unsupported {
        return Ok(Stage::Unsupported(op));
    }
    let stage = match op.as_str() {
        "merge" => parse(serde_json::from_value::<MergeStage>(value).map(Stage::Merge)),
        "split" => parse(serde_json::from_value::<SplitStage>(value).map(Stage::Split)),
        "select" => parse(serde_json::from_value::<SelectStage>(value).map(Stage::Select)),
        "delete" => parse(serde_json::from_value::<DeleteStage>(value).map(Stage::Delete)),
        "insert" => parse(serde_json::from_value::<InsertStage>(value).map(Stage::Insert)),
        "rotate" => parse(serde_json::from_value::<RotateStage>(value).map(Stage::Rotate)),
        "stamp-text" => {
            parse(serde_json::from_value::<StampTextStage>(value).map(Stage::StampText))
        }
        "stamp-image" => {
            parse(serde_json::from_value::<StampImageStage>(value).map(Stage::StampImage))
        }
        "stamp-pdf" => parse(serde_json::from_value::<StampPdfStage>(value).map(Stage::StampPdf)),
        "watermark" => parse(serde_json::from_value::<WatermarkStage>(value).map(Stage::Watermark)),
        "set-metadata" => {
            parse(serde_json::from_value::<SetMetadataStage>(value).map(Stage::SetMetadata))
        }
        "clear-metadata" => {
            parse(serde_json::from_value::<ClearMetadataStage>(value).map(Stage::ClearMetadata))
        }
        "set-bookmarks" => {
            parse(serde_json::from_value::<SetBookmarksStage>(value).map(Stage::SetBookmarks))
        }
        "flatten-form" => {
            parse(serde_json::from_value::<FlattenFormStage>(value).map(Stage::FlattenForm))
        }
        "attach" => parse(serde_json::from_value::<AttachStage>(value).map(Stage::Attach)),
        "detach" => parse(serde_json::from_value::<DetachStage>(value).map(Stage::Detach)),
        "optimize" => parse(serde_json::from_value::<OptimizeStage>(value).map(Stage::Optimize)),
        "compress" => {
            parse(serde_json::from_value::<CompressStage>(value).map(|_| Stage::Compress))
        }
        "uncompress" => {
            parse(serde_json::from_value::<UncompressStage>(value).map(|_| Stage::Uncompress))
        }
        "encrypt" => parse(serde_json::from_value::<EncryptStage>(value).map(Stage::Encrypt)),
        "decrypt" => parse(serde_json::from_value::<DecryptStage>(value).map(Stage::Decrypt)),
        "extract-attachments" => parse(
            serde_json::from_value::<ExtractAttachmentsStage>(value).map(Stage::ExtractAttachments),
        ),
        "extract-text" => {
            parse(serde_json::from_value::<ExtractTextStage>(value).map(Stage::ExtractText))
        }
        _ => {
            return Err(Error::BadRequest(format!(
                "Invalid form data: unknown stage operation '{op}'"
            )));
        }
    }?;
    Ok(stage)
}

fn parse_stages(raw: &str) -> Result<Vec<Stage>, Error> {
    if raw.trim().is_empty() {
        return Err(Error::BadRequest(
            "Invalid form data: form field 'stages' is required, for example [{\"op\":\"merge\"}]"
                .into(),
        ));
    }
    let value: Value = serde_json::from_str(raw).map_err(|e| {
        Error::BadRequest(format!(
            "Invalid form data: form field 'stages' is invalid (not JSON: {e})"
        ))
    })?;
    let Value::Array(items) = value else {
        return Err(Error::BadRequest(
            "Invalid form data: form field 'stages' must be a JSON array of objects".into(),
        ));
    };
    if items.is_empty() {
        return Err(Error::BadRequest(
            "Invalid form data: form field 'stages' must list at least one stage".into(),
        ));
    }
    items
        .into_iter()
        .enumerate()
        .map(|(index, item)| parse_stage(item, index))
        .collect()
}

fn reads_final(op: &str) -> bool {
    matches!(op, "render" | "extract-attachments" | "extract-text")
}

fn stage_error(index: usize, message: impl std::fmt::Display) -> Error {
    Error::BadRequest(format!("Invalid form data: stage {index}: {message}"))
}

fn validate_stage_options(stages: &[Stage]) -> Result<(), Error> {
    for (index, stage) in stages.iter().enumerate() {
        match stage {
            Stage::Split(stage) => match (stage.every, stage.ranges.is_empty()) {
                (None, true) => {
                    return Err(stage_error(index, "split: set \"every\" or \"ranges\""));
                }
                (Some(_), false) => {
                    return Err(stage_error(
                        index,
                        "split: set \"every\" or \"ranges\", not both",
                    ));
                }
                (Some(0), _) => {
                    return Err(stage_error(index, "split: \"every\" must be at least 1"));
                }
                _ => {}
            },
            Stage::Select(stage) if stage.pages.trim().is_empty() => {
                return Err(stage_error(
                    index,
                    "select: \"pages\" must not be empty, for example \"1-3,5\"",
                ));
            }
            Stage::Delete(stage) if stage.pages.trim().is_empty() => {
                return Err(stage_error(
                    index,
                    "delete: \"pages\" must not be empty, for example \"1-3,5\"",
                ));
            }
            Stage::Insert(stage) => {
                if stage.source.is_empty() {
                    return Err(stage_error(
                        index,
                        "insert: \"source\" must name an uploaded PDF",
                    ));
                }
                if stage.at < 0 {
                    return Err(stage_error(
                        index,
                        format!(
                            "insert: \"at\" must be 0 or a page number, got {}",
                            stage.at
                        ),
                    ));
                }
            }
            Stage::Rotate(stage) => {
                if stage.angle % 90 != 0 {
                    return Err(stage_error(
                        index,
                        format!(
                            "rotate: \"angle\" must be a multiple of 90, got {}",
                            stage.angle
                        ),
                    ));
                }
            }
            Stage::SetMetadata(stage) => {
                let fields = metadata_fields_from_stage(stage);
                validate_metadata_dates(&fields)
                    .map_err(|error| stage_error(index, error.detail()))?;
            }
            Stage::SetBookmarks(stage) => {
                if stage.bookmarks.is_empty() {
                    return Err(stage_error(
                        index,
                        "set-bookmarks: \"bookmarks\" must list at least one bookmark",
                    ));
                }
            }
            Stage::Attach(stage) => {
                if stage.file.is_empty() {
                    return Err(stage_error(
                        index,
                        "attach: \"file\" must name an uploaded file",
                    ));
                }
                if let Some(relationship) = &stage.relationship
                    && !matches!(
                        relationship.as_str(),
                        "" | "Source" | "Data" | "Alternative" | "Supplement" | "Unspecified"
                    )
                {
                    return Err(stage_error(
                        index,
                        format!(
                            "attach: \"relationship\" must be Source, Data, Alternative, Supplement or Unspecified, got \"{relationship}\""
                        ),
                    ));
                }
            }
            Stage::Detach(stage) if stage.name.is_empty() => {
                return Err(stage_error(
                    index,
                    "detach: \"name\" must name an embedded file",
                ));
            }
            Stage::Optimize(stage) => {
                verify_unimplemented_optimize(
                    stage.dedup,
                    stage.recompress_images,
                    stage.subset_fonts,
                )
                .map_err(|error| stage_error(index, error.detail()))?;
            }
            Stage::Encrypt(stage) => {
                let config = encrypt_config_from_stage(stage)
                    .map_err(|error| stage_error(index, error.detail()))?;
                validate_encrypt(&config).map_err(|error| stage_error(index, error.detail()))?;
            }
            Stage::ExtractText(stage) => {
                if let Some(format) = &stage.format
                    && !format.is_empty()
                    && !format.eq_ignore_ascii_case("text")
                {
                    return Err(Error::Unimplemented(format!(
                        "Invalid form data: form field 'format' value '{format}' is part of the \
                         Gotenberg contract but is not implemented yet: no conversion was attempted"
                    )));
                }
                for (name, value) in [
                    ("invisible", stage.invisible),
                    ("artifacts", stage.artifacts),
                    ("annotations", stage.annotations),
                ] {
                    if value == Some(true) {
                        return Err(Error::Unimplemented(format!(
                            "Invalid form data: form field '{name}' is part of the Gotenberg \
                             contract but its PDF text option is not implemented yet: no conversion was attempted"
                        )));
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn validate_order(stages: &[Stage]) -> Result<(), Error> {
    let names: Vec<&str> = stages.iter().map(Stage::op).collect();
    let mut seen: HashMap<&str, usize> = HashMap::new();
    for (index, op) in names.iter().enumerate() {
        let again = seen.contains_key(op);
        if *op == "decrypt" && index != 0 {
            return Err(stage_error(index, "\"decrypt\" must be the first stage"));
        }
        if reads_final(op) && index + 1 != names.len() {
            return Err(stage_error(
                index,
                format!("\"{op}\" must be the last stage"),
            ));
        }
        if matches!(*op, "remediate" | "encrypt" | "sign" | "timestamp") && again {
            return Err(stage_error(
                index,
                format!("only one \"{op}\" stage is allowed"),
            ));
        }
        seen.entry(op).or_insert(index);
    }

    let decrypted = names.contains(&"decrypt");
    let encrypted = names.contains(&"encrypt");
    let signed = names.iter().any(|op| matches!(*op, "sign" | "timestamp"));
    let remediated = names.contains(&"remediate");
    if decrypted && signed {
        return Err(Error::BadRequest(
            "Invalid form data: \"decrypt\" cannot be combined with \"sign\" or \"timestamp\""
                .into(),
        ));
    }
    if encrypted && signed {
        return Err(Error::BadRequest(
            "Invalid form data: \"encrypt\" cannot be combined with \"sign\" or \"timestamp\""
                .into(),
        ));
    }
    if encrypted && remediated {
        return Err(Error::BadRequest(
            "Invalid form data: PDF/A and Factur-X cannot be encrypted".into(),
        ));
    }

    let mut saw_remediate = false;
    let mut saw_encrypt = false;
    let mut saw_signed: Option<usize> = None;
    for (index, op) in names.iter().enumerate() {
        if let Some(signed_at) = saw_signed
            && !matches!(
                *op,
                "sign" | "timestamp" | "render" | "extract-attachments" | "extract-text"
            )
        {
            return Err(stage_error(
                index,
                format!(
                    "\"{op}\" cannot follow \"{}\": only sign, timestamp, render, \
                     extract-attachments and extract-text may",
                    names[signed_at]
                ),
            ));
        }
        if saw_encrypt && *op != "optimize" && !reads_final(op) {
            return Err(stage_error(
                index,
                format!(
                    "\"{op}\" cannot follow \"encrypt\": only optimize, render, \
                     extract-attachments and extract-text may"
                ),
            ));
        }
        if saw_remediate
            && !matches!(
                *op,
                "encrypt"
                    | "optimize"
                    | "sign"
                    | "timestamp"
                    | "render"
                    | "extract-attachments"
                    | "extract-text"
            )
        {
            return Err(stage_error(
                index,
                format!(
                    "\"{op}\" cannot follow \"remediate\": only encrypt, optimize, sign, \
                     timestamp, render, extract-attachments and extract-text may"
                ),
            ));
        }
        match *op {
            "remediate" => saw_remediate = true,
            "encrypt" => saw_encrypt = true,
            "sign" | "timestamp" if saw_signed.is_none() => saw_signed = Some(index),
            _ => {}
        }
    }
    Ok(())
}

fn metadata_fields_from_stage(stage: &SetMetadataStage) -> MetadataFields {
    MetadataFields {
        title: stage.title.clone(),
        author: stage.author.clone(),
        subject: stage.subject.clone(),
        keywords: stage.keywords.clone(),
        creator: stage.creator.clone(),
        producer: stage.producer.clone(),
        creation_date: stage.creation_date.clone(),
        mod_date: stage.mod_date.clone(),
    }
}

fn encrypt_config_from_stage(stage: &EncryptStage) -> Result<EncryptConfig, Error> {
    let permissions = match &stage.permissions {
        None | Some(Value::Null) => None,
        Some(value) => Some(
            serde_json::to_string(value)
                .map_err(|e| Error::BadRequest(format!("Invalid permissions: {e}")))?,
        ),
    };
    Ok(EncryptConfig {
        user_password: stage.user_password.clone().unwrap_or_default(),
        owner_password: stage.owner_password.clone().unwrap_or_default(),
        algorithm: stage.algorithm.clone().unwrap_or_else(|| "aes256".into()),
        permissions: parse_permissions(permissions.as_deref())?,
    })
}

fn stage_file_names(stage: &Stage) -> Vec<String> {
    match stage {
        Stage::Insert(stage) => vec![stage.source.clone()],
        Stage::StampImage(stage) => vec![stage.image.clone()],
        Stage::StampPdf(stage) => vec![stage.source.clone()],
        Stage::Attach(stage) => vec![stage.file.clone()],
        Stage::Watermark(stage) => stage.image.clone().into_iter().collect(),
        _ => Vec::new(),
    }
}

pub(crate) fn referenced_file_names(raw: &str) -> Result<Vec<String>, Error> {
    let stages = parse_stages(raw)?;
    validate_stage_options(&stages)?;
    validate_order(&stages)?;
    let mut names = Vec::new();
    for stage in &stages {
        for name in stage_file_names(stage) {
            if !names.contains(&name) {
                names.push(name);
            }
        }
    }
    Ok(names)
}

struct PipeDoc {
    name: String,
    doc: Document,
    optimize: Option<OptimizeOptions>,
}

fn apply_replace(doc: &mut Document, replacement: Document) {
    *doc = replacement;
}

fn select_document(doc: Document, spec: &str) -> Result<Document, Error> {
    let count = doc.get_pages().len() as u32;
    let selected = pages::parse(spec, count).map_err(|err| {
        Error::BadRequest(format!(
            "Invalid form data: form field 'pages' is invalid ({err})"
        ))
    })?;
    assemble(vec![(doc, selected)])
}

fn delete_document(doc: Document, spec: &str) -> Result<Document, Error> {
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
    assemble(vec![(doc, remaining)])
}

fn rotate_document(doc: &mut Document, angle: i64, spec: &str) -> Result<(), Error> {
    let selected = if spec.trim().is_empty() {
        all_pages(doc.get_pages().len() as u32)
    } else {
        let count = doc.get_pages().len() as u32;
        pages::parse(spec, count).map_err(|err| {
            Error::BadRequest(format!(
                "Invalid form data: form field 'pages' is invalid ({err})"
            ))
        })?
    };
    let page_map = doc.get_pages();
    let mut updates = Vec::new();
    for page in selected {
        if let Some(id) = page_map.get(&page).copied() {
            let current = super::inherited_rotation(doc, id);
            updates.push((id, (current + angle).rem_euclid(360)));
        }
    }
    for (id, next) in updates {
        doc.get_dictionary_mut(id)
            .map_err(|e| Error::BadRequest(format!("cannot rotate page: {e}")))?
            .set("Rotate", Object::Integer(next));
    }
    Ok(())
}

fn insert_document(
    target: Document,
    source: &Document,
    at: i64,
    source_pages: &[u32],
) -> Result<Document, Error> {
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
    parts.push((source.clone(), source_pages.to_vec()));
    if (at as u32) < count {
        parts.push((target, ((at as u32 + 1)..=count).collect()));
    }
    assemble(parts)
}

fn apply_bookmarks(doc: &mut Document, bookmarks: &[BookmarkInput]) -> Result<(), Error> {
    let count = doc.get_pages().len() as u32;
    validate_bookmarks(bookmarks, count)?;
    doc.delete_outlines()
        .map_err(|e| Error::BadRequest(format!("cannot replace bookmarks: {e}")))?;
    doc.bookmarks.clear();
    doc.bookmark_table.clear();
    doc.max_bookmark_id = 0;
    add_bookmarks(doc, bookmarks, None)?;
    if let Some(outline_id) = doc.build_outline() {
        doc.catalog_mut()
            .map_err(|e| Error::Internal(format!("cannot update the PDF catalog: {e}")))?
            .set("Outlines", outline_id);
    }
    Ok(())
}

fn save_pipe_output(
    req: &OwnedRequest,
    doc: &mut Document,
    optimize: Option<&OptimizeOptions>,
    index: usize,
) -> Result<PathBuf, Error> {
    let path = req.temp.join(format!("pipe-doc-{index}.pdf"));
    match optimize {
        Some(options) => save_document_with_options(doc, &path, options)?,
        None => save_document(doc, &path)?,
    }
    Ok(path)
}

fn extract_text_output(
    req: &OwnedRequest,
    doc: &Document,
    name: &str,
    stage: &ExtractTextStage,
    index: usize,
) -> Result<Output, Error> {
    let count = doc.get_pages().len() as u32;
    let selected = match stage
        .pages
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(spec) => pages::parse(spec, count).map_err(|err| {
            Error::BadRequest(format!(
                "Invalid form data: form field 'pages' is invalid ({err})"
            ))
        })?,
        None => all_pages(count),
    };
    let chunks = doc.extract_text_chunks(&selected);
    let mut text = String::new();
    for (chunk_index, chunk) in chunks.into_iter().enumerate() {
        if chunk_index > 0 {
            text.push('\u{000C}');
        }
        let chunk = chunk.map_err(|e| {
            Error::BadRequest(format!(
                "Invalid form data: '{name}' text cannot be extracted ({e})"
            ))
        })?;
        text.push_str(&chunk);
    }
    let path = req.temp.join(format!("pipe-text-{index}.txt"));
    std::fs::write(&path, text)
        .map_err(|e| Error::Internal(format!("cannot write extracted text: {e}")))?;
    Ok(Output::new(format!("{}.txt", stem(name)), path))
}

fn extract_attachments_outputs(
    req: &OwnedRequest,
    doc: &Document,
    name: &str,
    stage: &ExtractAttachmentsStage,
    index: usize,
    taken: &mut HashMap<String, usize>,
) -> Result<Vec<Output>, Error> {
    let mut attachments = Vec::new();
    collect_attachments(doc, &mut attachments)?;
    if attachments.is_empty() {
        return Err(Error::BadRequest(format!(
            "Invalid form data: '{name}' has no attachments"
        )));
    }
    let wanted = stage
        .name
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty());
    let selected: Vec<(String, lopdf::ObjectId)> = match wanted {
        Some(wanted) => {
            let matches: Vec<_> = attachments
                .iter()
                .filter(|(attachment_name, _)| attachment_name == wanted)
                .cloned()
                .collect();
            if matches.is_empty() {
                let names: Vec<&str> = attachments
                    .iter()
                    .map(|(attachment_name, _)| attachment_name.as_str())
                    .collect();
                return Err(Error::BadRequest(format!(
                    "Invalid form data: '{name}' has no attachment named '{wanted}' (attachments: {})",
                    names.join(", ")
                )));
            }
            matches
        }
        None => attachments,
    };
    let base = stem(name);
    let mut outputs = Vec::new();
    for (attachment_name, stream_id) in selected {
        let bytes = match doc.get_object(stream_id) {
            Ok(Object::Stream(stream)) => stream
                .decompressed_content_with_limit(super::MAX_STREAM_BYTES)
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
        let output_name =
            unique_output_name(taken, format!("{base}_{}", portable_name(&attachment_name)));
        let path = req
            .temp
            .join(format!("pipe-attachment-{index}-{}.bin", outputs.len()));
        std::fs::write(&path, bytes)
            .map_err(|e| Error::Internal(format!("cannot write the attachment: {e}")))?;
        outputs.push(Output::new(output_name, path));
    }
    Ok(outputs)
}

pub(crate) fn pipe_route(req: &OwnedRequest) -> Result<Vec<Output>, Error> {
    reject_options(req, &["stages"])?;
    let raw = field_str(req, "stages").ok_or_else(|| {
        Error::BadRequest(
            "Invalid form data: form field 'stages' is required, for example [{\"op\":\"merge\"}]"
                .into(),
        )
    })?;
    let stages = parse_stages(raw)?;
    validate_stage_options(&stages)?;
    validate_order(&stages)?;

    let mut upload_paths: HashMap<String, PathBuf> = HashMap::new();
    for upload in &req.uploads {
        upload_paths
            .entry(upload.filename.clone())
            .or_insert_with(|| upload.path.clone());
    }
    let mut consumed = HashSet::new();
    for stage in &stages {
        for name in stage_file_names(stage) {
            if !upload_paths.contains_key(&name) {
                return Err(Error::BadRequest(format!(
                    "Invalid form data: stage '{}' names '{name}', which was not uploaded",
                    stage.op()
                )));
            }
            consumed.insert(name);
        }
    }

    let decrypt_password = stages.iter().find_map(|stage| match stage {
        Stage::Decrypt(stage) => Some(stage.password.clone().unwrap_or_default()),
        _ => None,
    });

    let mut docs = Vec::new();
    for upload in &req.uploads {
        if consumed.contains(&upload.filename) {
            continue;
        }
        let doc = match &decrypt_password {
            Some(password) => {
                Document::load_with_password(&upload.path, password).map_err(|e| {
                    Error::BadRequest(format!(
                        "Invalid form data: '{}' is not a readable PDF ({e})",
                        upload.filename
                    ))
                })?
            }
            None => Document::load(&upload.path).map_err(|e| {
                Error::BadRequest(format!(
                    "Invalid form data: '{}' is not a readable PDF ({e})",
                    upload.filename
                ))
            })?,
        };
        if super::is_signed(&doc) {
            let mut allowed = true;
            for stage in &stages {
                match stage.drop_signatures() {
                    Some(true) => {}
                    Some(false) => {
                        allowed = false;
                        break;
                    }
                    None => {
                        if !matches!(
                            stage.op(),
                            "extract-text" | "extract-attachments" | "decrypt"
                        ) {
                            allowed = false;
                            break;
                        }
                    }
                }
            }
            if !allowed {
                return Err(Error::BadRequest(format!(
                    "Invalid form data: '{}' is signed and a stage rewrites it; set \
                     dropSignatures=true to drop the signature",
                    upload.filename
                )));
            }
        }
        // A document already decrypted by load_with_password has no Encrypt left; a
        // document opened without a decrypt stage stays as it is.
        docs.push(PipeDoc {
            name: upload.filename.clone(),
            doc,
            optimize: None,
        });
    }
    if docs.is_empty() {
        return Err(Error::BadRequest(
            "Invalid form data: form field 'files' is required".into(),
        ));
    }

    let mut extra_outputs: Vec<Output> = Vec::new();
    let mut taken: HashMap<String, usize> = HashMap::new();
    let mut pending_encrypt: Option<EncryptConfig> = None;
    let mut source_cache: HashMap<String, Vec<u8>> = HashMap::new();
    let mut extra_index = 0usize;

    for (stage_index, stage) in stages.iter().enumerate() {
        match stage {
            Stage::Merge(stage) => {
                if stage.file_bookmarks.is_some() {
                    return Err(Error::Unimplemented(
                        "Invalid form data: form field 'fileBookmarks' is part of the Gotenberg \
                         contract but its PDF option is not implemented yet: no conversion was attempted"
                            .into(),
                    ));
                }
                let _ = stage.drop_signatures;
                let first_name = docs
                    .first()
                    .map(|doc| doc.name.clone())
                    .unwrap_or_else(|| "merged.pdf".into());
                let mut parts = Vec::with_capacity(docs.len());
                for pipe in &docs {
                    let count = pipe.doc.get_pages().len() as u32;
                    if count == 0 {
                        return Err(Error::BadRequest(format!(
                            "Invalid form data: '{}' has no page",
                            pipe.name
                        )));
                    }
                    parts.push((pipe.doc.clone(), all_pages(count)));
                }
                let merged = assemble(parts)?;
                docs = vec![PipeDoc {
                    name: first_name,
                    doc: merged,
                    optimize: None,
                }];
            }
            Stage::Split(stage) => {
                let mut expanded = Vec::new();
                for pipe in docs {
                    let count = pipe.doc.get_pages().len() as u32;
                    if count == 0 {
                        return Err(Error::BadRequest(format!(
                            "Invalid form data: '{}' has no page",
                            pipe.name
                        )));
                    }
                    let selections: Vec<Vec<u32>> = if let Some(every) = stage.every {
                        let mut selections = Vec::new();
                        let mut start = 1u32;
                        while start <= count {
                            let end = (start + every - 1).min(count);
                            selections.push((start..=end).collect());
                            start = end + 1;
                        }
                        selections
                    } else {
                        let mut selections = Vec::new();
                        for spec in &stage.ranges {
                            selections.push(pages::parse(spec, count).map_err(|err| {
                                Error::BadRequest(format!(
                                    "Invalid form data: stage {stage_index} (split): \"ranges\" is invalid ({err})"
                                ))
                            })?);
                        }
                        selections
                    };
                    let base = stem(&pipe.name);
                    for (index, selection) in selections.into_iter().enumerate() {
                        let part = assemble(vec![(pipe.doc.clone(), selection)])?;
                        let name = unique_output_name(&mut taken, format!("{base}_{index}.pdf"));
                        expanded.push(PipeDoc {
                            name,
                            doc: part,
                            optimize: pipe.optimize,
                        });
                    }
                }
                docs = expanded;
            }
            Stage::Select(stage) => {
                for pipe in &mut docs {
                    let doc = std::mem::replace(&mut pipe.doc, Document::new());
                    apply_replace(&mut pipe.doc, select_document(doc, &stage.pages)?);
                }
            }
            Stage::Delete(stage) => {
                for pipe in &mut docs {
                    let doc = std::mem::replace(&mut pipe.doc, Document::new());
                    apply_replace(&mut pipe.doc, delete_document(doc, &stage.pages)?);
                }
            }
            Stage::Insert(stage) => {
                let bytes = load_stage_file(req, &mut source_cache, &stage.source)?;
                let mut source = Document::load_mem(&bytes).map_err(|e| {
                    Error::BadRequest(format!(
                        "Invalid form data: stage 'insert' source '{}' is not a PDF ({e})",
                        stage.source
                    ))
                })?;
                let source_count = source.get_pages().len() as u32;
                let selected = if stage.source_pages.trim().is_empty() {
                    all_pages(source_count)
                } else {
                    pages::parse(&stage.source_pages, source_count).map_err(|err| {
                        Error::BadRequest(format!(
                            "Invalid form data: form field 'sourcePages' is invalid ({err})"
                        ))
                    })?
                };
                for pipe in &mut docs {
                    let target = std::mem::replace(&mut pipe.doc, Document::new());
                    pipe.doc = insert_document(target, &source, stage.at, &selected)?;
                }
                let _ = &mut source;
            }
            Stage::Rotate(stage) => {
                for pipe in &mut docs {
                    rotate_document(&mut pipe.doc, stage.angle, &stage.pages)?;
                }
            }
            Stage::StampText(stage) => {
                let stamp = StampText::new(
                    stage.text.clone(),
                    stage.pages.clone(),
                    stage.x,
                    stage.y,
                    stage.position.as_deref(),
                    stage.font_size,
                    stage.font.as_deref(),
                    stage.color.as_deref(),
                    stage.opacity,
                    stage.rotation,
                )?;
                stamp.validate()?;
                for pipe in &mut docs {
                    stamp_text_document(&mut pipe.doc, &stamp)?;
                }
            }
            Stage::StampImage(stage) => {
                let bytes = load_stage_file(req, &mut source_cache, &stage.image)?;
                let stamp = StampImage::new(
                    stage.image.clone(),
                    stage.pages.clone(),
                    stage.x,
                    stage.y,
                    stage.position.as_deref(),
                    stage.width,
                    stage.height,
                    stage.opacity,
                    stage.rotation,
                )?;
                for pipe in &mut docs {
                    stamp_image_document(&mut pipe.doc, &stamp, &bytes)?;
                }
            }
            Stage::StampPdf(stage) => {
                let bytes = load_stage_file(req, &mut source_cache, &stage.source)?;
                let stamp = StampPdf::new(
                    stage.source.clone(),
                    stage.source_page.unwrap_or(1).max(1),
                    stage.pages.clone(),
                    stage.x,
                    stage.y,
                    stage.position.as_deref(),
                    stage.scale,
                    stage.opacity,
                    stage.rotation,
                )?;
                for pipe in &mut docs {
                    stamp_pdf_document(&mut pipe.doc, &stamp, &bytes)?;
                }
            }
            Stage::Watermark(stage) => {
                let pages_spec = stage.pages.clone().unwrap_or_else(|| "odd".into());
                let rotation = stage.rotation.unwrap_or(45.0);
                match (&stage.text, &stage.image) {
                    (Some(text), None) => {
                        let stamp = StampText::new(
                            text.clone(),
                            Some(pages_spec),
                            stage.x,
                            stage.y,
                            stage.position.as_deref(),
                            stage.font_size,
                            stage.font.as_deref(),
                            stage.color.as_deref(),
                            stage.opacity,
                            Some(rotation),
                        )?;
                        stamp.validate()?;
                        for pipe in &mut docs {
                            stamp_text_document(&mut pipe.doc, &stamp)?;
                        }
                    }
                    (None, Some(image)) => {
                        let bytes = load_stage_file(req, &mut source_cache, image)?;
                        let stamp = StampImage::new(
                            image.clone(),
                            Some(pages_spec),
                            stage.x,
                            stage.y,
                            stage.position.as_deref(),
                            stage.width,
                            stage.height,
                            stage.opacity,
                            Some(rotation),
                        )?;
                        for pipe in &mut docs {
                            stamp_image_document(&mut pipe.doc, &stamp, &bytes)?;
                        }
                    }
                    _ => {
                        return Err(stage_error(
                            stage_index,
                            "watermark: set \"text\" or \"image\", not both",
                        ));
                    }
                }
            }
            Stage::SetMetadata(stage) => {
                let fields = metadata_fields_from_stage(stage);
                for pipe in &mut docs {
                    set_metadata(&mut pipe.doc, &fields)?;
                }
            }
            Stage::ClearMetadata(_) => {
                for pipe in &mut docs {
                    clear_metadata(&mut pipe.doc);
                }
            }
            Stage::SetBookmarks(stage) => {
                for pipe in &mut docs {
                    apply_bookmarks(&mut pipe.doc, &stage.bookmarks)?;
                }
            }
            Stage::FlattenForm(_) => {
                for pipe in &mut docs {
                    super::flatten_document(&mut pipe.doc)?;
                }
            }
            Stage::Attach(stage) => {
                let bytes = load_stage_file(req, &mut source_cache, &stage.file)?;
                let name = stage
                    .name
                    .as_deref()
                    .map(portable_name)
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| portable_name(&stage.file));
                let mime_type = stage
                    .mime_type
                    .clone()
                    .filter(|mime| !mime.trim().is_empty())
                    .unwrap_or_else(|| {
                        mime_guess::from_path(&name)
                            .first_or_octet_stream()
                            .to_string()
                    });
                let relationship = stage
                    .relationship
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty());
                for pipe in &mut docs {
                    super::add_attachment(&mut pipe.doc, &name, &mime_type, relationship, &bytes)?;
                }
            }
            Stage::Detach(stage) => {
                for pipe in &mut docs {
                    detach_document(&mut pipe.doc, &stage.name, &pipe.name)?;
                }
            }
            Stage::Optimize(stage) => {
                verify_unimplemented_optimize(
                    stage.dedup,
                    stage.recompress_images,
                    stage.subset_fonts,
                )?;
                let options = OptimizeOptions {
                    object_streams: stage.object_streams.unwrap_or(true),
                    dedup: stage.dedup.unwrap_or(true),
                    recompress_images: stage.recompress_images.unwrap_or(true),
                    compress_streams: stage.compress_streams.unwrap_or(true),
                    subset_fonts: stage.subset_fonts.unwrap_or(true),
                };
                for pipe in &mut docs {
                    optimize_document(&mut pipe.doc, &options);
                    pipe.optimize = Some(options);
                }
            }
            Stage::Compress => {
                for pipe in &mut docs {
                    pipe.doc.compress();
                }
            }
            Stage::Uncompress => {
                for pipe in &mut docs {
                    pipe.doc.decompress();
                }
            }
            Stage::Encrypt(stage) => {
                let config = encrypt_config_from_stage(stage)?;
                validate_encrypt(&config)?;
                pending_encrypt = Some(config);
            }
            Stage::Decrypt(stage) => {
                let password = stage.password.clone().unwrap_or_default();
                for pipe in &mut docs {
                    if pipe.doc.is_encrypted() {
                        pipe.doc.decrypt(&password).map_err(|e| {
                            Error::BadRequest(format!(
                                "Invalid form data: '{}' cannot be decrypted ({e})",
                                pipe.name
                            ))
                        })?;
                    }
                }
            }
            Stage::ExtractAttachments(stage) => {
                for pipe in &docs {
                    extra_outputs.extend(extract_attachments_outputs(
                        req,
                        &pipe.doc,
                        &pipe.name,
                        stage,
                        extra_index,
                        &mut taken,
                    )?);
                    extra_index += 1;
                }
            }
            Stage::ExtractText(stage) => {
                for pipe in &docs {
                    extra_outputs.push(extract_text_output(
                        req,
                        &pipe.doc,
                        &pipe.name,
                        stage,
                        extra_index,
                    )?);
                    extra_index += 1;
                }
            }
            Stage::Unsupported(op) => {
                return Err(Error::Unimplemented(format!(
                    "Invalid form data: stage '{op}' is part of the Gotenberg contract but is \
                     not implemented yet: no conversion was attempted"
                )));
            }
        }
    }

    let only_extract = stages.len() == 1
        && matches!(
            stages.first().map(Stage::op),
            Some("extract-text" | "extract-attachments")
        );
    if only_extract {
        return Ok(extra_outputs);
    }

    if let Some(config) = &pending_encrypt {
        for pipe in &mut docs {
            encrypt_document(&mut pipe.doc, config)?;
        }
    }

    let mut outputs = Vec::new();
    for (index, pipe) in docs.into_iter().enumerate() {
        let mut doc = pipe.doc;
        let path = save_pipe_output(req, &mut doc, pipe.optimize.as_ref(), index)?;
        let name = unique_output_name(&mut taken, pipe.name.clone());
        outputs.push(Output::new(name, path));
    }
    outputs.extend(extra_outputs);
    if outputs.is_empty() {
        return Err(Error::BadRequest(
            "Invalid form data: form field 'files' is required".into(),
        ));
    }
    Ok(outputs)
}

fn load_stage_file(
    req: &OwnedRequest,
    cache: &mut HashMap<String, Vec<u8>>,
    name: &str,
) -> Result<Vec<u8>, Error> {
    if let Some(bytes) = cache.get(name) {
        return Ok(bytes.clone());
    }
    let upload = req
        .uploads
        .iter()
        .find(|upload| upload.filename == name)
        .ok_or_else(|| {
            Error::BadRequest(format!(
                "Invalid form data: stage names '{name}', which was not uploaded"
            ))
        })?;
    let bytes = std::fs::read(&upload.path)
        .map_err(|e| Error::Internal(format!("cannot read '{name}': {e}")))?;
    cache.insert(name.to_string(), bytes.clone());
    Ok(bytes)
}
