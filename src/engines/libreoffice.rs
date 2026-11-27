//! LibreOffice, driven as a subprocess.
//!
//! No LibreOfficeKit, no C++ binding: `soffice --headless --convert-to pdf` with a throwaway
//! user profile per call, a wall-clock budget and `kill_on_drop` so a client disconnect kills
//! the conversion. Absent binary ⇒ the engine is `None` and the route answers `404`.

use std::{
    path::{Path, PathBuf},
    process::Stdio,
};

use tokio::process::Command;

use crate::{
    api::{output::Output, queue::Queue, request::Job},
    config::Config,
    error::Error,
};

/// Documented LibreOffice fields this engine does not implement yet. They are accepted by the
/// route table, so refusing them is on us: `501` naming the field, never a silent ignore.
///
/// Generated from the vendored OpenAPI: every property of `/forms/libreoffice/convert` except
/// `files`, `archives` and `downloadFrom`. The spec has no `merge` field — several documents
/// simply answer a ZIP unless a `merge` stage joins them, and `stages` sits in this list.
const UNSUPPORTED_FIELDS: &[&str] = &[
    "stages",
    "password",
    "locale",
    "paperSize",
    "paperWidth",
    "paperHeight",
    "landscape",
    "nativePages",
    "singlePage",
    "skipEmptyPages",
    "updateIndexes",
    "showTrackedChanges",
    "exportFormFields",
    "allowDuplicateFieldNames",
    "nativeBookmarks",
    "exportBookmarksToPdfDestination",
    "exportPlaceholders",
    "exportNotes",
    "exportNotesInMargin",
    "exportNotesPages",
    "exportOnlyNotesPages",
    "exportHiddenSlides",
    "useTransitionEffects",
    "convertOooTargetToPdfTarget",
    "exportLinksRelativeFsys",
    "addOriginalDocumentAsStream",
    "nativeQuality",
    "nativeLosslessImageCompression",
    "nativeReduceImageResolution",
    "nativeMaxImageResolution",
    "nativeWatermarkText",
    "nativeWatermarkColor",
    "nativeWatermarkFontSize",
    "nativeWatermarkRotation",
    "nativeWatermarkFont",
    "nativeTiledWatermarkText",
    "nativePdfa",
    "nativePdfua",
    "nativeTaggedPdf",
    "initialView",
    "initialPage",
    "magnification",
    "zoom",
    "pageLayout",
    "openBookmarkLevels",
    "resizeWindowToInitialPage",
    "centerWindow",
    "openInFullScreenMode",
    "displayPDFDocumentTitle",
    "hideViewerMenubar",
    "hideViewerToolbar",
    "hideViewerWindowControls",
];

#[derive(Debug)]
pub struct LibreOffice {
    bin: PathBuf,
    queue: Queue,
}

impl LibreOffice {
    pub fn new(bin: PathBuf, capacity: usize) -> Self {
        Self {
            bin,
            queue: Queue::new("libreoffice", capacity),
        }
    }

    pub fn queue(&self) -> &Queue {
        &self.queue
    }

    pub async fn convert(&self, job: &Job, config: &Config) -> Result<Vec<Output>, Error> {
        self.reject_unsupported(job)?;
        let _slot = self.queue.acquire()?;

        let mut outputs = Vec::with_capacity(job.uploads.len());
        for (index, upload) in job.uploads.iter().enumerate() {
            let pdf = self.run(job, upload, index, config).await?;
            // Contract: an Office document named `report.docx` becomes `report.docx.pdf`.
            outputs.push(Output::new(format!("{}.pdf", upload.filename), pdf));
        }
        if outputs.is_empty() {
            return Err(Error::BadRequest(
                "Invalid form data: form field 'files' is required".into(),
            ));
        }
        Ok(outputs)
    }

    fn reject_unsupported(&self, job: &Job) -> Result<(), Error> {
        for field in UNSUPPORTED_FIELDS {
            if job.field(field).is_some() {
                return Err(Error::Unimplemented(format!(
                    "Invalid form data: form field '{field}' is part of the Gotenberg contract but \
                     its LibreOffice option is not implemented yet: no conversion was attempted"
                )));
            }
        }
        Ok(())
    }

    /// Converts one document; returns the produced PDF inside the request's temp directory.
    async fn run(
        &self,
        job: &Job,
        upload: &crate::api::request::Upload,
        index: usize,
        config: &Config,
    ) -> Result<PathBuf, Error> {
        let outdir = job.temp.path().join(format!("lo-out-{index}"));
        let profile = job.temp.path().join(format!("lo-profile-{index}"));
        for dir in [&outdir, &profile] {
            tokio::fs::create_dir_all(dir).await.map_err(|e| {
                Error::Internal(format!("cannot prepare the LibreOffice workspace: {e}"))
            })?;
        }

        let child = Command::new(&self.bin)
            .arg("--headless")
            .arg("--invisible")
            .arg("--norestore")
            .arg("--nologo")
            .arg("--nolockcheck")
            // One throwaway profile per call: no shared lock, no residue in $HOME.
            .arg(format!("-env:UserInstallation={}", file_url(&profile)))
            .arg("--convert-to")
            .arg("pdf")
            .arg("--outdir")
            .arg(&outdir)
            .arg(&upload.path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            // A dropped future (client gone) drops the child, which kills it.
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| Error::Internal(format!("cannot start LibreOffice: {e}")))?;

        let finished = tokio::time::timeout(config.api_timeout, child.wait_with_output())
            .await
            .map_err(|_| {
                Error::Timeout(format!(
                    "LibreOffice did not finish '{}' within {}",
                    upload.filename,
                    humantime::format_duration(config.api_timeout)
                ))
            })?
            .map_err(|e| Error::Internal(format!("LibreOffice could not be waited on: {e}")))?;

        if !finished.status.success() {
            let stderr = String::from_utf8_lossy(&finished.stderr);
            let stderr = stderr.trim();
            let stderr = if stderr.len() > 400 {
                &stderr[..400]
            } else {
                stderr
            };
            return Err(Error::Internal(format!(
                "LibreOffice failed to convert '{}' ({}): {stderr}",
                upload.filename, finished.status
            )));
        }

        let pdf = first_pdf(&outdir).await?.ok_or_else(|| {
            Error::Internal(format!(
                "LibreOffice reported success but produced no PDF for '{}'",
                upload.filename
            ))
        })?;
        Ok(pdf)
    }
}

/// `-env:UserInstallation` takes a `file://` URL, not a path.
fn file_url(path: &Path) -> String {
    let path = path.to_string_lossy();
    let mut encoded = String::with_capacity(path.len());
    for byte in path.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'.' | b'_' | b'~' => {
                encoded.push(byte as char)
            }
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    format!("file://{encoded}")
}

async fn first_pdf(dir: &Path) -> Result<Option<PathBuf>, Error> {
    let mut entries = tokio::fs::read_dir(dir)
        .await
        .map_err(|e| Error::Internal(format!("cannot list the LibreOffice output: {e}")))?;
    while let Some(entry) = entries
        .next_entry()
        .await
        .map_err(|e| Error::Internal(format!("cannot list the LibreOffice output: {e}")))?
    {
        let path = entry.path();
        if path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("pdf"))
        {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_profile_url_is_percent_encoded() {
        assert_eq!(
            file_url(Path::new("/tmp/gotenberg a/lo-profile")),
            "file:///tmp/gotenberg%20a/lo-profile"
        );
    }
}
