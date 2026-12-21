//! Output materialisation: one file served as is, several files zipped once.
//!
//! The names follow the contract: `Gotenberg-Output-Filename` names the result without
//! its extension (the extension is appended, even to a name that already has one), and a
//! single file is served directly while several are archived.

use std::{
    path::{Path, PathBuf},
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
};

use axum::{
    body::Body,
    http::{HeaderValue, StatusCode, header},
    response::Response,
};
use bytes::Bytes;
use futures_core::Stream;
use tempfile::TempDir;
use tokio_util::io::ReaderStream;

use crate::error::Error;

/// One file to send back.
#[derive(Debug)]
pub struct Output {
    pub filename: String,
    pub content_type: String,
    pub path: PathBuf,
    /// Read routes answer JSON directly, without a `Content-Disposition`.
    pub inline: bool,
}

impl Output {
    pub fn new(filename: impl Into<String>, path: PathBuf) -> Self {
        let filename = filename.into();
        let content_type = mime_guess::from_path(&filename)
            .first_or_octet_stream()
            .to_string();
        Self {
            filename,
            path,
            content_type,
            inline: false,
        }
    }

    pub fn json(filename: impl Into<String>, path: PathBuf) -> Self {
        Self {
            filename: filename.into(),
            content_type: "application/json".to_string(),
            path,
            inline: true,
        }
    }

    fn size(&self) -> Result<u64, Error> {
        std::fs::metadata(&self.path)
            .map(|m| m.len())
            .map_err(|e| Error::Internal(format!("cannot read output metadata: {e}")))
    }
}

/// Characters no filesystem accepts, replaced by `_` as Gotenberg does.
pub fn safe_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let cleaned = cleaned.trim().trim_matches('.');
    if cleaned.is_empty() {
        "output".to_string()
    } else {
        cleaned.to_string()
    }
}

/// `report` + the original extension, or the original name when no header was sent.
pub fn response_name(requested: Option<&str>, original: &str) -> String {
    let Some(requested) = requested.map(safe_name) else {
        return original.to_string();
    };
    let extension = Path::new(original)
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    format!("{requested}{extension}")
}

/// RFC 6266 disposition: an ASCII fallback plus the UTF-8 form when they differ.
pub fn disposition(name: &str) -> String {
    let ascii: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_graphic() && c != '"' && c != '\\' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if ascii == name {
        format!("attachment; filename=\"{ascii}\"")
    } else {
        format!(
            "attachment; filename=\"{ascii}\"; filename*=UTF-8''{}",
            percent_encode(name)
        )
    }
}

fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// Serves one file, or a single ZIP when there are several.
///
/// The request's `TempDir` is kept alive by the response body: dropping the connection
/// drops the body, which deletes every intermediate.
pub async fn respond(
    outputs: Vec<Output>,
    requested: Option<&str>,
    temp: Arc<TempDir>,
) -> Result<Response, Error> {
    match outputs.len() {
        0 => Err(Error::Internal("the engine produced no file".into())),
        1 => {
            let output = outputs
                .into_iter()
                .next()
                .ok_or_else(|| Error::Internal("the engine produced no file".into()))?;
            let length = output.size()?;
            if output.inline {
                file_response(output.path, None, &output.content_type, length, temp)
            } else {
                let name = response_name(requested, &output.filename);
                file_response(output.path, Some(&name), &output.content_type, length, temp)
            }
        }
        _ => {
            let path = temp.path().join("archive.zip");
            let entries = outputs
                .into_iter()
                .map(|output| (output.filename, output.path))
                .collect::<Vec<_>>();
            write_zip(entries, path.clone()).await?;
            let length = std::fs::metadata(&path)
                .map(|m| m.len())
                .map_err(|e| Error::Internal(format!("cannot read the archive: {e}")))?;
            let name = requested.map_or_else(
                || "archive.zip".to_string(),
                |name| format!("{}.zip", safe_name(name)),
            );
            file_response(path, Some(&name), "application/zip", length, temp)
        }
    }
}

fn file_response(
    path: PathBuf,
    name: Option<&str>,
    content_type: &str,
    length: u64,
    temp: Arc<TempDir>,
) -> Result<Response, Error> {
    let file = std::fs::File::open(&path)
        .map_err(|e| Error::Internal(format!("cannot open output: {e}")))?;
    let body = GuardedBody::new(file, temp);
    let mut response = Response::new(Body::from_stream(body));
    *response.status_mut() = StatusCode::OK;
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(content_type)
            .map_err(|e| Error::Internal(format!("invalid content type '{content_type}': {e}")))?,
    );
    if let Some(name) = name {
        headers.insert(
            header::CONTENT_DISPOSITION,
            HeaderValue::from_str(&disposition(name))
                .map_err(|e| Error::Internal(format!("invalid file name '{name}': {e}")))?,
        );
    }
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from(length));
    Ok(response)
}

async fn write_zip(entries: Vec<(String, PathBuf)>, path: PathBuf) -> Result<(), Error> {
    tokio::task::spawn_blocking(move || -> Result<(), Error> {
        let file = std::fs::File::create(&path)
            .map_err(|e| Error::Internal(format!("cannot create the archive: {e}")))?;
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for (name, source) in entries {
            let mut source = std::fs::File::open(&source)
                .map_err(|e| Error::Internal(format!("cannot add '{name}' to the archive: {e}")))?;
            zip.start_file(name.as_str(), options).map_err(|e| {
                Error::Internal(format!("cannot start '{name}' in the archive: {e}"))
            })?;
            std::io::copy(&mut source, &mut zip).map_err(|e| {
                Error::Internal(format!("cannot write '{name}' to the archive: {e}"))
            })?;
        }
        zip.finish()
            .map_err(|e| Error::Internal(format!("cannot finish the archive: {e}")))?;
        Ok(())
    })
    .await
    .map_err(|e| Error::Internal(format!("archive task failed: {e}")))?
}

/// A response body that owns the request's temp directory until the last byte is sent.
struct GuardedBody {
    _temp: Arc<TempDir>,
    inner: ReaderStream<tokio::fs::File>,
}

impl GuardedBody {
    fn new(file: std::fs::File, temp: Arc<TempDir>) -> Self {
        // Reported, never panicked on: a body that cannot start is closed by axum.
        let file = tokio::fs::File::from_std(file);
        Self {
            _temp: temp,
            inner: ReaderStream::new(file),
        }
    }
}

impl Unpin for GuardedBody {}

impl Stream for GuardedBody {
    type Item = Result<Bytes, std::io::Error>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        Pin::new(&mut this.inner).poll_next(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requested_name_is_sanitised_and_the_extension_is_appended() {
        assert_eq!(response_name(Some("report"), "out.pdf"), "report.pdf");
        assert_eq!(
            response_name(Some("report.pdf"), "out.pdf"),
            "report.pdf.pdf"
        );
        assert_eq!(response_name(Some("../a/b:c"), "x.pdf"), "_a_b_c.pdf");
        assert_eq!(response_name(None, "out.pdf"), "out.pdf");
    }

    #[test]
    fn disposition_carries_utf8_when_needed() {
        assert_eq!(disposition("a.pdf"), "attachment; filename=\"a.pdf\"");
        assert!(disposition("résumé.pdf").contains("filename*=UTF-8''r%C3%A9sum%C3%A9.pdf"));
        assert!(disposition("résumé.pdf").starts_with("attachment; filename=\"r_sum_.pdf\""));
    }

    #[tokio::test]
    async fn several_outputs_become_one_archive_whose_entries_keep_their_names() {
        let temp = Arc::new(TempDir::new().unwrap());
        let mut outputs = Vec::new();
        for (name, content) in [
            ("a_0.pdf", b"one".as_slice()),
            ("a_1.pdf", b"two".as_slice()),
        ] {
            let path = temp.path().join(name);
            std::fs::write(&path, content).unwrap();
            outputs.push(Output::new(name, path));
        }
        let response = respond(outputs, Some("result"), temp).await.unwrap();
        assert_eq!(response.headers()[header::CONTENT_TYPE], "application/zip");
        assert_eq!(
            response.headers()[header::CONTENT_DISPOSITION],
            "attachment; filename=\"result.zip\""
        );
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
        let mut names = (0..archive.len())
            .map(|i| archive.by_index(i).unwrap().name().unwrap().into_owned())
            .collect::<Vec<_>>();
        names.sort();
        assert_eq!(names, vec!["a_0.pdf", "a_1.pdf"]);
    }

    #[tokio::test]
    async fn a_single_output_keeps_its_own_content_type() {
        let temp = Arc::new(TempDir::new().unwrap());
        let path = temp.path().join("a.pdf");
        std::fs::write(&path, b"%PDF-1.7").unwrap();
        let response = respond(vec![Output::new("a.pdf", path)], None, temp)
            .await
            .unwrap();
        assert_eq!(response.headers()[header::CONTENT_TYPE], "application/pdf");
        assert_eq!(response.headers()[header::CONTENT_LENGTH], "8");
    }
}
