//! Method spoofing: HTML forms that `PUT`, `PATCH` or `DELETE`.

use http::Method;

use super::{BodyLimit, Middleware, Next};
use crate::error::Result;
use crate::http::{Request, Response, header};

/// Lets HTML forms, which can only send `GET` and `POST`, send `PUT`,
/// `PATCH` and `DELETE` requests, from a hidden `_method` field:
///
/// ```html
/// <form method="POST" action="/posts/1">
///     <input type="hidden" name="_method" value="DELETE">
/// </form>
/// ```
///
/// JavaScript clients may send the `X-HTTP-Method-Override` header instead.
/// Only `POST` requests are spoofed, and only into those methods, so a
/// spoofed request is still checked for [forgery](super::PreventRequestForgery).
#[derive(Debug, Clone, Copy, Default)]
pub struct SpoofMethods;

impl Middleware for SpoofMethods {
    async fn handle(&self, mut request: Request, next: Next) -> Result<Response> {
        if request.method() == Method::POST
            && let Some(method) = spoofed(&mut request).await?
        {
            *request.method_mut() = method;
        }

        Ok(next.run(request).await)
    }
}

/// The method a `POST` asks for, if it's one that can be spoofed.
async fn spoofed(request: &mut Request) -> Result<Option<Method>> {
    let method = match request.header("x-http-method-override") {
        Some(method) => method.to_owned(),
        None => {
            // Only forms send `_method`, so other bodies aren't read here.
            let is_form = request
                .header(header::CONTENT_TYPE)
                .is_some_and(|content_type| content_type.starts_with("application/x-www-form-urlencoded"));
            if !is_form {
                return Ok(None);
            }

            // This runs before routing, under the global limit, so a body
            // known to be over it is left for the route, which may allow more.
            let limit = request
                .extension::<BodyLimit>()
                .copied()
                .unwrap_or(BodyLimit::DEFAULT)
                .max();
            let length = request
                .header(header::CONTENT_LENGTH)
                .and_then(|length| length.parse::<usize>().ok());
            if let (Some(limit), Some(length)) = (limit, length)
                && length > limit
            {
                return Ok(None);
            }

            request.load_input().await?;
            match request.string("_method") {
                Some(method) => method.to_owned(),
                None => return Ok(None),
            }
        }
    };

    Ok(Method::from_bytes(method.to_ascii_uppercase().as_bytes())
        .ok()
        .filter(|method| matches!(*method, Method::PUT | Method::PATCH | Method::DELETE)))
}
