//! Conversion engines: Office (LibreOffice or embedded `office2pdf`), PDF (`lopdf`) and
//! the HTML/URL renderer (Obscura over CDP). A route whose engine is absent answers a typed
//! error, never a silent degradation.

pub mod css;
pub mod libreoffice;
pub mod markdown;
pub mod obscura;
pub mod office;
pub mod pdf;
pub mod renderer;

use std::path::PathBuf;

use tokio_util::sync::CancellationToken;

use crate::{
    api::{output::Output, queue::Queue, request::Job},
    config::Config,
    engines::renderer::HtmlRenderer,
    error::Error,
};

/// Documented LibreOffice fields this project does not implement yet. They are accepted by the
/// route table, so refusing them is on us: `501` naming the field, never a silent ignore.
///
/// Generated from the vendored OpenAPI: every property of `/forms/libreoffice/convert` except
/// `files`, `archives` and `downloadFrom`. The spec has no `merge` field — several documents
/// simply answer a ZIP unless a `merge` stage joins them, and `stages` sits in this list.
const UNSUPPORTED_OFFICE_FIELDS: &[&str] = &[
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

fn reject_unsupported(job: &Job) -> Result<(), Error> {
    for field in UNSUPPORTED_OFFICE_FIELDS {
        if job.field(field).is_some() {
            return Err(Error::Unimplemented(format!(
                "Invalid form data: form field '{field}' is part of the Gotenberg contract but \
                 its LibreOffice option is not implemented yet: no conversion was attempted"
            )));
        }
    }
    Ok(())
}

#[derive(Debug)]
pub struct Engines {
    /// Optional, operator provided; wins when present because it covers ODF and legacy formats.
    pub libreoffice: Option<libreoffice::LibreOffice>,
    /// Always built in: the in-process fallback that makes the route work in the scratch image.
    pub office: office::Office,
    /// Obscura when installed and `--renderer obscura`; `None` ⇒ render routes answer 404.
    pub renderer: Option<Box<dyn HtmlRenderer>>,
}

impl Engines {
    /// Locates the engines once, at boot: a binary that appears later is not picked up
    /// behind the operator's back.
    pub fn detect(config: &Config) -> Self {
        let capacity = config.libreoffice_max_queue_size;
        let libreoffice = match find_binary(config.libreoffice_bin.as_deref(), "soffice") {
            Some(bin) => {
                tracing::info!(path = %bin.display(), "LibreOffice found");
                Some(libreoffice::LibreOffice::new(bin, capacity))
            }
            None => {
                tracing::info!(
                    "LibreOffice not found, /forms/libreoffice/* will answer 404 \
                     (set --libreoffice-bin or LIBREOFFICE_BIN)"
                );
                None
            }
        };
        let renderer = if config.renderer == "none" {
            tracing::info!("/forms/chromium/* disabled by --renderer none");
            None
        } else {
            match find_binary(config.renderer_bin.as_deref(), "obscura") {
                Some(bin) => {
                    tracing::info!(path = %bin.display(), "Obscura renderer found");
                    Some(
                        Box::new(obscura::Obscura::new(bin, config.renderer_max_queue_size))
                            as Box<dyn HtmlRenderer>,
                    )
                }
                None => {
                    tracing::info!(
                        "Obscura not found, /forms/chromium/* will answer 404 \
                         (set --renderer-bin or RENDERER_BIN)"
                    );
                    None
                }
            }
        };
        Self {
            libreoffice,
            office: office::Office::new(capacity),
            renderer,
        }
    }

    /// What actually serves `/forms/chromium/*` right now.
    pub fn renderer_status(&self) -> &'static str {
        self.renderer
            .as_ref()
            .map(|renderer| renderer.name())
            .unwrap_or("not-implemented")
    }

    /// What actually serves `/forms/libreoffice/convert` right now.
    pub fn office_status(&self) -> &'static str {
        if self.libreoffice.is_some() {
            "libreoffice"
        } else {
            "office2pdf"
        }
    }

    pub async fn convert(
        &self,
        job: &Job,
        config: &Config,
        cancel: CancellationToken,
    ) -> Result<Vec<Output>, Error> {
        match job.route.path {
            // soffice first when configured: full format support and the closest fidelity.
            // Otherwise the built-in OOXML engine, so a scratch image can still convert.
            "/forms/libreoffice/convert" => match &self.libreoffice {
                Some(engine) => engine.convert(job, config).await,
                None => self.office.convert(job, config).await,
            },
            path if path.starts_with("/forms/chromium/") => match &self.renderer {
                Some(renderer) => renderer.render(job, config, cancel).await,
                None => Err(Error::NotFound(format!(
                    "{path} is not available: the Obscura renderer is disabled or not installed \
                     (--renderer obscura and --renderer-bin or PATH)"
                ))),
            },
            path if path.starts_with("/forms/pdf/") => pdf::convert(job, config).await,
            other => Err(Error::Unimplemented(format!(
                "{other} is part of the Gotenberg 9 contract, but its engine is not implemented \
                 in gotenberg-rs {}: no conversion was attempted",
                env!("CARGO_PKG_VERSION")
            ))),
        }
    }
}

/// An explicit path wins; otherwise the first executable named `name` on `PATH`.
fn find_binary(explicit: Option<&std::path::Path>, name: &str) -> Option<PathBuf> {
    if let Some(path) = explicit {
        if is_executable(path) {
            return Some(path.to_path_buf());
        }
        tracing::warn!(
            path = %path.display(),
            "the configured binary is missing or not executable"
        );
        return None;
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|candidate| is_executable(candidate))
}

fn is_executable(path: &std::path::Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// The queue each engine exposes, for `/debug`.
pub fn queue_summary(engine: &Option<libreoffice::LibreOffice>) -> Option<&Queue> {
    engine.as_ref().map(|engine| engine.queue())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn detection_reports_the_configured_binary() {
        let config = Config::parse_from(["gotenberg-rs", "--libreoffice-bin", "/nonexistent"]);
        let engines = Engines::detect(&config);
        assert_eq!(engines.office_status(), "office2pdf");
    }

    #[test]
    fn detection_finds_the_fake_soffice() {
        let temp = tempfile::TempDir::new().unwrap();
        let bin = temp.path().join("soffice");
        std::fs::write(&bin, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let config =
            Config::parse_from(["gotenberg-rs", "--libreoffice-bin", bin.to_str().unwrap()]);
        let engines = Engines::detect(&config);
        assert_eq!(engines.office_status(), "libreoffice");
    }
}
