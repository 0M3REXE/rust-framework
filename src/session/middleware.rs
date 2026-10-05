//! Starting and saving sessions: PHP Laravel's `StartSession`.

use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use http::{Method, header};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::store::{ArrayStore, ErasedStore, FileStore, SessionStore};
use super::{Flash, ID_LENGTH, Session, random_string, session_cookie};
use crate::config::session::Driver;
use crate::context::Context;
use crate::cookie::CookiesDecrypted;
use crate::crypt::Encrypter;
use crate::error::Result;
use crate::http::middleware::{Middleware, Next};
use crate::http::{Request, Response};

/// The size above which the cookie driver warns that its cookie is close to
/// browsers' 4 KB limit.
const COOKIE_SIZE_WARNING: usize = 3500;

/// Starts the session before the request is handled, and saves it after,
/// with the configured driver.
///
/// To keep sessions in a store of your own, such as a package's Redis
/// store, replace it in the application's middleware:
///
/// ```
/// # use laravel::session::{ArrayStore as RedisStore, StartSession};
/// # use laravel::http::MiddlewareConfig;
/// # fn configure(middleware: &mut MiddlewareConfig) {
/// middleware.replace(StartSession::with_store(RedisStore::default()));
/// # }
/// ```
#[derive(Default)]
pub struct StartSession {
    /// Where sessions are kept, or `None` for the cookie driver: chosen
    /// from the configuration on the first request, unless given.
    store: OnceLock<Option<Box<dyn ErasedStore>>>,
}

/// The cookie driver's cookie: the session data and when it expires.
#[derive(Serialize, Deserialize)]
struct CookiePayload {
    data: Map<String, Value>,
    expires: u64,
}

impl StartSession {
    /// Keep sessions in this store, whatever the configured driver.
    pub fn with_store(store: impl SessionStore) -> Self {
        Self {
            store: OnceLock::from(Some(Box::new(store) as Box<dyn ErasedStore>)),
        }
    }

    fn store(&self, request: &Request) -> Option<&dyn ErasedStore> {
        self.store
            .get_or_init(|| {
                let config = request.config();

                match config.session.driver {
                    Driver::File => Some(Box::new(FileStore::new(
                        config.app.base_path.join(&config.session.files),
                    ))),
                    Driver::Array => Some(Box::new(ArrayStore::default())),
                    Driver::Cookie => None,
                }
            })
            .as_deref()
    }
}

impl std::fmt::Debug for StartSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StartSession").finish_non_exhaustive()
    }
}

impl Middleware for StartSession {
    async fn handle(&self, mut request: Request, next: Next) -> Result<Response> {
        let shared = request.shared_config();
        let config = &shared.session;
        let secure = shared.app.url.starts_with("https://");
        let lifetime = config.lifetime;
        let store = self.store(&request);
        let incoming = request.cookie(&config.cookie);

        let session = match store {
            Some(store) => {
                let id = match incoming.filter(|id| is_valid_id(id)) {
                    Some(id) => id,
                    None => random_string(ID_LENGTH)?,
                };
                let attributes = match store.read(&id, lifetime).await? {
                    Some(payload) => decode(&payload, config.encrypt.then(|| request.encrypter()).transpose()?),
                    None => Map::new(),
                };

                if config.lottery.draw()
                    && let Err(error) = store.collect_garbage(lifetime).await
                {
                    tracing::warn!(%error, "cleaning up expired sessions failed");
                }

                Session::start(id, attributes)?
            }
            None => {
                // The cookie driver keeps the data in the cookie, so it must be encrypted.
                if request.extension::<CookiesDecrypted>().is_none() {
                    crate::abort!(500, "The cookie session driver requires the EncryptCookies middleware");
                }

                let attributes = incoming
                    .and_then(|cookie| serde_json::from_str::<CookiePayload>(&cookie).ok())
                    .filter(|payload| payload.expires > now())
                    .map(|payload| payload.data)
                    .unwrap_or_default();

                Session::start(random_string(ID_LENGTH)?, attributes)?
            }
        };

        request.extensions_mut().insert(session.clone());
        if let Some(context) = Context::current() {
            context.set_session(session.clone());
        }

        // Remember the page, for redirecting back to it.
        let remember = *request.method() == Method::GET
            && request.route().is_some()
            && !request.ajax()
            && request.header("purpose") != Some("prefetch");
        if remember {
            session.set_previous_url(&request.full_url());
        }

        let encrypter = config.encrypt.then(|| request.encrypter().cloned()).transpose()?;
        let mut response = next.run(request).await;

        if let Some(Flash(data)) = response.extensions_mut().remove::<Flash>() {
            for (key, value) in data {
                session.flash(&key, value);
            }
        }

        let (id, attributes, destroy) = session.save();

        let value = match store {
            Some(store) => {
                if let Some(old) = destroy {
                    store.destroy(&old).await?;
                }

                store
                    .write(&id, encode(&attributes, encrypter.as_ref())?, lifetime)
                    .await?;

                id
            }
            None => {
                let payload = CookiePayload {
                    data: attributes,
                    expires: now().saturating_add(lifetime.as_secs()),
                };
                let value = serde_json::to_string(&payload)?;

                if value.len() > COOKIE_SIZE_WARNING {
                    tracing::warn!(
                        bytes = value.len(),
                        "the session cookie is close to browsers' 4 KB limit; consider another session driver"
                    );
                }

                value
            }
        };

        let cookie = session_cookie(config, secure, &config.cookie, value).build();
        match crate::cookie::to_header(&cookie) {
            Some(value) => {
                response.headers_mut().append(header::SET_COOKIE, value);
            }
            None => tracing::error!(cookie = cookie.name(), "the session cookie isn't a valid header"),
        }

        Ok(response)
    }
}

/// The stored attributes. Data that can't be decrypted or parsed, such as
/// data written before encryption was enabled or with another key, starts
/// an empty session.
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

fn is_valid_id(id: &str) -> bool {
    id.len() == ID_LENGTH && id.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
