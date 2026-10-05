//! The `cors` configuration section.

use std::fmt;
use std::time::Duration;

use http::{HeaderName, HeaderValue, Method};

/// Cross-origin resource sharing: which other origins' browsers may call
/// the application, such as a single-page app on another domain calling
/// its API.
///
/// | Field | Default |
/// | --- | --- |
/// | `paths` | `api/*` |
/// | `origins` | any |
/// | `methods` | any |
/// | `headers` | any |
/// | `exposed_headers` | none |
/// | `max_age` | none |
/// | `credentials` | `false` |
///
/// ```
/// use laravel::config::Config;
/// use laravel::config::cors::Allowed;
///
/// fn configure(config: &mut Config) {
///     config.cors.origins = Allowed::only(["https://app.example.com"]);
///     config.cors.credentials = true;
/// }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cors {
    /// The paths that answer cross-origin requests, where `*` is a wildcard.
    pub paths: Vec<String>,
    /// The origins allowed to call the application.
    pub origins: Allowed<HeaderValue>,
    /// The methods they may use.
    pub methods: Allowed<Method>,
    /// The request headers they may send.
    pub headers: Allowed<HeaderName>,
    /// The response headers their JavaScript may read.
    pub exposed_headers: Vec<HeaderName>,
    /// How long browsers may cache the answer to a preflight request.
    pub max_age: Option<Duration>,
    /// Whether requests may carry cookies and credentials.
    pub credentials: bool,
}

impl Default for Cors {
    fn default() -> Self {
        Self {
            paths: vec!["api/*".to_owned()],
            origins: Allowed::Any,
            methods: Allowed::Any,
            headers: Allowed::Any,
            exposed_headers: Vec::new(),
            max_age: None,
            credentials: false,
        }
    }
}

/// What's allowed: anything, or only the given values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Allowed<T> {
    /// Anything. With [`Cors::credentials`], the request's own origin,
    /// method or headers are allowed instead, since browsers refuse a
    /// wildcard alongside credentials.
    Any,
    /// Only these.
    Only(Vec<T>),
}

impl<T> Allowed<T> {
    /// Only these values: `Allowed::only(["https://app.example.com"])`.
    ///
    /// # Panics
    ///
    /// Panics when a value isn't valid, such as a header name with a space.
    /// Config files run when the application starts, so it never panics
    /// while serving.
    #[track_caller]
    pub fn only<I, S>(values: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: TryInto<T> + fmt::Debug + Clone,
        S::Error: fmt::Debug,
    {
        // A loop, not `map`: a panic in a closure reports the closure's
        // location, not the caller's.
        let mut allowed = Vec::new();
        for value in values {
            match value.clone().try_into() {
                Ok(converted) => allowed.push(converted),
                Err(error) => panic!("`{value:?}` isn't allowed in CORS: {error:?}"),
            }
        }
        Self::Only(allowed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_parses_values() {
        assert_eq!(
            Allowed::<Method>::only(["GET", "POST"]),
            Allowed::Only(vec![Method::GET, Method::POST])
        );
    }

    #[test]
    #[should_panic(expected = "isn't allowed in CORS")]
    fn invalid_values_are_mistakes() {
        let _ = Allowed::<HeaderName>::only(["not a header"]);
    }
}
