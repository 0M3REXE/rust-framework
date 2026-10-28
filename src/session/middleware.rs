use std::time::UNIX_EPOCH;

use http::{Method, header};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::store::{ErasedStore, Identity, Write};
use super::{Flash, ID_LENGTH, RecordSession, Saved, SavedSession, Session, SessionSeed, session_cookie};
use crate::config::Config;
use crate::config::app::Environment;
use crate::config::session::Session as SessionConfig;
use crate::context::Context;
use crate::cookie::CookiesDecrypted;
use crate::crypt::Encrypter;
use crate::error::Result;
use crate::http::middleware::{Middleware, Next};
use crate::http::{Request, Response};
use crate::str::try_random;

/// The longest cookie, name and value together, that browsers keep.
const BROWSER_COOKIE_LIMIT: usize = 4096;

/// Starts the session before the request is handled, and saves it after,
/// with the configured driver.
///
/// To keep sessions in a store of your own, such as a package's Memcached
/// store, register it as a driver with [`Drivers::extend`](super::Drivers::extend)
/// and select it with `SESSION_DRIVER`.
#[derive(Debug, Clone, Copy, Default)]
pub struct StartSession;

pub(super) enum Backend {
    Cookie,
    Store(Box<dyn ErasedStore>),
}

#[derive(Serialize, Deserialize)]
struct CookiePayload {
    #[serde(default)]
    id: String,
    data: Map<String, Value>,
    expires: u64,
}

impl Middleware for StartSession {
    async fn handle(&self, mut request: Request, next: Next) -> Result<Response> {
        let shared = request.shared_config();
        let config = &shared.session;
        let backend = crate::resolve::<Backend>().await?;
        let encrypter = config.encrypt.then(|| request.shared_encrypter()).transpose()?;

        let cookie_encrypter = match *backend {
            Backend::Cookie => {
                ensure_cookie_is_encrypted(&request, &config.cookie)?;
                Some(request.shared_encrypter()?)
            }
            Backend::Store(_) => None,
        };

        let incoming = request.cookie(&config.cookie);
        let (session, stored) = backend.start(incoming, config, encrypter.as_deref()).await?;
        if let Some(SessionSeed(values)) = request.extension::<SessionSeed>().cloned() {
            for (key, value) in values {
                session.put(&key, value);
            }
        }
        let record = request.extension::<RecordSession>().is_some();

        request.extensions_mut().insert(session.clone());
        if let Some(context) = Context::current() {
            context.set_session(session.clone());
        }

        let remember = *request.method() == Method::GET
            && request.current_route().is_some()
            && !request.ajax()
            && !request.prefetch();
        let current_url = remember.then(|| request.full_url());
        let mut identity = Identity::from_request(&request);

        let mut response = next.run(request).await;

        if let Some(url) = current_url {
            session.set_previous_url(&url);
        }

        if let Some(Flash(data)) = response.extensions_mut().remove::<Flash>() {
            for (key, value) in data {
                session.flash(&key, value);
            }
        }

        // Version reloads haven't rendered a page, so keep flash data for the following full-page visit...
        if response.status() == http::StatusCode::CONFLICT && response.headers().contains_key("x-inertia-location") {
            session.reflash();
        }

        let mut saved = session.save();
        let destroy_others = saved.destroy_others.take();
        identity.user_id = super::lookup(&saved.attributes, crate::auth::USER_ID_KEY)
            .filter(|id| !id.is_null())
            .cloned();
        if record {
            response.extensions_mut().insert(SavedSession(saved.attributes.clone()));
        }

        let value = backend
            .save(saved, stored, config, encrypter.as_deref(), &identity, destroy_others)
            .await?;
        let cookie = session_cookie(&shared, &config.cookie, value).build();
        if let Some(encrypter) = &cookie_encrypter {
            ensure_browsers_keep(&cookie, encrypter, &shared)?;
        }
        if let Some(value) = crate::cookie::to_header(&cookie) {
            response.headers_mut().append(header::SET_COOKIE, value);
        } else {
            tracing::error!(cookie = cookie.name(), "the session cookie isn't a valid header")
        }

        Ok(response)
    }
}

impl Backend {
    async fn start(
        &self,
        incoming: Option<String>,
        config: &SessionConfig,
        encrypter: Option<&Encrypter>,
    ) -> Result<(Session, bool)> {
        match self {
            Self::Store(store) => {
                let id = id_or_new(incoming)?;
                let payload = store.read(&id, *config.lifetime).await?;
                let stored = payload.is_some();
                let attributes = payload.map_or_else(Map::new, |payload| decode(&payload, encrypter));

                if config.lottery.draw()
                    && let Err(error) = store.collect_garbage(*config.lifetime).await
                {
                    tracing::warn!(%error, "cleaning up expired sessions failed");
                }

                Ok((Session::start(id, attributes)?, stored))
            }
            Self::Cookie => {
                let (id, attributes) = match incoming.and_then(|cookie| unexpired(&cookie, now())) {
                    Some(payload) => (Some(payload.id), payload.data),
                    None => (None, Map::new()),
                };

                Ok((Session::start(id_or_new(id)?, attributes)?, false))
            }
        }
    }

    async fn save(
        &self,
        saved: Saved,
        stored: bool,
        config: &SessionConfig,
        encrypter: Option<&Encrypter>,
        identity: &Identity,
        destroy_others: Option<serde_json::Value>,
    ) -> Result<String> {
        match self {
            Self::Store(store) => {
                // A regenerated ID has never been stored...
                let write = match saved.destroy {
                    Some(old) => {
                        store.destroy(&old).await?;
                        Write::New
                    }
                    None if stored => Write::Existing,
                    None => Write::New,
                };

                let payload = encode(&saved.attributes, encrypter)?;
                store
                    .write(&saved.id, payload, *config.lifetime, identity, write)
                    .await?;

                // The password fingerprint already logs the other sessions out, so a failure here leaves them
                // stored but unusable...
                if let Some(user_id) = &destroy_others
                    && let Err(error) = store.destroy_others(user_id, &saved.id).await
                {
                    tracing::warn!(%error, "destroying the user's other sessions failed");
                }

                Ok(saved.id)
            }
            Self::Cookie => {
                let payload = CookiePayload {
                    id: saved.id,
                    data: saved.attributes,
                    expires: now().saturating_add(config.lifetime.as_secs()),
                };
                Ok(serde_json::to_string(&payload)?)
            }
        }
    }
}

fn ensure_cookie_is_encrypted(request: &Request, cookie: &str) -> Result<()> {
    match request.extension::<CookiesDecrypted>() {
        None => crate::abort!(
            500,
            "the `cookie` session driver requires the EncryptCookies middleware"
        ),
        Some(cookies) if !cookies.decrypted(cookie) => crate::abort!(
            500,
            "the `cookie` session driver requires the `{cookie}` cookie to be encrypted: remove it from `EncryptCookies::except`"
        ),
        Some(_) => Ok(()),
    }
}

/// Fail the request in debug mode and tests when browsers would ignore the session cookie, and report it
/// elsewhere, since the user's next request would silently start an empty session.
fn ensure_browsers_keep(cookie: &cookie::Cookie<'_>, encrypter: &Encrypter, config: &Config) -> Result<()> {
    // EncryptCookies encrypts the value on the way out, so measure the value it will send...
    let plaintext = format!(
        "{}{}",
        crate::cookie::prefix(cookie.name(), encrypter.key()),
        cookie.value()
    );
    let sent = cookie::Cookie::new(cookie.name(), encrypter.encrypt_string(&plaintext)?);
    let size = sent.encoded().to_string().len();
    if size <= BROWSER_COOKIE_LIMIT {
        return Ok(());
    }

    let error = crate::Error::msg(
        500,
        format!(
            "the encrypted session cookie is {size} bytes, and browsers ignore cookies over \
             {BROWSER_COOKIE_LIMIT} bytes, so they won't keep this session: store less in it, \
             or choose another session driver"
        ),
    );
    if config.app.debug || config.app.env == Environment::Testing {
        return Err(error);
    }
    crate::report(error);

    Ok(())
}

fn decode(payload: &str, encrypter: Option<&Encrypter>) -> Map<String, Value> {
    let payload = match encrypter {
        Some(encrypter) => match encrypter.decrypt_string(payload) {
            Ok(payload) => payload,
            Err(_) => return Map::new(),
        },
        None => payload.to_owned(),
    };

    serde_json::from_str(&payload).unwrap_or_default()
}

fn encode(attributes: &Map<String, Value>, encrypter: Option<&Encrypter>) -> Result<String> {
    let json = serde_json::to_string(attributes)?;

    match encrypter {
        Some(encrypter) => Ok(encrypter.encrypt_string(&json)?),
        None => Ok(json),
    }
}

fn unexpired(cookie: &str, now: u64) -> Option<CookiePayload> {
    serde_json::from_str::<CookiePayload>(cookie)
        .ok()
        .filter(|payload| payload.expires > now)
}

fn id_or_new(id: Option<String>) -> Result<String> {
    match id.filter(|id| is_valid_id(id)) {
        Some(id) => Ok(id),
        None => Ok(try_random(ID_LENGTH)?),
    }
}

fn is_valid_id(id: &str) -> bool {
    id.len() == ID_LENGTH && id.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

fn now() -> u64 {
    crate::clock::system_now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookie_sessions_last_until_they_expire() {
        let cookie = r#"{"data":{"name":"Taylor"},"expires":1000}"#;

        assert_eq!(unexpired(cookie, 999).unwrap().data["name"], "Taylor");
        assert!(unexpired(cookie, 1000).is_none());
        assert!(unexpired(cookie, 1001).is_none());
        assert!(unexpired("not json", 0).is_none());
    }

    #[test]
    fn only_ids_this_store_could_have_made_are_valid() {
        assert!(is_valid_id(&"aZ9".repeat(13).chars().chain(['x']).collect::<String>()));

        for id in [
            "../../../../../../../../../../../etc/passwd",
            &format!("{}/", "a".repeat(ID_LENGTH - 1)),
            &format!("{}.", "a".repeat(ID_LENGTH - 1)),
            &"a".repeat(ID_LENGTH - 1),
            &"a".repeat(ID_LENGTH + 1),
            "",
        ] {
            assert!(!is_valid_id(id), "{id}");
        }
    }
}
