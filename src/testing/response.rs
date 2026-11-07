use std::fmt::Write;
use std::panic::Location;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

use ::url::Url;
use bytes::Bytes;
use cookie::time::OffsetDateTime;
use http::{HeaderMap, StatusCode, header};
use serde::Serialize;
use serde_json::{Map, Value};

use super::find_error;
use super::json::{Match, descend, difference, pretty, sorted};
use crate::error::Error;
use crate::exceptions::Handled;
use crate::foundation::Application;
use crate::html::escape;
use crate::http::IntoStatusCode;
use crate::routing::{HandlerId, RouteHandler};
use crate::url::RouteParams;
use crate::view::RenderedView;

const SUMMARY_LENGTH: usize = 2000;

/// The application's response to a [`TestRequest`](super::TestRequest), with assertions.
///
/// Each assertion returns the response, so assertions chain. A failing assertion panics with a
/// message that shows the response's status, the start of its body, the error it was rendered
/// for, if any, and the validation errors it left in the session. Assertions borrow the response, so bind it to read its body or send
/// its cookies afterward:
///
/// ```no_run
/// use laravel::testing::MakesHttpRequests;
///
/// # async fn test(app: laravel::Application) {
/// let response = app.post("/cart").form([("item", "1")]).await;
///
/// response.assert_redirect_to("/cart").assert_session_has("cart.0", 1);
///
/// app.get("/cart").with_cookies_from(&response).await.assert_see("1 item");
/// # }
/// ```
///
/// # Panics
///
/// Dropping a response whose body failed part way, as an erroring stream does, panics unless
/// the test asserted the failure with [`assert_body_failed`](Self::assert_body_failed).
#[derive(Debug)]
pub struct TestResponse {
    pub(super) application: Application,
    pub(super) root: String,
    pub(super) path: String,
    pub(super) status: StatusCode,
    pub(super) headers: HeaderMap,
    pub(super) body: Bytes,
    pub(super) failed_body: Option<String>,
    pub(super) asserted_failed_body: AtomicBool,
    pub(super) handled: Option<Handled>,
    pub(super) reports: Vec<Arc<Error>>,
    pub(super) view: Option<RenderedView>,
    pub(super) session: Option<Map<String, Value>>,
    pub(super) earlier_cookies: Vec<cookie::Cookie<'static>>,
    pub(super) received_at: SystemTime,
    pub(super) requested_at: &'static Location<'static>,
    /// The request as it was sent, to [reload](crate::inertia::AssertablePage::reload) an Inertia page.
    #[cfg(feature = "inertia")]
    pub(super) request: super::TestRequest,
}

impl TestResponse {
    /// The status code.
    pub const fn status(&self) -> StatusCode {
        self.status
    }

    /// The headers.
    pub const fn headers(&self) -> &HeaderMap {
        &self.headers
    }

    /// A header's value, or `None` when the header is missing or its value isn't visible ASCII.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|value| value.to_str().ok())
    }

    /// The value the application gave a cookie the response sets, decrypted if it's encrypted,
    /// so you can send it back with [`TestRequest::cookie`](super::TestRequest::cookie). `None`
    /// when the response doesn't set the cookie.
    ///
    /// ```no_run
    /// # use laravel::testing::MakesHttpRequests;
    /// # async fn test(app: laravel::Application) {
    /// let theme = app.post("/theme").await.cookie("theme").unwrap();
    ///
    /// app.get("/").cookie("theme", &theme).await.assert_see(&theme);
    /// # }
    /// ```
    pub fn cookie(&self, name: &str) -> Option<String> {
        self.set_cookies()
            .find(|cookie| cookie.name() == name)
            .map(|cookie| self.plaintext(&cookie))
    }

    pub(super) fn set_cookies(&self) -> impl Iterator<Item = cookie::Cookie<'static>> {
        self.headers
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(crate::cookie::parse_set_cookie)
    }

    pub(super) fn cookies_on_the_way(&self) -> impl Iterator<Item = cookie::Cookie<'static>> {
        self.earlier_cookies.iter().cloned().chain(self.set_cookies())
    }

    pub(super) fn removes(&self, cookie: &cookie::Cookie<'_>) -> bool {
        self.expired_by(cookie, self.received_at)
    }

    pub(super) fn has_expired(&self, cookie: &cookie::Cookie<'_>) -> bool {
        self.expired_by(cookie, self.application.clock().now())
    }

    fn expired_by(&self, cookie: &cookie::Cookie<'_>, time: SystemTime) -> bool {
        let expires = match cookie.max_age() {
            Some(age) if !age.is_positive() => return true,
            Some(age) => Some(OffsetDateTime::from(self.received_at).saturating_add(age)),
            None => cookie.expires_datetime(),
        };

        expires.is_some_and(|expires| expires < OffsetDateTime::from(time))
    }

    /// Assert the value of a cookie the response sets, as the application
    /// gave it, decrypted if it's encrypted.
    ///
    /// ```no_run
    /// # use laravel::testing::MakesHttpRequests;
    /// # async fn test(app: laravel::Application) {
    /// app.post("/theme").await.assert_cookie("theme", "dark");
    /// # }
    /// ```
    ///
    /// # Panics
    ///
    /// Panics when the assertion fails.
    #[track_caller]
    pub fn assert_cookie(&self, name: &str, expected: &str) -> &Self {
        let cookie = self.set_cookies().find(|cookie| cookie.name() == name);
        let actual = cookie
            .as_ref()
            .filter(|cookie| !self.removes(cookie))
            .map(|cookie| self.plaintext(cookie));

        if actual.as_deref() != Some(expected) {
            let problem = match (&cookie, actual) {
                (None, _) => "the response doesn't set it".to_owned(),
                (Some(_), None) => "the response removes it".to_owned(),
                (Some(_), Some(actual)) => format!("it's `{actual}`"),
            };
            panic!(
                "expected the `{name}` cookie to be `{expected}`, but {problem}\n\n{}",
                self.summary()
            );
        }
        self
    }

    /// Assert that the response removes a cookie, as
    /// [`Response::without_cookie`](crate::http::Response::without_cookie) does.
    ///
    /// # Panics
    ///
    /// Panics when the assertion fails.
    #[track_caller]
    pub fn assert_cookie_expired(&self, name: &str) -> &Self {
        let cookie = self.set_cookies().find(|cookie| cookie.name() == name);
        assert!(
            cookie.as_ref().is_some_and(|cookie| self.removes(cookie)),
            "expected the response to remove the `{name}` cookie, but {}\n\n{}",
            if cookie.is_some() {
                "it sets it"
            } else {
                "it doesn't set it"
            },
            self.summary()
        );
        self
    }

    fn plaintext(&self, cookie: &cookie::Cookie<'_>) -> String {
        let decrypted = self
            .application
            .encrypter()
            .ok()
            .and_then(|encrypter| crate::cookie::decrypt_value(cookie.name(), cookie.value(), encrypter));

        decrypted.unwrap_or_else(|| cookie.value().to_owned())
    }

    /// The body, as text, with invalid UTF-8 replaced by `�`.
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// The body, as JSON.
    ///
    /// # Panics
    ///
    /// Panics when the body isn't JSON.
    #[track_caller]
    pub fn json(&self) -> Value {
        match serde_json::from_slice(&self.body) {
            Ok(json) => json,
            Err(error) => panic!("expected a JSON response ({error})\n\n{}", self.summary()),
        }
    }

    /// Assert the status code, as a number or a [`StatusCode`].
    ///
    /// # Panics
    ///
    /// Panics when the assertion fails, or the number isn't a status code.
    #[track_caller]
    pub fn assert_status(&self, expected: impl IntoStatusCode) -> &Self {
        let expected = expected.into_status_code();

        assert!(
            self.status == expected,
            "expected status {expected}, got {}\n\n{}",
            self.status,
            self.summary()
        );
        self
    }

    /// Assert a `200 OK`.
    ///
    /// # Panics
    ///
    /// Panics when the assertion fails.
    #[track_caller]
    pub fn assert_ok(&self) -> &Self {
        self.assert_status(200)
    }

    /// Assert a `201 Created`.
    ///
    /// # Panics
    ///
    /// Panics when the assertion fails.
    #[track_caller]
    pub fn assert_created(&self) -> &Self {
        self.assert_status(201)
    }

    /// Assert a `204 No Content`.
    ///
    /// # Panics
    ///
    /// Panics when the assertion fails.
    #[track_caller]
    pub fn assert_no_content(&self) -> &Self {
        self.assert_status(204)
    }

    /// Assert a `401 Unauthorized`.
    ///
    /// # Panics
    ///
    /// Panics when the assertion fails.
    #[track_caller]
    pub fn assert_unauthorized(&self) -> &Self {
        self.assert_status(401)
    }

    /// Assert a `403 Forbidden`.
    ///
    /// # Panics
    ///
    /// Panics when the assertion fails.
    #[track_caller]
    pub fn assert_forbidden(&self) -> &Self {
        self.assert_status(403)
    }

    /// Assert a `404 Not Found`.
    ///
    /// # Panics
    ///
    /// Panics when the assertion fails.
    #[track_caller]
    pub fn assert_not_found(&self) -> &Self {
        self.assert_status(404)
    }

    /// Assert a `405 Method Not Allowed`.
    ///
    /// # Panics
    ///
    /// Panics when the assertion fails.
    #[track_caller]
    pub fn assert_method_not_allowed(&self) -> &Self {
        self.assert_status(405)
    }

    /// Assert a `422 Unprocessable Content`.
    ///
    /// # Panics
    ///
    /// Panics when the assertion fails.
    #[track_caller]
    pub fn assert_unprocessable(&self) -> &Self {
        self.assert_status(422)
    }

    /// Assert a `500 Internal Server Error`.
    ///
    /// # Panics
    ///
    /// Panics when the assertion fails.
    #[track_caller]
    pub fn assert_server_error(&self) -> &Self {
        self.assert_status(500)
    }

    /// Assert a redirect, meaning a `3xx` status with a `location` header.
    ///
    /// # Panics
    ///
    /// Panics when the assertion fails.
    #[track_caller]
    pub fn assert_redirect(&self) -> &Self {
        assert!(
            self.status.is_redirection() && self.header("location").is_some(),
            "expected a redirect, got {}\n\n{}",
            self.status,
            self.summary()
        );
        self
    }

    /// Assert a redirect to the given path or URL. A path resolves against the
    /// request's own scheme and host, as the application saw them, so a
    /// redirect elsewhere doesn't match it. URLs match however they're
    /// written, so a redirect to `http://localhost` is a redirect to `/`.
    ///
    /// # Panics
    ///
    /// Panics when the assertion fails.
    #[track_caller]
    pub fn assert_redirect_to(&self, expected: &str) -> &Self {
        self.assert_redirect();

        let expected_url = self.root_url().and_then(|root| root.join(expected).ok());
        let location = self.location();
        assert!(
            expected_url.is_some() && location == expected_url,
            "expected a redirect to {}, but it redirects to {}\n\n{}",
            expected_url.as_ref().map_or(expected, Url::as_str),
            location
                .as_ref()
                .map_or_else(|| self.header("location").unwrap_or_default(), Url::as_str),
            self.summary()
        );
        self
    }

    /// Assert a redirect to the URL of the route a handler handles, filled in with `parameters`.
    /// The URLs compare as in [`assert_redirect_to`](Self::assert_redirect_to).
    ///
    /// # Panics
    ///
    /// Panics when the assertion fails, or the route's URL can't be built, such as when the
    /// handler doesn't handle exactly one route.
    #[track_caller]
    pub fn assert_redirect_to_route<H, T>(&self, handler: H, parameters: impl RouteParams) -> &Self
    where
        H: RouteHandler<T>,
    {
        let routes = self.application.routes();
        let expected = match routes.destination(HandlerId::of(handler), parameters.into_params(), &self.root) {
            Ok(destination) => destination.url(),
            Err(error) => panic!("{error}"),
        };

        self.assert_redirect_to(&expected)
    }

    pub(super) fn root_url(&self) -> Option<Url> {
        Url::parse(&self.root).ok()
    }

    pub(super) fn location(&self) -> Option<Url> {
        let page = self.root_url()?.join(&self.path).ok()?;

        page.join(self.header("location")?).ok()
    }

    /// Assert a header's value.
    ///
    /// # Panics
    ///
    /// Panics when the assertion fails.
    #[track_caller]
    pub fn assert_header(&self, name: &str, expected: &str) -> &Self {
        let actual = self.header(name);
        assert!(
            actual == Some(expected),
            "expected the `{name}` header to be `{expected}`, but it's {}\n\n{}",
            actual.map_or_else(|| "missing".to_owned(), |actual| format!("`{actual}`")),
            self.summary()
        );
        self
    }

    /// Assert that a header is missing.
    ///
    /// # Panics
    ///
    /// Panics when the assertion fails.
    #[track_caller]
    pub fn assert_header_missing(&self, name: &str) -> &Self {
        if let Some(actual) = self.header(name) {
            panic!("expected no `{name}` header, but it's `{actual}`\n\n{}", self.summary());
        }
        self
    }

    /// Assert that the body contains the text, either escaped for HTML, as a
    /// view prints a value, or as written, as in a template's own text. For
    /// example, `assert_see("O'Reilly")` matches both `O&#039;Reilly` and `O'Reilly`. Use
    /// [`assert_see_html`](Self::assert_see_html) to match markup exactly.
    ///
    /// # Panics
    ///
    /// Panics when the assertion fails.
    #[track_caller]
    pub fn assert_see(&self, text: &str) -> &Self {
        assert!(
            find(&self.text(), text).is_some(),
            "expected the response to contain `{text}`\n\n{}",
            self.summary()
        );
        self
    }

    /// Assert that the body contains the markup, exactly as written.
    ///
    /// # Panics
    ///
    /// Panics when the assertion fails.
    #[track_caller]
    pub fn assert_see_html(&self, markup: &str) -> &Self {
        assert!(
            self.text().contains(markup),
            "expected the response to contain `{markup}`\n\n{}",
            self.summary()
        );
        self
    }

    /// Assert that the body contains the texts in the given order, such as
    /// a list sorted by date. Each text matches escaped or as written, as with
    /// [`assert_see`](Self::assert_see).
    ///
    /// # Panics
    ///
    /// Panics when the assertion fails.
    #[track_caller]
    pub fn assert_see_in_order(&self, texts: &[&str]) -> &Self {
        let body = self.text();
        let mut rest = body.as_str();
        for text in texts {
            let Some((position, length)) = find(rest, text) else {
                panic!(
                    "expected the response to contain {texts:?} in order, but not `{text}` after those before it\n\n{}",
                    self.summary()
                );
            };
            rest = &rest[position + length..];
        }
        self
    }

    /// Assert that the body doesn't contain the text, either escaped for HTML or
    /// as written, as with [`assert_see`](Self::assert_see).
    ///
    /// # Panics
    ///
    /// Panics when the assertion fails.
    #[track_caller]
    pub fn assert_dont_see(&self, text: &str) -> &Self {
        assert!(
            find(&self.text(), text).is_none(),
            "expected the response not to contain `{text}`\n\n{}",
            self.summary()
        );
        self
    }

    /// Assert that the body doesn't contain the markup, exactly as written.
    ///
    /// # Panics
    ///
    /// Panics when the assertion fails.
    #[track_caller]
    pub fn assert_dont_see_html(&self, markup: &str) -> &Self {
        assert!(
            !self.text().contains(markup),
            "expected the response not to contain `{markup}`\n\n{}",
            self.summary()
        );
        self
    }

    /// Assert that the JSON body contains the given JSON. Objects may have
    /// keys the expected JSON doesn't mention. Lists match item by item from the
    /// first, so they may have more items after the given ones.
    ///
    /// ```no_run
    /// # use laravel::testing::MakesHttpRequests;
    /// # async fn test(app: laravel::Application) {
    /// // The first users are Taylor and Abigail, in that order, with any other fields...
    /// app.get("/api/users")
    ///     .await
    ///     .assert_json(serde_json::json!({ "data": [{ "name": "Taylor" }, { "name": "Abigail" }] }));
    /// # }
    /// ```
    ///
    /// # Panics
    ///
    /// Panics when the assertion fails, or the body isn't JSON.
    #[track_caller]
    pub fn assert_json(&self, expected: impl Serialize) -> &Self {
        self.assert_json_matches(expected, Match::Contains)
    }

    /// Assert that the JSON body is exactly the given JSON, with no other keys or
    /// items, and with lists in the same order. Objects' keys may be in any order.
    ///
    /// # Panics
    ///
    /// Panics when the assertion fails, or the body isn't JSON.
    #[track_caller]
    pub fn assert_exact_json(&self, expected: impl Serialize) -> &Self {
        self.assert_json_matches(expected, Match::Exact)
    }

    /// Assert that the JSON body is the given JSON, with lists in any order and
    /// no other keys or items.
    ///
    /// # Panics
    ///
    /// Panics when the assertion fails, or the body isn't JSON.
    #[track_caller]
    pub fn assert_similar_json(&self, expected: impl Serialize) -> &Self {
        self.assert_json_matches(expected, Match::Similar)
    }

    #[track_caller]
    fn assert_json_matches(&self, expected: impl Serialize, matching: Match) -> &Self {
        let expected = serde_json::to_value(expected).expect("the expected JSON should serialize");
        let (actual, expected) = match matching {
            Match::Similar => (sorted(&self.json()), sorted(&expected)),
            Match::Contains | Match::Exact => (self.json(), expected),
        };

        if let Some(difference) = difference(&actual, &expected, "", matching) {
            panic!(
                "expected the JSON response to {}:\n{}\n\nbut {difference}, in:\n{}\n\n{}",
                matching.wanted(),
                pretty(&expected),
                pretty(&actual),
                self.outline()
            );
        }
        self
    }

    /// Assert how many items the JSON body's top-level array or object has, or, with
    /// [`assert_json_count_at`](Self::assert_json_count_at), the array or object at a path.
    ///
    /// ```no_run
    /// # use laravel::testing::MakesHttpRequests;
    /// # async fn test(app: laravel::Application) {
    /// app.get("/api/users").await.assert_json_count(3);
    /// # }
    /// ```
    ///
    /// # Panics
    ///
    /// Panics when the body isn't JSON, isn't an array or object, or has another number of items.
    #[track_caller]
    pub fn assert_json_count(&self, count: usize) -> &Self {
        self.assert_json_count_at("", count)
    }

    /// Assert how many items the array or object at a dot-notation path of the JSON body has.
    ///
    /// ```no_run
    /// # use laravel::testing::MakesHttpRequests;
    /// # async fn test(app: laravel::Application) {
    /// app.get("/api/users").await.assert_json_count_at("data", 3);
    /// # }
    /// ```
    ///
    /// # Panics
    ///
    /// Panics when the body isn't JSON, or the value at the path is missing, isn't an array or
    /// object, or has another number of items.
    #[track_caller]
    pub fn assert_json_count_at(&self, path: &str, count: usize) -> &Self {
        let actual = self.json();
        let value = descend(&actual, path);
        let length = value.and_then(|value| match value {
            Value::Array(items) => Some(items.len()),
            Value::Object(object) => Some(object.len()),
            _ => None,
        });
        let target = if path.is_empty() {
            "the JSON response".to_owned()
        } else {
            format!("`{path}` of the JSON response")
        };

        assert!(
            length == Some(count),
            "expected {target} to have {count} items, but {}:\n{}\n\n{}",
            match (value, length) {
                (None, _) => "it's missing".to_owned(),
                (Some(value), None) => format!("it's {value}"),
                (Some(_), Some(length)) => format!("it has {length}"),
            },
            pretty(&actual),
            self.outline()
        );
        self
    }

    /// Assert the value at a dot-notation path of the JSON body.
    ///
    /// # Panics
    ///
    /// Panics when the assertion fails, or the body isn't JSON.
    #[track_caller]
    pub fn assert_json_path(&self, path: &str, expected: impl Serialize) -> &Self {
        let expected = serde_json::to_value(expected).expect("the expected JSON should serialize");
        let actual = self.json();
        let value = descend(&actual, path);

        assert!(
            value == Some(&expected),
            "expected `{path}` of the JSON response to be {expected}, but it's {}:\n{}\n\n{}",
            value.map_or_else(|| "missing".to_owned(), ToString::to_string),
            pretty(&actual),
            self.outline()
        );
        self
    }

    /// Assert that the response is an Inertia page, returning it for
    /// assertions on its component and props. When the application has a
    /// `resources/js/pages` directory, asserting the page's
    /// [`component`](crate::inertia::AssertablePage::component) also asserts
    /// that the component has a page file there.
    ///
    /// ```no_run
    /// # use laravel::testing::MakesHttpRequests;
    /// # async fn test(app: laravel::Application) {
    /// app.get("/").await.assert_inertia().component("Welcome").has("name");
    /// # }
    /// ```
    ///
    /// The page can [reload](crate::inertia::AssertablePage::reload) itself
    /// with an Inertia visit. The visit sends this request's headers, cookies,
    /// [user](super::TestRequest::acting_as), and IP address, plus the cookies
    /// that this response set:
    ///
    /// ```no_run
    /// # use laravel::testing::MakesHttpRequests;
    /// # async fn test(app: laravel::Application) {
    /// app.get("/posts/1")
    ///     .await
    ///     .assert_inertia()
    ///     .missing("reviews")
    ///     .reload_only(&["reviews"])
    ///     .await
    ///     .has_count("reviews", 3);
    /// # }
    /// ```
    ///
    /// # Panics
    ///
    /// Panics when the response doesn't contain an Inertia page.
    #[cfg(feature = "inertia")]
    #[track_caller]
    pub fn assert_inertia(&self) -> crate::inertia::AssertablePage {
        assert!(
            self.has_inertia_page(),
            "expected an Inertia page\n\n{}",
            self.summary()
        );

        self.inertia_page()
    }

    #[cfg(feature = "inertia")]
    fn has_inertia_page(&self) -> bool {
        self.header("x-inertia").is_some() || self.text().contains(r#"type="application/json">"#)
    }

    #[cfg(feature = "inertia")]
    #[track_caller]
    fn inertia_page(&self) -> crate::inertia::AssertablePage {
        let client = self.request.after(self);
        let mut page = crate::inertia::AssertablePage::from_body(&self.text());
        let pages = self.application.config().app.base_path.join("resources/js/pages");
        if pages.is_dir() {
            page = page.pages_in(pages);
        }

        page.reloads_with(move |reload| {
            let request = client.clone().reload(&reload);

            async move {
                let response = request.await;
                assert!(
                    response.has_inertia_page(),
                    "expected the reload to respond with an Inertia page\n\n{}\n\nat {}",
                    response.summary(),
                    reload.location()
                );
                response.inertia_page()
            }
        })
    }

    /// Read the response's head for assertions on its tags: the `<head>` of an HTML document, or
    /// the head prop of an Inertia visit's page, so one test covers both.
    ///
    /// ```no_run
    /// # use laravel::testing::MakesHttpRequests;
    /// # async fn test(app: laravel::Application) {
    /// app.get("/posts/1")
    ///     .await
    ///     .assert_head()
    ///     .title("Hello World · Laravel")
    ///     .meta("og:title", "Hello World · Laravel")
    ///     .link("canonical", "http://localhost/posts/1")
    ///     .missing("robots");
    /// # }
    /// ```
    ///
    /// # Panics
    ///
    /// Panics when the response is neither an HTML document nor an Inertia page, or when an Inertia
    /// visit's page has no head prop.
    #[track_caller]
    pub fn assert_head(&self) -> crate::head::AssertableHead {
        #[cfg(feature = "inertia")]
        if self.header("x-inertia").is_some() {
            let name = self.application.head().inertia_prop_name();
            let json = self.json();
            let elements: Option<Vec<&str>> = json["props"][name]
                .as_array()
                .and_then(|elements| elements.iter().map(Value::as_str).collect());
            let Some(elements) = elements else {
                panic!("expected the head in the Inertia prop `{name}`\n\n{}", self.summary());
            };

            return crate::head::AssertableHead::from_markup(&elements.join("\n"));
        }

        match self.header("content-type") {
            Some(content_type) if content_type.starts_with("text/html") => {}
            Some(content_type) => panic!(
                "expected an HTML document or an Inertia page, but the content type is `{content_type}`\n\n{}",
                self.summary()
            ),
            None => panic!(
                "expected an HTML document or an Inertia page, but the response has no content type\n\n{}",
                self.summary()
            ),
        }

        crate::head::AssertableHead::from_markup(&self.text())
    }

    /// Assert that the response is the view with this name.
    ///
    /// # Panics
    ///
    /// Panics when the assertion fails.
    #[track_caller]
    pub fn assert_view_is(&self, name: &str) -> &Self {
        let rendered = self.view.as_ref().map(|view| view.name.as_str());
        assert!(
            rendered == Some(name),
            "expected the view `{name}`, but {}\n\n{}",
            rendered.map_or_else(
                || "the response isn't a view".to_owned(),
                |other| format!("got `{other}`")
            ),
            self.summary()
        );
        self
    }

    /// Assert a value of the view's own data, by dot-notation key, such as `ticket.subject`. It
    /// checks the data given to this view, not what's shared with every view.
    ///
    /// # Panics
    ///
    /// Panics when the assertion fails.
    #[track_caller]
    pub fn assert_view_has(&self, name: &str, expected: impl serde::Serialize) -> &Self {
        let expected = serde_json::to_value(expected).expect("the expected value should serialize");
        let actual = self.view_data(name);
        assert!(
            actual == Some(&expected),
            "expected the view data `{name}` to be {expected}, but it's {}\n\n{}",
            actual.map_or_else(|| "missing".to_owned(), ToString::to_string),
            self.summary()
        );
        self
    }

    /// Assert that the view's own data has no value at this dot-notation key.
    ///
    /// # Panics
    ///
    /// Panics when the assertion fails.
    #[track_caller]
    pub fn assert_view_missing(&self, name: &str) -> &Self {
        assert!(
            self.view_data(name).is_none(),
            "expected the view not to have the data `{name}`\n\n{}",
            self.summary()
        );
        self
    }

    /// Assert that the view rendered only this block, as with
    /// [`View::fragment`](crate::view::View::fragment).
    ///
    /// # Panics
    ///
    /// Panics when the assertion fails.
    #[track_caller]
    pub fn assert_fragment_is(&self, block: &str) -> &Self {
        let fragment = self.view.as_ref().and_then(|view| view.fragment.as_deref());
        assert!(
            fragment == Some(block),
            "expected the fragment `{block}`, but {}\n\n{}",
            fragment.map_or_else(
                || "the whole view rendered".to_owned(),
                |other| format!("got `{other}`")
            ),
            self.summary()
        );
        self
    }

    /// Assert that each field has a validation error, in the JSON body's `errors` or the
    /// session's `default` form. An empty list asserts that some field has one. Field names are
    /// error keys as written, such as `items.0.name`, not patterns. For a
    /// [named form](crate::validation::InvalidInput::for_form), use
    /// [`assert_invalid_in`](Self::assert_invalid_in).
    ///
    /// ```no_run
    /// # use laravel::testing::MakesHttpRequests;
    /// # async fn test(app: laravel::Application) {
    /// app.post("/users")
    ///     .form([("email", "not-an-email")])
    ///     .await
    ///     .assert_invalid(&["email", "name"])
    ///     .assert_valid(&["password_confirmation"]);
    /// # }
    /// ```
    ///
    /// # Panics
    ///
    /// Panics when the response has no errors or a named field has none.
    #[track_caller]
    pub fn assert_invalid(&self, fields: &[&str]) -> &Self {
        let errors = self.validation_errors();
        if errors.is_empty() {
            let hint = self
                .named_form_with_errors()
                .map(|form| format!(", but the `{form}` form has some: use `assert_invalid_in(\"{form}\", ..)`"))
                .unwrap_or_default();
            panic!("expected validation errors{hint}\n\n{}", self.summary());
        }

        self.assert_fields_invalid(&errors, fields, "")
    }

    /// Assert validation errors in the session for the named
    /// [form](crate::validation::InvalidInput::for_form), as with
    /// [`assert_invalid`](Self::assert_invalid).
    ///
    /// ```no_run
    /// # use laravel::testing::MakesHttpRequests;
    /// # async fn test(app: laravel::Application) {
    /// app.post("/login").await.assert_invalid_in("login", &["email"]);
    /// # }
    /// ```
    ///
    /// # Panics
    ///
    /// Panics when the route has no session, the form has no errors, or a named field has none.
    #[track_caller]
    pub fn assert_invalid_in(&self, form: &str, fields: &[&str]) -> &Self {
        self.expect_session();
        let errors = self.form_errors(form);
        let in_form = format!(" in the `{form}` form");
        assert!(
            !errors.is_empty(),
            "expected validation errors{in_form}\n\n{}",
            self.summary()
        );

        self.assert_fields_invalid(&errors, fields, &in_form)
    }

    #[track_caller]
    fn assert_fields_invalid(&self, errors: &Map<String, Value>, fields: &[&str], in_form: &str) -> &Self {
        for field in fields {
            assert!(
                errors.contains_key(*field),
                "expected validation errors for `{field}`{in_form}\n\n{}",
                self.summary()
            );
        }
        self
    }

    /// Assert that each field has a validation error containing its text, in the JSON body or
    /// the session's `default` form. Part of the message is enough.
    ///
    /// ```no_run
    /// # use laravel::testing::MakesHttpRequests;
    /// # async fn test(app: laravel::Application) {
    /// app.post("/users")
    ///     .await
    ///     .assert_invalid_messages(&[("email", "required"), ("password", "at least 8")]);
    /// # }
    /// ```
    ///
    /// # Panics
    ///
    /// Panics when a field has no errors, or none containing its text.
    #[track_caller]
    pub fn assert_invalid_messages(&self, expected: &[(&str, &str)]) -> &Self {
        let errors = self.validation_errors();
        for (field, text) in expected {
            let messages = errors.get(*field).map(Value::as_array);
            let found = messages.flatten().is_some_and(|messages| {
                messages
                    .iter()
                    .filter_map(Value::as_str)
                    .any(|message| message.contains(text))
            });

            assert!(
                found,
                "expected a validation error for `{field}` containing `{text}`\n\n{}",
                self.summary()
            );
        }
        self
    }

    /// Assert that none of the fields has a validation error, in the JSON body or the session's
    /// `default` form. An empty list asserts that no field has one.
    ///
    /// # Panics
    ///
    /// Panics when a checked field has a validation error.
    #[track_caller]
    pub fn assert_valid(&self, fields: &[&str]) -> &Self {
        let errors = self.validation_errors();
        let failed = if fields.is_empty() {
            errors.keys().next().map(String::as_str)
        } else {
            fields.iter().find(|field| errors.contains_key(**field)).copied()
        };
        if let Some(field) = failed {
            panic!("unexpected validation errors for `{field}`\n\n{}", self.summary());
        }
        self
    }

    fn form_errors(&self, form: &str) -> Map<String, Value> {
        self.session("errors")
            .and_then(|forms| forms.get(form))
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default()
    }

    fn named_form_with_errors(&self) -> Option<&str> {
        let forms = self.session("errors")?.as_object()?;

        forms
            .iter()
            .find(|(form, errors)| *form != "default" && errors.as_object().is_some_and(|errors| !errors.is_empty()))
            .map(|(form, _)| form.as_str())
    }

    fn validation_errors(&self) -> Map<String, Value> {
        let mut errors = self.form_errors("default");
        if let Ok(Value::Object(json)) = serde_json::from_slice::<Value>(&self.body)
            && let Some(json) = json.get("errors").and_then(Value::as_object)
        {
            errors.extend(json.clone());
        }
        errors
    }

    /// A session value, by dot-notation key, as the request left the session, including values
    /// it flashed for the next request. `None` when the key is missing or the route has no
    /// session.
    pub fn session(&self, key: &str) -> Option<&Value> {
        let (first, rest) = key.split_once('.').unwrap_or((key, ""));

        descend(self.session.as_ref()?.get(first)?, rest)
    }

    /// Assert a session value, by dot-notation key, as the request left the session. Values
    /// flashed for the next request, such as a redirect's status message, also match.
    ///
    /// # Panics
    ///
    /// Panics when the assertion fails, or the route has no session.
    #[track_caller]
    pub fn assert_session_has(&self, key: &str, expected: impl Serialize) -> &Self {
        self.expect_session();
        let expected = serde_json::to_value(expected).expect("the expected value should serialize");
        let actual = self.session(key);
        assert!(
            actual == Some(&expected),
            "expected the session's `{key}` to be {expected}, but it's {}\n\n{}",
            actual.map_or_else(|| "missing".to_owned(), ToString::to_string),
            self.summary()
        );
        self
    }

    /// Assert that the session has no value for a key, or a null one.
    ///
    /// # Panics
    ///
    /// Panics when the assertion fails, or the route has no session.
    #[track_caller]
    pub fn assert_session_missing(&self, key: &str) -> &Self {
        self.expect_session();
        let actual = self.session(key).filter(|value| !value.is_null());
        assert!(
            actual.is_none(),
            "expected the session to have no `{key}`, but it's {}\n\n{}",
            actual.map_or_else(String::new, ToString::to_string),
            self.summary()
        );
        self
    }

    #[track_caller]
    fn expect_session(&self) {
        assert!(
            self.session.is_some(),
            "the route has no session: only routes in the `web` group start one\n\n{}",
            self.summary()
        );
    }

    /// A value of the view's own data, by dot-notation key, such as `ticket.subject` or
    /// `tickets.0.id`, if the response is a view that received the value.
    pub fn view_data(&self, name: &str) -> Option<&serde_json::Value> {
        let (first, rest) = name.split_once('.').unwrap_or((name, ""));

        descend(self.view.as_ref()?.data.get(first)?, rest)
    }

    /// The error the application handled while responding, if any. This is
    /// the error itself, rather than the page rendered for it.
    ///
    /// ```no_run
    /// # use laravel::testing::MakesHttpRequests;
    /// # async fn test(app: laravel::Application) {
    /// let response = app.post("/checkout").await;
    ///
    /// let message = response.error().map(ToString::to_string);
    /// # }
    /// ```
    pub fn error(&self) -> Option<&Error> {
        self.handled.as_ref().map(|handled| &*handled.error)
    }

    /// Assert that the response was rendered for an error of the given type,
    /// including one wrapped in context or kept as another error's `#[source]`.
    ///
    /// ```no_run
    /// # use laravel::testing::MakesHttpRequests;
    /// # #[derive(Debug)] struct PaymentFailed;
    /// # impl std::fmt::Display for PaymentFailed {
    /// #     fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("The payment failed") }
    /// # }
    /// # impl std::error::Error for PaymentFailed {}
    /// # async fn test(app: laravel::Application) {
    /// app.post("/checkout").await.assert_status(402).assert_error::<PaymentFailed>();
    /// # }
    /// ```
    ///
    /// # Panics
    ///
    /// Panics when the response has no error, or an error of another type.
    #[track_caller]
    pub fn assert_error<E>(&self) -> &Self
    where
        E: std::error::Error + Send + Sync + 'static,
    {
        self.assert_error_where(|_: &E| true)
    }

    /// Assert that the response was rendered for an error of the given type
    /// that passes a check, such as on its fields.
    ///
    /// ```no_run
    /// # use laravel::testing::MakesHttpRequests;
    /// # #[derive(Debug)] struct PaymentFailed { reason: String }
    /// # impl std::fmt::Display for PaymentFailed {
    /// #     fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("The payment failed") }
    /// # }
    /// # impl std::error::Error for PaymentFailed {}
    /// # async fn test(app: laravel::Application) {
    /// app.post("/checkout")
    ///     .await
    ///     .assert_error_where(|error: &PaymentFailed| error.reason == "insufficient funds");
    /// # }
    /// ```
    ///
    /// # Panics
    ///
    /// Panics when the response has no error, an error of another type, or
    /// one that fails the check.
    #[track_caller]
    pub fn assert_error_where<E>(&self, check: impl FnOnce(&E) -> bool) -> &Self
    where
        E: std::error::Error + Send + Sync + 'static,
    {
        let expected = std::any::type_name::<E>();
        let found = self.error().map(find_error::<E>);

        match found {
            None => panic!(
                "expected the response's error to be a `{expected}`, but it has no error\n\n{}",
                self.summary()
            ),
            Some(None) => panic!(
                "expected the response's error to be a `{expected}`\n\n{}",
                self.summary()
            ),
            Some(Some(error)) => assert!(
                check(error),
                "expected the response's `{expected}` to pass the check, but it was {error:?}\n\n{}",
                self.summary()
            ),
        }
        self
    }

    fn reported(&self) -> impl Iterator<Item = &Error> {
        let handled = self.handled.iter().filter(|handled| handled.reported);
        handled
            .map(|handled| &*handled.error)
            .chain(self.reports.iter().map(|error| &**error))
    }

    /// Assert that an error of the given type was reported, meaning logged and
    /// passed to the application's reporters. The error may have failed the
    /// request or been passed to [`report`](crate::report), and may be kept as
    /// another error's `#[source]`, as with [`assert_error`](Self::assert_error).
    ///
    /// # Panics
    ///
    /// Panics when the assertion fails.
    #[track_caller]
    pub fn assert_reported<E: std::error::Error + Send + Sync + 'static>(&self) -> &Self {
        let reported = self.reported().any(|error| find_error::<E>(error).is_some());

        assert!(
            reported,
            "expected a `{}` to be reported, but it wasn't\n\n{}",
            std::any::type_name::<E>(),
            self.summary()
        );
        self
    }

    /// Assert that no error was reported.
    ///
    /// # Panics
    ///
    /// Panics when the assertion fails.
    #[track_caller]
    pub fn assert_nothing_reported(&self) -> &Self {
        assert!(
            self.reported().next().is_none(),
            "expected nothing to be reported\n\n{}",
            self.summary()
        );
        self
    }

    /// Assert that the body failed part way, as an erroring stream does. The
    /// client got the status, the headers and the start of the body, which
    /// [`text`](Self::text) returns, and then a broken response.
    ///
    /// ```no_run
    /// # use laravel::testing::MakesHttpRequests;
    /// # async fn test(app: laravel::Application) {
    /// let response = app.get("/export").await;
    ///
    /// response.assert_ok().assert_body_failed();
    /// assert_eq!(response.text(), "id,name\n");
    /// # }
    /// ```
    ///
    /// Without this assertion, a body that fails part way fails the test.
    ///
    /// # Panics
    ///
    /// Panics when the body didn't fail.
    #[track_caller]
    pub fn assert_body_failed(&self) -> &Self {
        assert!(
            self.failed_body.is_some(),
            "expected the body to fail part way\n\n{}",
            self.summary()
        );
        self.asserted_failed_body.store(true, Ordering::Relaxed);
        self
    }

    pub(super) fn summary(&self) -> String {
        let mut summary = self.status_line();

        let body = self.excerpt();
        if !body.is_empty() {
            summary.push('\n');
            summary.push_str(&body);
        }

        self.diagnose(&mut summary);
        summary
    }

    fn outline(&self) -> String {
        let mut outline = self.status_line();
        self.diagnose(&mut outline);
        outline
    }

    fn status_line(&self) -> String {
        match self.header("location").filter(|_| self.status.is_redirection()) {
            Some(location) => format!("{}, redirecting to {location}", self.status),
            None => self.status.to_string(),
        }
    }

    fn excerpt(&self) -> String {
        let is_html = self
            .header("content-type")
            .is_some_and(|content_type| content_type.starts_with("text/html"));
        // A server error's page, such as the debug page, only renders the error the diagnosis names...
        if is_html && self.status.is_server_error() && self.handled.is_some() {
            return String::new();
        }

        let body = String::from_utf8_lossy(&self.body);
        let body = match body.find("<body") {
            Some(start) if is_html => &body[start..],
            _ => &body,
        };

        if body.len() <= SUMMARY_LENGTH {
            return body.to_owned();
        }

        format!("{}…", &body[..body.floor_char_boundary(SUMMARY_LENGTH)])
    }

    fn diagnose(&self, summary: &mut String) {
        if let Some(error) = &self.failed_body {
            let _ = write!(summary, "\n\nThe body failed part way: {error}");
        }

        if let Some(Handled { error, .. }) = &self.handled {
            let _ = write!(summary, "\n\nThe error: {error} ({})", error.type_name());
            for cause in error.chain().skip(1) {
                let _ = write!(summary, "\n  caused by: {cause}");
            }
        }

        for error in &self.reports {
            let _ = write!(summary, "\n\nReported: {error} ({})", error.type_name());
        }

        if let Some(errors) = self.session("errors").filter(|forms| has_errors(forms)) {
            let _ = write!(summary, "\n\nThe session's validation errors:\n{}", pretty(errors));
        }
    }
}

impl Drop for TestResponse {
    fn drop(&mut self) {
        if let Some(error) = &self.failed_body
            && !*self.asserted_failed_body.get_mut()
            && !std::thread::panicking()
        {
            panic!(
                "the response's body failed: {error}; use `assert_body_failed()` to test a body that fails part way\n\n{}\n\nat {}",
                self.summary(),
                self.requested_at
            );
        }
    }
}

fn has_errors(forms: &Value) -> bool {
    forms.as_object().is_some_and(|forms| {
        forms
            .values()
            .any(|errors| errors.as_object().is_some_and(|errors| !errors.is_empty()))
    })
}

fn find(body: &str, text: &str) -> Option<(usize, usize)> {
    let escaped = escape(text);
    let found = [
        body.find(&escaped).map(|at| (at, escaped.len())),
        body.find(text).map(|at| (at, text.len())),
    ];
    found.into_iter().flatten().min_by_key(|(at, _)| *at)
}
