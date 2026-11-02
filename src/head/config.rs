use std::collections::HashMap;

use http::StatusCode;

use super::Head;
use crate::http::IntoStatusCode;

/// The application's head layers, configured with
/// [`ApplicationBuilder::with_head`](crate::foundation::ApplicationBuilder::with_head) and a
/// package's [`Registrar::head`](crate::container::Registrar::head).
///
/// Each call merges into what earlier calls set, so packages set defaults first and the
/// application's settings win.
#[derive(Debug, Default)]
pub struct HeadConfig {
    pub(super) defaults: Head,
    errors: Head,
    statuses: HashMap<StatusCode, Head>,
}

impl HeadConfig {
    /// Merge into the defaults, the lowest layer, under every route and page.
    ///
    /// The defaults' title renders as written. A title from any other layer gets the title prefix
    /// and suffix. The defaults' Open Graph images, videos and audio files only show on pages
    /// with none of that kind of their own.
    pub fn defaults(&mut self, head: Head) -> &mut Self {
        self.defaults = std::mem::take(&mut self.defaults).overlay(head);
        self
    }

    /// Merge into the metadata of every error page. It wins over route and page metadata.
    pub fn errors(&mut self, head: Head) -> &mut Self {
        self.errors = std::mem::take(&mut self.errors).overlay(head);
        self
    }

    /// Merge into the metadata of one error status, as a number or a [`StatusCode`]. It wins over
    /// [`errors`](Self::errors).
    ///
    /// # Panics
    ///
    /// Panics when the number isn't a status code.
    #[track_caller]
    pub fn error(&mut self, status: impl IntoStatusCode, head: Head) -> &mut Self {
        let status = status.into_status_code();
        let layer = self.statuses.remove(&status).unwrap_or_default().overlay(head);
        self.statuses.insert(status, layer);
        self
    }

    /// An error page's layer: the status reason as the title, then every error's metadata, then
    /// the status's own.
    pub(crate) fn error_layer(&self, status: StatusCode) -> Head {
        let reason = status
            .canonical_reason()
            .map_or_else(Head::new, |reason| Head::new().title(reason));
        let layer = reason.overlay(self.errors.clone());

        match self.statuses.get(&status) {
            Some(head) => layer.overlay(head.clone()),
            None => layer,
        }
    }
}
