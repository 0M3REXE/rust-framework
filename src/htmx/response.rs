//! htmx's response headers, as values that go with any response:
//! `(HxTrigger::event("saved"), view(..))`.

use std::sync::Arc;

use axum::response::{IntoResponseParts, ResponseParts};
use serde::Serialize;
use serde_json::{Map, Value};

use super::headers;
use crate::error::{Error, Result};

/// Sets one header on a response. Names are lowercase, as `HeaderName`
/// requires of static ones.
fn set(mut parts: ResponseParts, name: &'static str, value: &str) -> Result<ResponseParts> {
    let value = headers::value(name, value)?;
    parts.headers_mut().insert(name, value);
    Ok(parts)
}

/// A header's JSON values, keeping the first that couldn't be serialized to
/// fail the response with, as views do, rather than send the wrong header.
#[derive(Debug, Clone, Default)]
struct Values {
    map: Map<String, Value>,
    error: Option<Arc<str>>,
}

impl Values {
    fn insert(&mut self, header: &str, name: String, value: impl Serialize) {
        match serde_json::to_value(value) {
            Ok(value) => {
                self.map.insert(name, value);
            }
            Err(error) => {
                self.error.get_or_insert_with(|| {
                    format!("the `{header}` header's `{name}` can't be serialized: {error}").into()
                });
            }
        }
    }

    /// The values, or the error.
    fn into_map(self) -> Result<Map<String, Value>> {
        match self.error {
            Some(error) => Err(Error::msg(500, error.to_string())),
            None => Ok(self.map),
        }
    }
}

/// Navigates the browser to a URL with a full page load: `HX-Redirect`.
///
/// After an htmx request, the `web` group turns any redirect into this, so
/// `Redirect::to(..)` works as it does for forms.
#[derive(Debug, Clone)]
#[must_use = "an htmx header does nothing unless it's part of a response"]
pub struct HxRedirect(String);

impl HxRedirect {
    /// Navigate to the URL.
    pub fn to(url: impl Into<String>) -> Self {
        Self(url.into())
    }
}

impl IntoResponseParts for HxRedirect {
    type Error = Error;

    fn into_response_parts(self, parts: ResponseParts) -> Result<ResponseParts> {
        set(parts, "hx-redirect", &headers::url(&self.0))
    }
}

/// Navigates like a boosted link, without a full page load:
/// `HX-Location`. htmx requests the URL, swaps it in, and pushes it onto
/// the history.
///
/// ```
/// use laravel::htmx::HxLocation;
///
/// let location = HxLocation::to("/tasks").target("#main").swap("outerHTML");
/// ```
#[derive(Debug, Clone)]
#[must_use = "an htmx header does nothing unless it's part of a response"]
pub struct HxLocation {
    path: String,
    options: Values,
}

impl HxLocation {
    /// Load the path.
    pub fn to(path: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            options: Values::default(),
        }
    }

    /// Swap the response into this element, by CSS selector.
    pub fn target(self, selector: impl Into<String>) -> Self {
        self.option("target", selector.into())
    }

    /// Swap the response in this way, such as `outerHTML`.
    pub fn swap(self, swap: impl Into<String>) -> Self {
        self.option("swap", swap.into())
    }

    /// Swap in only this part of the response, by CSS selector.
    pub fn select(self, selector: impl Into<String>) -> Self {
        self.option("select", selector.into())
    }

    /// Send these values with the request.
    pub fn values(self, values: impl Serialize) -> Self {
        self.option("values", values)
    }

    fn option(mut self, name: &str, value: impl Serialize) -> Self {
        self.options.insert("HX-Location", name.to_owned(), value);
        self
    }
}

impl IntoResponseParts for HxLocation {
    type Error = Error;

    fn into_response_parts(self, parts: ResponseParts) -> Result<ResponseParts> {
        let mut location = self.options.into_map()?;
        if location.is_empty() {
            return set(parts, "hx-location", &headers::url(&self.path));
        }

        location.insert("path".to_owned(), Value::String(self.path));
        set(parts, "hx-location", &headers::json(&Value::Object(location)))
    }
}

/// Reloads the whole page: `HX-Refresh`.
#[derive(Debug, Clone, Copy)]
#[must_use = "an htmx header does nothing unless it's part of a response"]
pub struct HxRefresh;

impl IntoResponseParts for HxRefresh {
    type Error = Error;

    fn into_response_parts(self, parts: ResponseParts) -> Result<ResponseParts> {
        set(parts, "hx-refresh", "true")
    }
}

/// Pushes a URL onto the browser's history: `HX-Push-Url`.
#[derive(Debug, Clone)]
#[must_use = "an htmx header does nothing unless it's part of a response"]
pub struct HxPushUrl(String);

impl HxPushUrl {
    /// Push the URL.
    pub fn to(url: impl Into<String>) -> Self {
        Self(url.into())
    }

    /// Don't push a URL, even one the element asks for.
    pub fn prevent() -> Self {
        Self("false".to_owned())
    }
}

impl IntoResponseParts for HxPushUrl {
    type Error = Error;

    fn into_response_parts(self, parts: ResponseParts) -> Result<ResponseParts> {
        set(parts, "hx-push-url", &headers::url(&self.0))
    }
}

/// Replaces the browser's URL, without a new history entry:
/// `HX-Replace-Url`.
#[derive(Debug, Clone)]
#[must_use = "an htmx header does nothing unless it's part of a response"]
pub struct HxReplaceUrl(String);

impl HxReplaceUrl {
    /// Replace the URL with this one.
    pub fn to(url: impl Into<String>) -> Self {
        Self(url.into())
    }

    /// Don't replace the URL, even if the element asks to.
    pub fn prevent() -> Self {
        Self("false".to_owned())
    }
}

impl IntoResponseParts for HxReplaceUrl {
    type Error = Error;

    fn into_response_parts(self, parts: ResponseParts) -> Result<ResponseParts> {
        set(parts, "hx-replace-url", &headers::url(&self.0))
    }
}

/// Swaps the response in another way than the element asked for, such as
/// `outerHTML` or `none`: `HX-Reswap`.
#[derive(Debug, Clone)]
#[must_use = "an htmx header does nothing unless it's part of a response"]
pub struct HxReswap(String);

impl HxReswap {
    /// Swap this way, with any of `hx-swap`'s modifiers.
    pub fn to(swap: impl Into<String>) -> Self {
        Self(swap.into())
    }
}

impl IntoResponseParts for HxReswap {
    type Error = Error;

    fn into_response_parts(self, parts: ResponseParts) -> Result<ResponseParts> {
        set(parts, "hx-reswap", &self.0)
    }
}

/// Swaps the response into another element than the one that asked, by
/// CSS selector: `HX-Retarget`.
#[derive(Debug, Clone)]
#[must_use = "an htmx header does nothing unless it's part of a response"]
pub struct HxRetarget(String);

impl HxRetarget {
    /// Swap into this element.
    pub fn to(selector: impl Into<String>) -> Self {
        Self(selector.into())
    }
}

impl IntoResponseParts for HxRetarget {
    type Error = Error;

    fn into_response_parts(self, parts: ResponseParts) -> Result<ResponseParts> {
        set(parts, "hx-retarget", &self.0)
    }
}

/// Swaps in another part of the response than the element asked for, by
/// CSS selector: `HX-Reselect`.
#[derive(Debug, Clone)]
#[must_use = "an htmx header does nothing unless it's part of a response"]
pub struct HxReselect(String);

impl HxReselect {
    /// Swap in this part.
    pub fn to(selector: impl Into<String>) -> Self {
        Self(selector.into())
    }
}

impl IntoResponseParts for HxReselect {
    type Error = Error;

    fn into_response_parts(self, parts: ResponseParts) -> Result<ResponseParts> {
        set(parts, "hx-reselect", &self.0)
    }
}

/// Triggers events in the browser: `HX-Trigger`, or, after the swap or
/// settle, `HX-Trigger-After-Swap` or `HX-Trigger-After-Settle`.
///
/// ```
/// use laravel::htmx::HxTrigger;
///
/// let trigger = HxTrigger::event("task-saved").and_with("toast", "Saved!").after_settle();
/// ```
#[derive(Debug, Clone)]
#[must_use = "an htmx header does nothing unless it's part of a response"]
pub struct HxTrigger {
    events: Values,
    timing: Timing,
}

/// When the browser triggers the events.
#[derive(Debug, Clone, Copy)]
enum Timing {
    Received,
    AfterSwap,
    AfterSettle,
}

impl HxTrigger {
    fn new() -> Self {
        Self {
            events: Values::default(),
            timing: Timing::Received,
        }
    }

    /// Trigger an event.
    pub fn event(name: impl Into<String>) -> Self {
        Self::new().and(name)
    }

    /// Trigger an event, with its detail.
    pub fn with(name: impl Into<String>, detail: impl Serialize) -> Self {
        Self::new().and_with(name, detail)
    }

    /// Trigger another event.
    pub fn and(mut self, name: impl Into<String>) -> Self {
        self.events.map.insert(name.into(), Value::Null);
        self
    }

    /// Trigger another event, with its detail.
    pub fn and_with(mut self, name: impl Into<String>, detail: impl Serialize) -> Self {
        self.events.insert("HX-Trigger", name.into(), detail);
        self
    }

    /// Trigger the events after the response is swapped in.
    pub fn after_swap(mut self) -> Self {
        self.timing = Timing::AfterSwap;
        self
    }

    /// Trigger the events after the swapped content settles.
    pub fn after_settle(mut self) -> Self {
        self.timing = Timing::AfterSettle;
        self
    }
}

impl IntoResponseParts for HxTrigger {
    type Error = Error;

    fn into_response_parts(self, parts: ResponseParts) -> Result<ResponseParts> {
        let header = match self.timing {
            Timing::Received => "hx-trigger",
            Timing::AfterSwap => "hx-trigger-after-swap",
            Timing::AfterSettle => "hx-trigger-after-settle",
        };
        let events = self.events.into_map()?;

        // Names alone are a list. Any detail, or a name the list can't carry
        // intact, needs the JSON form.
        let listable = events
            .iter()
            .all(|(name, detail)| detail.is_null() && name.is_ascii() && !name.contains(','));
        let value = if listable {
            events.keys().map(String::as_str).collect::<Vec<_>>().join(", ")
        } else {
            headers::json(&Value::Object(events))
        };
        set(parts, header, &value)
    }
}
