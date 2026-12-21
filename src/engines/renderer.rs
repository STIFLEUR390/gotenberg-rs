//! The HTML/URL renderer seam.
//!
//! Obscura is the only implementation. The trait keeps the engine dispatch and `/health`
//! honest without letting the rest of the crate depend on CDP details.

use std::{fmt::Debug, future::Future, pin::Pin};

use tokio_util::sync::CancellationToken;

use crate::{
    api::{output::Output, request::Job},
    config::Config,
    error::Error,
};

pub type RenderFuture<'a> = Pin<Box<dyn Future<Output = Result<Vec<Output>, Error>> + Send + 'a>>;

/// What a renderer can actually do. Used to refuse unsupported fields with a typed `501`
/// rather than letting an option be silently ignored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RenderCapabilities {
    pub pdf: bool,
    pub screenshots: bool,
    pub headers_and_footers: bool,
    pub css_page_size: bool,
    pub tagged_pdf: bool,
    pub bookmarks: bool,
    pub transparent_pdf: bool,
}

/// One HTML/URL renderer. `render` owns the per-request page, context and cleanup.
pub trait HtmlRenderer: Debug + Send + Sync {
    fn name(&self) -> &'static str;
    fn capabilities(&self) -> RenderCapabilities;
    fn render<'a>(
        &'a self,
        job: &'a Job,
        config: &'a Config,
        cancel: CancellationToken,
    ) -> RenderFuture<'a>;
}
