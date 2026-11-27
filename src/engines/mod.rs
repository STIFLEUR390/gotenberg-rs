//! Conversion engines.
//!
//! One engine exists today: LibreOffice, as an optional subprocess. The PDF engine and the
//! Obscura renderer are not written, so their routes keep answering `501` — with a typed
//! document, never by pretending.

pub mod libreoffice;

use std::path::PathBuf;

use crate::{
    api::{output::Output, queue::Queue, request::Job},
    config::Config,
    error::Error,
};

#[derive(Debug)]
pub struct Engines {
    pub libreoffice: Option<libreoffice::LibreOffice>,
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
        Self { libreoffice }
    }

    pub fn libreoffice_status(&self) -> &'static str {
        if self.libreoffice.is_some() {
            "ready"
        } else {
            "absent"
        }
    }

    pub async fn convert(&self, job: &Job, config: &Config) -> Result<Vec<Output>, Error> {
        match job.route.path {
            "/forms/libreoffice/convert" => match &self.libreoffice {
                Some(engine) => engine.convert(job, config).await,
                None => Err(Error::NotFound(
                    "LibreOffice is not available on this server: install it or pass \
                     --libreoffice-bin, as with a Gotenberg image variant without LibreOffice"
                        .into(),
                )),
            },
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
        assert_eq!(engines.libreoffice_status(), "absent");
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
        assert_eq!(engines.libreoffice_status(), "ready");
    }
}
