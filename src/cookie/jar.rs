//! Request cookies and the response cookie queue.

use std::sync::{Mutex, MutexGuard, PoisonError};

use cookie::time::Duration;
use cookie::{Cookie, SameSite};
use http::{HeaderMap, header};
use indexmap::IndexMap;

use super::EncryptCookies;
use crate::config::Config;
use crate::context::Context;
use crate::crypt::Encrypter;

/// The current request's cookies, and the ones queued to be sent with its
/// response: what the free functions of [`laravel::cookie`](super) use.
#[derive(Debug, Clone)]
pub(crate) struct Cookies(Context);

/// The current request's cookies, for the helper with the given name.
///
/// # Panics
///
/// Panics outside of a request, including in
/// [`Application::scope`](crate::Application::scope).
#[track_caller]
pub(crate) fn cookies(helper: &str) -> Cookies {
    let context = Context::expect(helper);
    assert!(
        context.is_request(),
        "`{helper}` can only be used while handling a request"
    );

    Cookies(context)
}

/// A cookie's value: the queued one, or else the one the browser sent,
/// decrypted with the `web` group. A forgotten cookie has none.
///
/// # Panics
///
/// Panics outside of a request.
#[track_caller]
pub fn get(name: &str) -> Option<String> {
    cookies("laravel::cookie::get()").get(name)
}

/// Whether the cookie has a value.
///
/// # Panics
///
/// Panics outside of a request.
#[track_caller]
pub fn has(name: &str) -> bool {
    cookies("laravel::cookie::has()").has(name)
}

/// Queue a [`Cookie`](super::Cookie) to send with the response, replacing
/// any queued cookie with the same name. A `("name", "value")` pair is a
/// cookie that lasts until the browser closes.
///
/// # Panics
///
/// Panics outside of a request.
#[track_caller]
pub fn queue(cookie: impl Into<super::Cookie>) {
    cookies("laravel::cookie::queue()").queue(Cookie::from(cookie.into()));
}

/// Queue an expired cookie, so the browser removes it.
///
/// # Panics
///
/// Panics outside of a request.
#[track_caller]
pub fn forget(name: &str) {
    cookies("laravel::cookie::forget()").forget(name);
}

/// Whether a cookie with the name is queued.
///
/// # Panics
///
/// Panics outside of a request.
#[track_caller]
pub fn has_queued(name: &str) -> bool {
    cookies("laravel::cookie::has_queued()").has_queued(name)
}

/// Stop a queued cookie from being sent.
///
/// # Panics
///
/// Panics outside of a request.
#[track_caller]
pub fn unqueue(name: &str) {
    cookies("laravel::cookie::unqueue()").unqueue(name);
}

impl Cookies {
    /// A cookie's value: the queued one, or else the one the browser sent
    /// (decrypted, with the `web` group). A forgotten cookie has none.
    pub fn get(&self, name: &str) -> Option<String> {
        // PHP Laravel only reads the request here. Reading the queue too means
        // the rest of the request sees a cookie as the browser will.
        let jar = self.jar();

        match jar.queued.get(name) {
            Some(cookie) if is_removal(cookie) => None,
            Some(cookie) => Some(cookie.value().to_owned()),
            None => jar.received.get(name).cloned(),
        }
    }

    /// Whether the cookie has a value.
    pub fn has(&self, name: &str) -> bool {
        self.get(name).is_some()
    }

    /// Queue a cookie to send with the response, replacing any queued
    /// cookie with the same name. A `(name, value)` pair is a cookie that
    /// lasts until the browser closes.
    pub fn queue<'c>(&self, cookie: impl Into<Cookie<'c>>) {
        let mut cookie = cookie.into().into_owned();
        self.request_jar().defaults.apply(&mut cookie);

        let mut jar = self.jar();
        if jar.sent {
            tracing::warn!(
                cookie = cookie.name(),
                "a cookie was queued after the response was sent"
            );
            return;
        }

        jar.queued.insert(cookie.name().to_owned(), cookie);
    }

    /// Queue an expired cookie, so the browser removes it.
    pub fn forget(&self, name: &str) {
        self.queue(Cookie::build(name.to_owned()).removal());
    }

    /// Whether a cookie with the name is queued.
    pub fn has_queued(&self, name: &str) -> bool {
        self.jar().queued.contains_key(name)
    }

    /// Stop a queued cookie from being sent.
    pub fn unqueue(&self, name: &str) {
        self.jar().queued.shift_remove(name);
    }

    fn jar(&self) -> MutexGuard<'_, State> {
        self.request_jar().state()
    }

    fn request_jar(&self) -> &Jar {
        self.0.cookies().expect("`Cookies` are only created for a request")
    }
}

/// A request's cookie jar, kept in its [`Context`].
#[derive(Debug, Default)]
pub(crate) struct Jar {
    defaults: Defaults,
    state: Mutex<State>,
}

#[derive(Debug, Default)]
struct State {
    received: IndexMap<String, String>,
    queued: IndexMap<String, Cookie<'static>>,
    sent: bool,
    /// How the request's cookies are encrypted, once `EncryptCookies` has seen it.
    encryption: Option<(EncryptCookies, Encrypter)>,
}

impl Jar {
    /// The jar of a request with the given headers.
    pub(crate) fn new(config: &Config, headers: &HeaderMap) -> Self {
        let jar = Self {
            defaults: Defaults::new(config),
            state: Mutex::default(),
        };
        jar.receive(super::parse(headers).map(|cookie| (cookie.name().to_owned(), cookie.value().to_owned())));
        jar
    }

    /// Replace the cookies the browser sent, such as with their decrypted values.
    pub(crate) fn receive(&self, cookies: impl IntoIterator<Item = (String, String)>) {
        self.state().received = cookies.into_iter().collect();
    }

    /// Add the queued cookies to a response, emptying the queue.
    pub(crate) fn send_queued(&self, headers: &mut HeaderMap) {
        for (_, cookie) in self.state().queued.drain(..) {
            match super::to_header(&cookie) {
                Some(value) => {
                    headers.append(header::SET_COOKIE, value);
                }
                None => tracing::error!(cookie = cookie.name(), "a queued cookie isn't a valid header"),
            }
        }
    }

    /// Encrypt the cookies still queued when the jar is closed, as
    /// `EncryptCookies` would have.
    pub(crate) fn encrypt_with(&self, middleware: EncryptCookies, encrypter: Encrypter) {
        self.state().encryption = Some((middleware, encrypter));
    }

    /// Add the queued cookies to the response, encrypted if the request's
    /// cookies are, and stop queueing more.
    pub(crate) fn close(&self, headers: &mut HeaderMap) {
        let mut queued = HeaderMap::new();
        self.send_queued(&mut queued);

        let encryption = {
            let mut state = self.state();
            state.sent = true;
            state.encryption.take()
        };

        // Cookies that can't be encrypted aren't sent: sending them as they
        // are would leak values meant to be encrypted.
        if let Some((middleware, encrypter)) = encryption
            && let Err(error) = middleware.encrypt(&mut queued, &encrypter)
        {
            tracing::error!(%error, "queued cookies that couldn't be encrypted weren't sent");
            return;
        }

        for value in queued.get_all(header::SET_COOKIE) {
            headers.append(header::SET_COOKIE, value.clone());
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The attributes queued cookies get unless they set their own: the
/// session cookie's, as with PHP Laravel's `CookieJar::setDefaultPathAndDomain`.
#[derive(Debug)]
struct Defaults {
    path: String,
    domain: Option<String>,
    secure: bool,
    same_site: SameSite,
}

impl Defaults {
    fn new(config: &Config) -> Self {
        let session = &config.session;

        Self {
            path: session.path.clone(),
            domain: session.domain.clone(),
            secure: session.secure.unwrap_or_else(|| config.app.url.starts_with("https://")),
            same_site: session.same_site.into(),
        }
    }

    fn apply(&self, cookie: &mut Cookie<'static>) {
        if cookie.path().is_none() {
            cookie.set_path(self.path.clone());
        }
        if cookie.domain().is_none()
            && let Some(domain) = &self.domain
        {
            cookie.set_domain(domain.clone());
        }
        if cookie.secure().is_none() {
            cookie.set_secure(self.secure);
        }
        if cookie.http_only().is_none() {
            cookie.set_http_only(true);
        }
        if cookie.same_site().is_none() {
            cookie.set_same_site(self.same_site);
        }
    }
}

impl Default for Defaults {
    fn default() -> Self {
        Self::new(&Config::default())
    }
}

fn is_removal(cookie: &Cookie<'_>) -> bool {
    cookie.max_age() == Some(Duration::ZERO)
}

#[cfg(test)]
mod tests {
    use http::HeaderValue;

    use super::*;
    use crate::context::{RequestState, Shared};

    fn context(cookie_header: &str) -> Context {
        let mut headers = HeaderMap::new();
        headers.insert(header::COOKIE, HeaderValue::try_from(cookie_header).unwrap());
        Context::new(
            Shared::empty(),
            Some(RequestState::new(
                "http://localhost".to_owned(),
                None,
                Jar::new(&Config::default(), &headers),
            )),
        )
    }

    fn set_cookies(context: &Context) -> Vec<String> {
        let mut headers = HeaderMap::new();
        context.cookies().expect("a request's jar").close(&mut headers);

        headers
            .get_all(header::SET_COOKIE)
            .iter()
            .map(|value| value.to_str().unwrap().to_owned())
            .collect()
    }

    #[tokio::test]
    async fn reads_the_cookies_the_browser_sent() {
        let theme = context("theme=dark; lang=en").scope(async { get("theme") }).await;

        assert_eq!(theme.as_deref(), Some("dark"));
    }

    #[tokio::test]
    async fn queued_cookies_replace_the_ones_the_browser_sent() {
        let context = context("theme=dark");
        let theme = context
            .clone()
            .scope(async {
                queue(("theme", "light"));
                get("theme")
            })
            .await;

        assert_eq!(theme.as_deref(), Some("light"));
        assert_eq!(set_cookies(&context), ["theme=light; HttpOnly; SameSite=Lax; Path=/"]);
    }

    #[tokio::test]
    async fn forgotten_cookies_have_no_value() {
        let context = context("theme=dark");
        let has_theme = context
            .clone()
            .scope(async {
                forget("theme");
                has("theme")
            })
            .await;

        assert!(!has_theme);
        assert!(set_cookies(&context)[0].starts_with("theme=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0; Expires="));
    }

    #[tokio::test]
    async fn cookies_keep_their_own_attributes() {
        let context = context("");
        context
            .clone()
            .scope(async {
                queue(
                    crate::cookie::Cookie::new("theme", "dark")
                        .path("/admin")
                        .http_only(false),
                );
            })
            .await;

        assert_eq!(set_cookies(&context), ["theme=dark; SameSite=Lax; Path=/admin"]);
    }

    #[tokio::test]
    async fn cookies_last_for_spans_durations_or_until_a_date() {
        use crate::cookie::Cookie;
        use crate::time::ToSpan;

        let context = context("");
        context
            .clone()
            .scope(async {
                queue(Cookie::new("remember", "1").max_age(30.days()));
                queue(Cookie::new("seen", "1").max_age(std::time::Duration::from_secs(90)));
                queue(Cookie::new("theme", "dark").forever());
                queue(Cookie::new("promo", "1").expires("2030-01-01T00:00:00Z".parse::<jiff::Timestamp>().unwrap()));
            })
            .await;

        let cookies = set_cookies(&context);
        assert!(cookies[0].contains("Max-Age=2592000"), "{cookies:?}");
        assert!(cookies[1].contains("Max-Age=90"), "{cookies:?}");
        assert!(cookies[2].contains("Max-Age=34560000"), "{cookies:?}");
        assert!(
            cookies[3].contains("Expires=Tue, 01 Jan 2030 00:00:00 GMT"),
            "{cookies:?}"
        );
    }

    #[tokio::test]
    async fn has_reads_values_and_has_queued_reads_the_queue() {
        let context = context("theme=dark");
        let (has_theme, queued_before, queued_after, has_missing) = context
            .scope(async {
                let before = has_queued("lang");
                queue(("lang", "en"));
                (has("theme"), before, has_queued("lang"), has("missing"))
            })
            .await;

        assert!(has_theme);
        assert!(!queued_before);
        assert!(queued_after);
        assert!(!has_missing);
    }

    #[tokio::test]
    async fn unqueued_cookies_arent_sent() {
        let context = context("");
        context
            .clone()
            .scope(async {
                queue(("theme", "dark"));
                unqueue("theme");
            })
            .await;

        assert!(set_cookies(&context).is_empty());
    }

    #[tokio::test]
    async fn cookies_queued_after_the_response_are_dropped() {
        let context = context("");
        set_cookies(&context);
        context.clone().scope(async { queue(("late", "1")) }).await;

        assert!(
            !context
                .cookies()
                .expect("a request's jar")
                .state()
                .queued
                .contains_key("late")
        );
    }
}
