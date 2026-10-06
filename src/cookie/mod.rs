//! Cookies, like PHP Laravel's `Cookie` facade: reading those the browser
//! sent, queueing them to send with the response, and encrypting them with
//! [`EncryptCookies`].
//!
//! ```no_run
//! use laravel::cookie::{self, Cookie};
//! use laravel::time::ToSpan;
//!
//! async fn toggle_theme() -> &'static str {
//!     let theme = match cookie::get("theme").as_deref() {
//!         Some("dark") => "light",
//!         _ => "dark",
//!     };
//!
//!     cookie::queue(("theme", theme)); // until the browser closes
//!     cookie::queue(Cookie::new("remember", "1").max_age(30.days()));
//!     cookie::forget("tour");
//!
//!     theme
//! }
//! ```
//!
//! Queued cookies are sent with the response, even when it's an error or a
//! redirect. Unless they set their own, they get the session cookie's
//! `Path`, `Domain`, `Secure` and `SameSite` attributes, and `HttpOnly`.
//! The `web` group's [`EncryptCookies`] encrypts them like every other
//! cookie.

mod builder;
mod jar;

pub use self::builder::Cookie;
pub use crate::config::session::SameSite;
use hmac::{Hmac, KeyInit, Mac};
use http::{HeaderMap, HeaderValue, header};
use sha1::Sha1;

pub(crate) use self::jar::Jar;
pub use self::jar::{forget, get, has, has_queued, queue, unqueue};

use crate::context::Context;
use crate::crypt::Encrypter;
use crate::error::{Error, Result};
use crate::http::middleware::{Middleware, Next};
use crate::http::{Request, Response};

/// Encrypts the cookies the application sets, and decrypts the ones the
/// browser sends back, except the given cookies.
///
/// Cookie values are bound to their name, so an encrypted value can't be
/// moved to another cookie. Values that fail to decrypt are dropped, as if
/// the browser hadn't sent them.
///
/// [Queued](queue) cookies are added to the response here, as by
/// PHP Laravel's `AddQueuedCookiesToResponse`, so they're encrypted too.
#[derive(Debug, Clone, Default)]
pub struct EncryptCookies {
    except: Vec<String>,
}

/// Marks a request whose cookies were decrypted.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CookiesDecrypted;

impl EncryptCookies {
    /// Encrypt every cookie except these.
    pub fn except<I, S>(names: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            except: names.into_iter().map(Into::into).collect(),
        }
    }

    fn is_excepted(&self, name: &str) -> bool {
        self.except.iter().any(|except| except == name)
    }

    /// Decrypt the request's cookies, for the request and its cookie jar.
    fn decrypt(&self, request: &mut Request, encrypter: &Encrypter) {
        let cookies: Vec<(String, String)> = parse(request.headers())
            .filter_map(|cookie| {
                let (name, value) = cookie.name_value();

                let value = if self.is_excepted(name) {
                    value.to_owned()
                } else {
                    let decrypted = encrypter.decrypt_string(value).ok()?;
                    validate_prefix(name, &decrypted, encrypter)?.to_owned()
                };

                Some((name.to_owned(), value))
            })
            .collect();

        // Encoded again, so a decrypted `;` can't split a value in two.
        let header = cookies
            .iter()
            .map(|(name, value)| {
                ::cookie::Cookie::new(name.as_str(), value.as_str())
                    .encoded()
                    .to_string()
            })
            .collect::<Vec<_>>()
            .join("; ");

        let headers = request.headers_mut();
        headers.remove(header::COOKIE);

        if !cookies.is_empty()
            && let Ok(value) = HeaderValue::try_from(header)
        {
            headers.insert(header::COOKIE, value);
        }

        if let Some(jar) = Context::current().as_ref().and_then(Context::cookies) {
            jar.receive(cookies);
        }
    }

    fn encrypt(&self, headers: &mut HeaderMap, encrypter: &Encrypter) -> Result<()> {
        let header::Entry::Occupied(entry) = headers.entry(header::SET_COOKIE) else {
            return Ok(());
        };
        let (_, cookies) = entry.remove_entry_mult();
        let cookies: Vec<HeaderValue> = cookies.collect();

        for value in cookies {
            // A cookie that can't be parsed can't be encrypted, and may not
            // be one of the exceptions, so it's dropped: sending it as it is
            // could leak a value meant to be encrypted.
            let Some(mut cookie) = parse_set_cookie(&value) else {
                tracing::error!(header = ?value, "a cookie that can't be parsed wasn't sent");
                continue;
            };

            if self.is_excepted(cookie.name()) {
                headers.append(header::SET_COOKIE, value);
                continue;
            }

            let plaintext = format!("{}{}", prefix(cookie.name(), encrypter.key()), cookie.value());
            cookie.set_value(encrypter.encrypt_string(&plaintext)?);

            let encrypted = to_header(&cookie).ok_or_else(|| {
                Error::msg(
                    http::StatusCode::INTERNAL_SERVER_ERROR,
                    format!("The encrypted `{}` cookie isn't a valid header", cookie.name()),
                )
            })?;
            headers.append(header::SET_COOKIE, encrypted);
        }

        Ok(())
    }
}

impl Middleware for EncryptCookies {
    async fn handle(&self, mut request: Request, next: Next) -> Result<Response> {
        let encrypter = request.encrypter()?.clone();

        self.decrypt(&mut request, &encrypter);
        request.extensions_mut().insert(CookiesDecrypted);

        // The kernel sends cookies queued after this returns, or when it
        // never does because of a panic, so it encrypts them the same way.
        let context = Context::current();
        if let Some(jar) = context.as_ref().and_then(Context::cookies) {
            jar.encrypt_with(self.clone(), encrypter.clone());
        }

        let mut response = next.run(request).await;

        if let Some(jar) = context.as_ref().and_then(Context::cookies) {
            jar.send_queued(response.headers_mut());
        }
        self.encrypt(response.headers_mut(), &encrypter)?;

        Ok(response)
    }
}

/// The `Set-Cookie` header for a cookie. Values are percent-encoded, so a
/// `;` or non-ASCII text survives the trip through the headers.
pub(crate) fn to_header(cookie: &::cookie::Cookie<'_>) -> Option<HeaderValue> {
    HeaderValue::try_from(cookie.encoded().to_string()).ok()
}

/// The cookie a `Set-Cookie` header sets, with its value decoded.
pub(crate) fn parse_set_cookie(value: &HeaderValue) -> Option<::cookie::Cookie<'static>> {
    let value = std::str::from_utf8(value.as_bytes()).ok()?;

    ::cookie::Cookie::parse_encoded(value)
        .ok()
        .map(::cookie::Cookie::into_owned)
}

/// The cookies in a request's `Cookie` headers, with their values decoded.
pub(crate) fn parse(headers: &HeaderMap) -> impl Iterator<Item = ::cookie::Cookie<'static>> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| std::str::from_utf8(value.as_bytes()).ok())
        .flat_map(::cookie::Cookie::split_parse_encoded)
        .filter_map(Result::ok)
        .map(::cookie::Cookie::into_owned)
}

/// The prefix binding a cookie's value to its name: PHP Laravel's `CookieValuePrefix`.
pub(crate) fn prefix(name: &str, key: &[u8]) -> String {
    let mut mac = <Hmac<Sha1> as KeyInit>::new_from_slice(key).expect("HMAC accepts keys of any size");
    mac.update(name.as_bytes());
    mac.update(b"v2");

    format!("{}|", hex::encode(mac.finalize().into_bytes()))
}

/// The decrypted value without its prefix, if the prefix is the name's,
/// under any of the application's keys.
pub(crate) fn validate_prefix<'a>(name: &str, value: &'a str, encrypter: &Encrypter) -> Option<&'a str> {
    encrypter
        .keys()
        .find_map(|key| value.strip_prefix(prefix(name, key).as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypt::Cipher;

    fn encrypter() -> Encrypter {
        Encrypter::new(&[1; 32], Cipher::Aes256Cbc).unwrap()
    }

    #[test]
    fn values_survive_a_trip_through_the_headers() {
        let value = r#"{"url":"/a?x;y","name":"café"}"#;
        let header = to_header(&::cookie::Cookie::new("session", value)).expect("an encoded cookie is a valid header");

        assert_eq!(parse_set_cookie(&header).expect("a cookie").value(), value);
    }

    #[test]
    fn cookies_that_cant_be_parsed_arent_sent() {
        let mut headers = HeaderMap::new();
        headers.append(header::SET_COOKIE, HeaderValue::from_static("no-equals-sign"));
        headers.append(header::SET_COOKIE, HeaderValue::from_bytes(b"name=caf\xc3").unwrap());

        EncryptCookies::default().encrypt(&mut headers, &encrypter()).unwrap();

        assert!(headers.get(header::SET_COOKIE).is_none());
    }

    #[test]
    fn non_ascii_values_are_encrypted() {
        let encrypter = encrypter();
        let mut headers = HeaderMap::new();
        headers.append(
            header::SET_COOKIE,
            HeaderValue::from_bytes("name=café".as_bytes()).unwrap(),
        );

        EncryptCookies::default().encrypt(&mut headers, &encrypter).unwrap();

        let header = headers.get(header::SET_COOKIE).expect("the cookie is sent");
        let cookie = parse_set_cookie(header).expect("a cookie");
        let decrypted = encrypter.decrypt_string(cookie.value()).unwrap();
        assert_eq!(validate_prefix("name", &decrypted, &encrypter), Some("café"));
    }

    #[test]
    fn prefixes_are_laravels_length() {
        assert_eq!(prefix("theme", encrypter().key()).len(), 41);
    }

    #[test]
    fn values_with_their_cookies_prefix_are_valid() {
        let encrypter = encrypter();
        let value = format!("{}hello", prefix("theme", encrypter.key()));

        assert_eq!(validate_prefix("theme", &value, &encrypter), Some("hello"));
    }

    #[test]
    fn values_moved_to_another_cookie_are_invalid() {
        let encrypter = encrypter();
        let value = format!("{}hello", prefix("theme", encrypter.key()));

        assert_eq!(validate_prefix("other", &value, &encrypter), None);
    }
}
