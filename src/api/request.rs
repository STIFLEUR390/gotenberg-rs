//! `multipart/form-data` parsing: streamed to disk, bounded, and closed on unknown fields.
//!
//! Nothing is buffered in memory beyond one chunk: a 25 MB upload crosses the disk, not
//! the heap. Every part is written under the request's temporary directory, which is
//! removed when the response body is dropped, including on cancellation.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
};

use axum::extract::Multipart;
use tempfile::TempDir;
use tokio::io::AsyncWriteExt;

use crate::{api::routes::RouteSpec, config::Config, error::Error};

/// A file received with the request.
#[derive(Debug)]
pub struct Upload {
    /// Form field that carried it: `files`, `archives`, `downloadFrom`, or a route
    /// specific one such as `image`.
    pub field: String,
    pub filename: String,
    pub path: PathBuf,
    pub size: u64,
}

/// One parsed request: its uploads, its scalar fields, and the owned temp directory.
#[derive(Debug)]
pub struct Job {
    pub route: &'static RouteSpec,
    pub temp: Arc<TempDir>,
    pub uploads: Vec<Upload>,
    pub fields: BTreeMap<String, String>,
}

impl Job {
    pub fn field(&self, name: &str) -> Option<&str> {
        self.fields.get(name).map(String::as_str)
    }

    /// Sort uploads by filename, naturally (`2.pdf` before `10.pdf`).
    ///
    /// Gotenberg sorts alphanumerically always; we follow upload order unless the client
    /// asks, and say which order was applied in `Gotenberg-File-Order-Applied`.
    pub fn apply_file_order(&mut self, requested: Option<&str>) -> &'static str {
        match requested.map(str::trim) {
            Some("alnum") => {
                self.uploads
                    .sort_by(|a, b| natural_cmp(&a.filename, &b.filename));
                "alnum"
            }
            _ => "upload",
        }
    }

    /// Adds a file produced by `downloadFrom`, suffixing the name on a collision.
    pub fn push_download(&mut self, filename: &str, path: PathBuf, size: u64) {
        self.push_input("downloadFrom", filename, path, size);
    }

    /// Adds an input produced by the server (download, archive entry), never overwriting.
    pub fn push_input(&mut self, field: &str, filename: &str, path: PathBuf, size: u64) {
        let filename = self.unique_name(filename);
        self.uploads.push(Upload {
            field: field.into(),
            filename,
            path,
            size,
        });
    }

    /// One name per file: a collision is suffixed, never overwritten.
    pub fn unique_name(&self, filename: &str) -> String {
        unique_name(&self.uploads, filename)
    }
}

/// Parses every part. Files go to `temp`, scalars stay in memory (bounded).
pub async fn parse(
    mut multipart: Multipart,
    route: &'static RouteSpec,
    config: &Config,
    temp: Arc<TempDir>,
) -> Result<Job, Error> {
    let mut uploads = Vec::new();
    let mut fields = BTreeMap::new();
    let mut present = BTreeSet::new();
    // Total bytes read across parts, so a multipart body cannot bypass the limit by
    // splitting itself into small fields.
    let mut total: u64 = 0;

    while let Some(mut field) = multipart.next_field().await.map_err(|e| {
        Error::BadRequest(format!("Invalid form data: malformed multipart body ({e})"))
    })? {
        let name = field.name().unwrap_or_default().to_string();
        if name.is_empty() {
            return Err(Error::BadRequest(
                "Invalid form data: a form field has no name".into(),
            ));
        }
        if !route.accepts(&name) {
            return Err(Error::BadRequest(format!(
                "Invalid form data: form field '{name}' is not allowed"
            )));
        }
        present.insert(name.clone());

        match field.file_name().map(|name| name.to_string()) {
            Some(raw_name) => {
                let filename = safe_filename(&raw_name);
                let (filename, path) = store_file(temp.path(), uploads.len(), &filename);
                let mut file = tokio::fs::File::create(&path)
                    .await
                    .map_err(|e| Error::Internal(format!("cannot spool upload: {e}")))?;
                let mut size = 0u64;
                while let Some(chunk) = field.chunk().await.map_err(|e| {
                    Error::BadRequest(format!(
                        "Invalid form data: field '{name}' is unreadable ({e})"
                    ))
                })? {
                    total += chunk.len() as u64;
                    size += chunk.len() as u64;
                    check_limits(total, size, &name, config)?;
                    file.write_all(&chunk)
                        .await
                        .map_err(|e| Error::Internal(format!("cannot spool upload: {e}")))?;
                }
                file.flush()
                    .await
                    .map_err(|e| Error::Internal(format!("cannot spool upload: {e}")))?;
                uploads.push(Upload {
                    field: name.clone(),
                    filename: unique_name(&uploads, &filename),
                    path,
                    size,
                });
            }
            None => {
                let bytes = field.bytes().await.map_err(|e| {
                    Error::BadRequest(format!(
                        "Invalid form data: field '{name}' is unreadable ({e})"
                    ))
                })?;
                total += bytes.len() as u64;
                check_limits(total, bytes.len() as u64, &name, config)?;
                if bytes.len() as u64 > MAX_SCALAR_FIELD {
                    return Err(Error::TooLarge(format!(
                        "Invalid form data: form field '{name}' is larger than {MAX_SCALAR_FIELD} bytes"
                    )));
                }
                let text = String::from_utf8(bytes.to_vec()).map_err(|_| {
                    Error::BadRequest(format!(
                        "Invalid form data: form field '{name}' is not valid UTF-8"
                    ))
                })?;
                fields.insert(name, text);
            }
        }
    }

    for required in route.required {
        // The contract lists `files` as required, but Gotenberg accepts `archives` and
        // `downloadFrom` in its place: `files` means "at least one input".
        let satisfied = present.contains(*required)
            || (*required == "files"
                && ["archives", "downloadFrom"]
                    .iter()
                    .any(|alternative| present.contains(*alternative)));
        if !satisfied {
            return Err(Error::BadRequest(format!(
                "Invalid form data: form field '{required}' is required"
            )));
        }
    }

    Ok(Job {
        route,
        temp,
        uploads,
        fields,
    })
}

const MAX_SCALAR_FIELD: u64 = 1024 * 1024;

/// `archives` expansion limits (`docs/05` §8): a ZIP bomb is a budget failure, not an OOM.
const MAX_ARCHIVE_ENTRIES: usize = 10_000;
const MAX_EXPANSION_RATIO: u64 = 20;

/// Replaces every `archives` upload by the files it holds.
///
/// One level only: an archive inside an archive is refused rather than recursed into. Entry
/// names are reduced to a base name and suffixed on collision, so a path in the ZIP can never
/// escape the request's temp directory.
pub async fn expand_archives(job: &mut Job, config: &Config) -> Result<(), Error> {
    let uploads = std::mem::take(&mut job.uploads);
    let (archives, others): (Vec<_>, Vec<_>) = uploads
        .into_iter()
        .partition(|upload| upload.field == "archives");
    job.uploads = others;

    for (index, archive) in archives.iter().enumerate() {
        let path = archive.path.clone();
        let temp = job.temp.path().to_path_buf();
        let max_file = config.api_max_file_size;
        let max_total = config.api_body_limit;
        let entries = tokio::task::spawn_blocking(move || {
            read_archive(&path, &temp, index, max_file, max_total)
        })
        .await
        .map_err(|e| Error::Internal(format!("archive expansion failed: {e}")))??;
        for (filename, path, size) in entries {
            job.push_input("archives", &filename, path, size);
        }
    }
    Ok(())
}

fn read_archive(
    archive: &Path,
    temp: &Path,
    index: usize,
    max_file: u64,
    max_total: u64,
) -> Result<Vec<(String, PathBuf, u64)>, Error> {
    let file = std::fs::File::open(archive)
        .map_err(|e| Error::Internal(format!("cannot open the archive: {e}")))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| {
        Error::BadRequest(format!(
            "Invalid form data: form field 'archives' is not a readable ZIP ({e})"
        ))
    })?;
    if zip.len() > MAX_ARCHIVE_ENTRIES {
        return Err(Error::TooLarge(format!(
            "Invalid form data: the archive holds {} entries, more than the limit of \
             {MAX_ARCHIVE_ENTRIES}",
            zip.len()
        )));
    }

    let mut produced = Vec::new();
    let mut total: u64 = 0;
    for entry_index in 0..zip.len() {
        let mut entry = zip.by_index(entry_index).map_err(|e| {
            Error::BadRequest(format!(
                "Invalid form data: the archive cannot be read ({e})"
            ))
        })?;
        if entry.is_dir() {
            continue;
        }
        let entry_name = entry.name().map_err(|e| {
            Error::BadRequest(format!(
                "Invalid form data: the archive holds an invalid name ({e})"
            ))
        })?;
        let filename = safe_filename(&entry_name);
        let size = entry.size();
        if size > max_file {
            return Err(Error::TooLarge(format!(
                "Invalid form data: '{filename}' is larger than the limit of {max_file} bytes"
            )));
        }
        if size
            > entry
                .compressed_size()
                .max(1)
                .saturating_mul(MAX_EXPANSION_RATIO)
        {
            return Err(Error::TooLarge(format!(
                "Invalid form data: '{filename}' expands more than {MAX_EXPANSION_RATIO} times \
                 its compressed size"
            )));
        }
        total = total.saturating_add(size);
        if total > max_total {
            return Err(Error::TooLarge(format!(
                "Invalid form data: the archive expands beyond the limit of {max_total} bytes"
            )));
        }

        let path = temp.join(format!("archive-{index}-{entry_index:04}-{filename}"));
        let mut output = std::fs::File::create(&path)
            .map_err(|e| Error::Internal(format!("cannot spool an archive entry: {e}")))?;
        // The declared size can lie: bound the copy itself, then check what was written.
        let mut bounded = std::io::Read::take(&mut entry, max_file + 1);
        let written = std::io::copy(&mut bounded, &mut output).map_err(|e| {
            Error::BadRequest(format!(
                "Invalid form data: '{filename}' cannot be extracted ({e})"
            ))
        })?;
        if written > max_file {
            return Err(Error::TooLarge(format!(
                "Invalid form data: '{filename}' is larger than the limit of {max_file} bytes"
            )));
        }
        produced.push((filename, path, written));
    }
    Ok(produced)
}

fn check_limits(total: u64, file: u64, name: &str, config: &Config) -> Result<(), Error> {
    if total > config.api_body_limit {
        return Err(Error::TooLarge(format!(
            "the request body is larger than the limit of {} bytes",
            config.api_body_limit
        )));
    }
    if file > config.api_max_file_size {
        return Err(Error::TooLarge(format!(
            "Invalid form data: form field '{name}' is larger than the limit of {} bytes",
            config.api_max_file_size
        )));
    }
    Ok(())
}

/// Keeps the last path component, replaces characters no filesystem accepts.
pub fn safe_filename(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw).trim();
    let cleaned: String = base
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let cleaned = cleaned.trim_matches('.').trim();
    if cleaned.is_empty() {
        "file".to_string()
    } else {
        cleaned.to_string()
    }
}

fn split_extension(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(index) if index > 0 => (&name[..index], &name[index..]),
        _ => (name, ""),
    }
}

/// One name per file: a collision is suffixed, never overwritten.
fn unique_name(uploads: &[Upload], filename: &str) -> String {
    if uploads.iter().all(|u| u.filename != filename) {
        return filename.to_string();
    }
    let (stem, ext) = split_extension(filename);
    let mut n = 1u32;
    loop {
        let candidate = format!("{stem}-{n}{ext}");
        if uploads.iter().all(|u| u.filename != candidate) {
            return candidate;
        }
        n += 1;
    }
}

fn store_file(dir: &Path, index: usize, filename: &str) -> (String, PathBuf) {
    let path = dir.join(format!("{index:04}-{filename}"));
    (filename.to_string(), path)
}

/// Natural ordering: digits compare as numbers, the rest case-insensitively.
pub fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let mut left = a.chars().peekable();
    let mut right = b.chars().peekable();
    loop {
        match (left.peek().copied(), right.peek().copied()) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, Some(_)) => return std::cmp::Ordering::Less,
            (Some(_), None) => return std::cmp::Ordering::Greater,
            (Some(l), Some(r)) if l.is_ascii_digit() && r.is_ascii_digit() => {
                let l = take_digits(&mut left);
                let r = take_digits(&mut right);
                match l.cmp(&r) {
                    std::cmp::Ordering::Equal => {}
                    other => return other,
                }
            }
            (Some(l), Some(r)) => {
                left.next();
                right.next();
                match l.to_ascii_lowercase().cmp(&r.to_ascii_lowercase()) {
                    std::cmp::Ordering::Equal => {}
                    other => return other,
                }
            }
        }
    }
}

fn take_digits(iter: &mut std::iter::Peekable<std::str::Chars<'_>>) -> u128 {
    let mut value: u128 = 0;
    while let Some(c) = iter.peek().copied().filter(char::is_ascii_digit) {
        iter.next();
        value = value
            .saturating_mul(10)
            .saturating_add(u128::from(c as u8 - b'0'));
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filenames_keep_only_the_last_component() {
        assert_eq!(safe_filename("../../etc/passwd"), "passwd");
        assert_eq!(safe_filename(r"C:\tmp\report.pdf"), "report.pdf");
        assert_eq!(safe_filename("a/b:c*?.pdf"), "b_c__.pdf");
        assert_eq!(safe_filename(".."), "file");
        assert_eq!(safe_filename("   "), "file");
    }

    #[test]
    fn collisions_are_suffixed_never_overwritten() {
        let upload = |filename: &str| Upload {
            field: "files".into(),
            filename: filename.into(),
            path: PathBuf::new(),
            size: 0,
        };
        let uploads = vec![upload("a.pdf"), upload("a-1.pdf")];
        assert_eq!(unique_name(&uploads, "a.pdf"), "a-2.pdf");
        assert_eq!(unique_name(&uploads, "b.pdf"), "b.pdf");
    }

    #[test]
    fn file_order_is_upload_by_default_and_alnum_on_request() {
        let temp = Arc::new(TempDir::new().unwrap());
        let mut job = Job {
            route: crate::api::routes::find("/forms/pdf/merge").unwrap(),
            temp,
            uploads: ["10.pdf", "2.pdf"]
                .into_iter()
                .map(|filename| Upload {
                    field: "files".into(),
                    filename: filename.into(),
                    path: PathBuf::new(),
                    size: 0,
                })
                .collect(),
            fields: BTreeMap::new(),
        };
        assert_eq!(job.apply_file_order(None), "upload");
        assert_eq!(job.uploads[0].filename, "10.pdf");
        assert_eq!(job.apply_file_order(Some("alnum")), "alnum");
        assert_eq!(job.uploads[0].filename, "2.pdf");
        assert_eq!(job.apply_file_order(Some("nonsense")), "upload");
    }

    #[test]
    fn natural_order_sorts_numbers_last() {
        let mut names = vec!["10.pdf", "2.pdf", "a.pdf", "A1.pdf", "a10.pdf", "a2.pdf"];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(
            names,
            vec!["2.pdf", "10.pdf", "a.pdf", "A1.pdf", "a2.pdf", "a10.pdf"]
        );
    }
}
