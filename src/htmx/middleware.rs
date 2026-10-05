//! The `web` group's htmx middleware.

use axum::body::Body;
use http::{HeaderValue, StatusCode, header};

use super::{Htmx, headers, vary};
use crate::context::Context;
use crate::error::Result;
use crate::http::middleware::{Middleware, Next};
use crate::http::{Request, Response};

/// Answers htmx requests as htmx expects, in the `web` group by default:
///
/// - **Redirects become `HX-Redirect`.** The browser follows a redirect
///   before htmx sees it, so after an `hx-post`, htmx would swap the next
///   page into the element that asked. Instead, the browser navigates to
///   it, as it would after a form. Boosted links and forms, and history
///   restores, still follow redirects themselves, since they swap whole
///   pages.
/// - **Responses say what they vary on.** A handler that reads
///   [`Htmx`] answers the same URL in two ways, so the response's `Vary`
///   names the headers it read, keeping caches and the browser's history
///   from showing a fragment as a page.
#[derive(Debug, Clone, Copy, Default)]
pub struct HandleHtmx;

impl Middleware for HandleHtmx {
    async fn handle(&self, request: Request, next: Next) -> Result<Response> {
        let htmx = Htmx::from_headers(request.headers());
        let mut response = next.run(request).await;
        let mut varies = Context::current().map_or(0, |context| context.htmx_vary());

        if response.status().is_redirection() {
            // Browsers get the redirect, and htmx `HX-Redirect`.
            varies |= vary::REQUEST | vary::BOOSTED | vary::HISTORY_RESTORE;

            if htmx.request
                && !htmx.boosted
                && !htmx.history_restore
                && let Some(location) = response.headers_mut().remove(header::LOCATION)
            {
                *response.status_mut() = StatusCode::OK;
                *response.body_mut() = Body::empty();
                response.headers_mut().insert("hx-redirect", for_htmx(location));
            }
        }

        for (flag, name) in vary::HEADERS {
            if varies & flag != 0 {
                response
                    .headers_mut()
                    .append(header::VARY, HeaderValue::from_static(name));
            }
        }

        Ok(response)
    }
}

/// A `Location` for htmx, which reads headers as Latin-1: browsers read a
/// `Location` as UTF-8, so it may hold characters beyond ASCII that htmx
/// would garble.
fn for_htmx(location: HeaderValue) -> HeaderValue {
    if location.as_bytes().is_ascii() {
        return location;
    }
    let url = String::from_utf8_lossy(location.as_bytes());
    HeaderValue::from_str(&headers::url(&url)).unwrap_or(location)
}
