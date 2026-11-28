//! Office OOXML → PDF, in-process, through `office2pdf` (Typst).
//!
//! Built in, not optional: the `scratch` image has no LibreOffice (~500 MB, above the 200 MB
//! image budget), so without this engine the Office route would have no conversion at all.
//! When `soffice` is configured it wins, because it covers ODF and legacy formats and keeps a
//! closer fidelity; this engine is the fallback that always works.
//!
//! Formats: `.docx`, `.xlsx`, `.pptx` only. Anything else answers `501` naming LibreOffice,
//! rather than pretending.

use std::path::PathBuf;

use crate::{
    api::{
        output::Output,
        queue::Queue,
        request::{Job, Upload},
    },
    config::Config,
    error::Error,
};

#[derive(Debug)]
pub struct Office {
    queue: Queue,
}

impl Office {
    pub fn new(capacity: usize) -> Self {
        Self {
            queue: Queue::new("office", capacity),
        }
    }

    pub async fn convert(&self, job: &Job, config: &Config) -> Result<Vec<Output>, Error> {
        super::reject_unsupported(job)?;
        let _slot = self.queue.acquire()?;

        let mut outputs = Vec::with_capacity(job.uploads.len());
        for (index, upload) in job.uploads.iter().enumerate() {
            let format = format_of(upload)?;
            let pdf = convert_one(upload, format, job, index, config).await?;
            outputs.push(Output::new(format!("{}.pdf", upload.filename), pdf));
        }
        if outputs.is_empty() {
            return Err(Error::BadRequest(
                "Invalid form data: form field 'files' is required".into(),
            ));
        }
        Ok(outputs)
    }
}

fn format_of(upload: &Upload) -> Result<office2pdf::config::Format, Error> {
    let extension = std::path::Path::new(&upload.filename)
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default();
    office2pdf::config::Format::from_extension(extension).ok_or_else(|| {
        Error::Unimplemented(format!(
            "'{}' is not an OOXML document office2pdf can render (docx, xlsx, pptx). ODF and \
             legacy formats need LibreOffice: install it and pass --libreoffice-bin. No \
             conversion was attempted",
            upload.filename
        ))
    })
}

async fn convert_one(
    upload: &Upload,
    format: office2pdf::config::Format,
    job: &Job,
    index: usize,
    config: &Config,
) -> Result<PathBuf, Error> {
    let source = upload.path.clone();
    let target = job.temp.path().join(format!("office-{index}.pdf"));
    let name = upload.filename.clone();
    let budget = config.api_timeout;

    // Layout and PDF assembly are CPU-bound: they must not run on the async reactor.
    let task_name = name.clone();
    let task = tokio::task::spawn_blocking({
        let target = target.clone();
        move || -> Result<(), Error> {
            let options = office2pdf::config::ConvertOptions::default();
            let result = office2pdf::convert_bytes(
                &std::fs::read(&source).map_err(|e| {
                    Error::Internal(format!("cannot read the spooled document: {e}"))
                })?,
                format,
                &options,
            )
            .map_err(|e| {
                Error::BadRequest(format!(
                    "Invalid form data: '{task_name}' could not be converted ({e})"
                ))
            })?;
            // office2pdf hands back the PDF in memory; it lands on disk immediately and the
            // Vec is dropped, so the request does not keep it.
            std::fs::write(&target, &result.pdf)
                .map_err(|e| Error::Internal(format!("cannot spool the PDF: {e}")))?;
            Ok(())
        }
    });

    // shortcut: spawn_blocking cannot be interrupted. The timeout frees the request (503) and
    // the worker finishes in the background; the queue slot is released with it.
    match tokio::time::timeout(budget, task).await {
        Err(_) => {
            return Err(Error::Timeout(format!(
                "office2pdf did not finish '{name}' within {}",
                humantime::format_duration(budget)
            )));
        }
        Ok(joined) => {
            joined.map_err(|e| Error::Internal(format!("the conversion task failed: {e}")))??;
        }
    }
    Ok(target)
}
