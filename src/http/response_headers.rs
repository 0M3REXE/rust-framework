//! Headers sent with a response: `with_header` and `with_headers`, on every
//! response type of Laravel Omega's, and through [`ResponseExt`] on the rest.

use std::fmt;

use axum::response::IntoResponse;
use http::{HeaderMap, HeaderName, HeaderValue};

use super::Response;

/// A header from anything that converts to one.
///
/// # Panics
///
/// Panics when the name or value isn't a valid header.
#[track_caller]
pub(crate) fn header<K, V>(name: K, value: V) -> (HeaderName, HeaderValue)
where
    K: TryInto<HeaderName>,
    K::Error: fmt::Debug,
    V: TryInto<HeaderValue>,
    V::Error: fmt::Debug,
{
    (
        name.try_into().expect("a valid header name"),
        value.try_into().expect("a valid header value"),
    )
}

/// Send `headers` in `target`, replacing any of the same names it has, as
/// PHP Laravel's `header` does.
pub(crate) fn apply(target: &mut HeaderMap, headers: &HeaderMap) {
    for name in headers.keys() {
        target.remove(name);
    }
    for (name, value) in headers {
        target.append(name, value.clone());
    }
}

/// `with_header` and `with_headers` for a response type with a
/// `header_map(&mut self) -> &mut HeaderMap`, so every one of Laravel
/// Omega's has the same methods, which return the type itself and so
/// chain with its own in any order.
macro_rules! header_methods {
    () => {
        /// Send a header with the response, like PHP Laravel's `header`. It
        /// replaces any of the same name, including one the response would
        /// otherwise have:
        ///
        /// ```
        /// use laravel::view::{View, view};
        ///
        /// async fn report() -> View {
        ///     view("reports.show", ()).with_header("cache-control", "no-store")
        /// }
        /// ```
        ///
        /// # Panics
        ///
        /// Panics when the name or value isn't a valid header.
        #[track_caller]
        pub fn with_header<K, V>(mut self, name: K, value: V) -> Self
        where
            K: TryInto<::http::HeaderName>,
            K::Error: ::std::fmt::Debug,
            V: TryInto<::http::HeaderValue>,
            V::Error: ::std::fmt::Debug,
        {
            let (name, value) = $crate::http::response_headers::header(name, value);
            self.header_map().insert(name, value);
            self
        }

        /// Send several headers with the response, like PHP Laravel's
        /// `withHeaders`: `.with_headers([("x-one", "1"), ("x-two", "2")])`.
        ///
        /// # Panics
        ///
        /// Panics when a name or value isn't a valid header.
        #[track_caller]
        pub fn with_headers<K, V>(mut self, headers: impl IntoIterator<Item = (K, V)>) -> Self
        where
            K: TryInto<::http::HeaderName>,
            K::Error: ::std::fmt::Debug,
            V: TryInto<::http::HeaderValue>,
            V::Error: ::std::fmt::Debug,
        {
            for (name, value) in headers {
                let (name, value) = $crate::http::response_headers::header(name, value);
                self.header_map().insert(name, value);
            }
            self
        }
    };
}

pub(crate) use header_methods;

/// `with_header` and `with_headers` for responses that aren't Laravel
/// Omega's, such as `Json`, strings and tuples: each makes the response a
/// [`Response`], which has the rest of the methods. Laravel Omega's own
/// responses have these methods themselves, returning their own type.
///
/// ```
/// use laravel::http::{Json, ResponseExt};
///
/// async fn status() -> laravel::Response {
///     Json(["ok"]).with_header("cache-control", "no-store")
/// }
/// ```
///
/// It's in [`laravel::prelude`](crate::prelude).
pub trait ResponseExt: IntoResponse + Sized {
    /// Send a header with the response. It replaces any of the same name.
    ///
    /// # Panics
    ///
    /// Panics when the name or value isn't a valid header.
    #[track_caller]
    fn with_header<K, V>(self, name: K, value: V) -> Response
    where
        K: TryInto<HeaderName>,
        K::Error: fmt::Debug,
        V: TryInto<HeaderValue>,
        V::Error: fmt::Debug,
    {
        Response::new(self).with_header(name, value)
    }

    /// Send several headers with the response.
    ///
    /// # Panics
    ///
    /// Panics when a name or value isn't a valid header.
    #[track_caller]
    fn with_headers<K, V>(self, headers: impl IntoIterator<Item = (K, V)>) -> Response
    where
        K: TryInto<HeaderName>,
        K::Error: fmt::Debug,
        V: TryInto<HeaderValue>,
        V::Error: fmt::Debug,
    {
        Response::new(self).with_headers(headers)
    }
}

impl<T: IntoResponse> ResponseExt for T {}
