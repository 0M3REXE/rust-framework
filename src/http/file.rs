//! Files from disk as responses: PHP Laravel's `response()->file()` and
//! `response()->download()`.

use std::fmt::Write;
use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::response::{IntoResponse, Response};
use http::{HeaderValue, Method, header};
use tower::ServiceExt;
use tower_http::services::ServeFile;

use super::request::config_of;

/// A file from disk, as a response. Its content type comes from its
/// extension, and it supports conditional and range requests, so browsers
/// can cache it and resume downloads.
///
/// Relative paths are in the application's [base path](crate::config::App::base_path),
/// such as `storage/invoices/1234.pdf`; absolute paths are used as they are.
///
/// ```no_run
/// use laravel::http::File;
///
/// async fn invoice() -> File {
///     File::new("storage/invoices/1234.pdf")             // shown in the browser
/// }
///
/// async fn report() -> File {
///     File::download("storage/reports/q3.pdf").name("Q3 Report.pdf")
/// }
/// ```
///
/// A file that doesn't exist responds with a `404`.
#[derive(Debug, Clone)]
#[must_use = "a file does nothing unless it is returned"]
pub struct File {
    path: PathBuf,
    download: bool,
    name: Option<String>,
}

impl File {
    /// A file to show in the browser, such as an image or a PDF.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            download: false,
            name: None,
        }
    }

    /// A file to download, named after the file unless given a
    /// [`name`](File::name).
    pub fn download(path: impl Into<PathBuf>) -> Self {
        Self {
            download: true,
            ..Self::new(path)
        }
    }

    /// The name the browser gives the file, such as when saving it.
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// Serve the file in response to a request.
    pub(crate) async fn serve(&self, mut request: http::Request<Body>) -> Option<Response> {
        // The route accepted the request's method already, and a file is its
        // response, as for a `POST` that exports one. Conditional and range
        // requests only mean something for `GET`, so the others get the
        // whole file.
        if request.method() != Method::GET && request.method() != Method::HEAD {
            *request.method_mut() = Method::GET;
            for name in [
                header::RANGE,
                header::IF_RANGE,
                header::IF_MATCH,
                header::IF_NONE_MATCH,
                header::IF_MODIFIED_SINCE,
                header::IF_UNMODIFIED_SINCE,
            ] {
                request.headers_mut().remove(name);
            }
        }

        // Relative paths are in the application's base path; absolute ones replace it.
        let path = config_of(request.extensions()).app.base_path.join(&self.path);

        let is_file = tokio::fs::metadata(&path)
            .await
            .is_ok_and(|metadata| metadata.is_file());
        if !is_file {
            return None;
        }

        let response = ServeFile::new(&path)
            .oneshot(request)
            .await
            .unwrap_or_else(|never| match never {});
        let mut response = response.map(Body::new);

        if let Some(disposition) = self.disposition() {
            response.headers_mut().insert(header::CONTENT_DISPOSITION, disposition);
        }

        Some(response)
    }

    fn disposition(&self) -> Option<HeaderValue> {
        let kind = if self.download { "attachment" } else { "inline" };
        let name = match &self.name {
            Some(name) => name.clone(),
            None if self.download => self.path.file_name()?.to_string_lossy().into_owned(),
            None => return None,
        };

        HeaderValue::try_from(content_disposition(kind, &name)).ok()
    }
}

/// A file waiting to be served by the nearest boundary, which has the
/// request it needs for conditional and range requests.
#[derive(Clone)]
pub(crate) struct PendingFile(pub(crate) Arc<File>);

impl IntoResponse for File {
    fn into_response(self) -> Response {
        let mut response = Response::new(Body::empty());
        response.extensions_mut().insert(PendingFile(Arc::new(self)));
        response
    }
}

/// A `Content-Disposition` value, with an ASCII `filename` for every
/// browser and, for other names, an exact `filename*` (RFC 6266).
fn content_disposition(kind: &str, name: &str) -> String {
    let fallback: String = name
        .chars()
        .map(|c| {
            if c.is_ascii() && !c.is_ascii_control() && c != '"' && c != '\\' {
                c
            } else {
                '_'
            }
        })
        .collect();

    let mut value = format!("{kind}; filename=\"{fallback}\"");

    if fallback != name {
        value.push_str("; filename*=UTF-8''");
        for byte in name.bytes() {
            if byte.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&byte) {
                value.push(byte as char);
            } else {
                let _ = write!(value, "%{byte:02X}");
            }
        }
    }

    value
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_names_are_quoted() {
        assert_eq!(
            content_disposition("attachment", "Q3 Report.pdf"),
            r#"attachment; filename="Q3 Report.pdf""#
        );
    }

    #[test]
    fn other_names_get_an_exact_utf8_name_too() {
        assert_eq!(
            content_disposition("attachment", "Résumé \"final\".pdf"),
            r#"attachment; filename="R_sum_ _final_.pdf"; filename*=UTF-8''R%C3%A9sum%C3%A9%20%22final%22.pdf"#
        );
    }

    #[test]
    fn downloads_are_named_after_the_file() {
        let file = File::download("storage/reports/q3.pdf");

        assert_eq!(file.disposition().unwrap(), r#"attachment; filename="q3.pdf""#);
    }

    #[test]
    fn inline_files_without_a_name_have_no_disposition() {
        assert_eq!(File::new("storage/q3.pdf").disposition(), None);
    }
}
