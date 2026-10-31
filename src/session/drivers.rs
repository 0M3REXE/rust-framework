use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::sync::Arc;

use futures_util::future::BoxFuture;

use super::middleware::Backend;
use super::{FileStore, MemoryStore, SessionStore};
use crate::config::session::Driver;
use crate::container::{Container, Registrar};
use crate::error::Result;

type Factory = Arc<dyn Fn(Container) -> BoxFuture<'static, Result<Backend>> + Send + Sync>;

/// Session driver factories, configured before the application's middleware.
///
/// Only the selected factory runs, when a request first uses the session. Later
/// registrations replace earlier ones, including the built-in drivers.
///
/// ```
/// use laravel::{Application, session::MemoryStore};
///
/// Application::configure().with_services(|app| {
///     app.singleton(|_| async { Ok(MemoryStore::default()) });
/// }).with_sessions(|sessions, _| {
///     sessions.extend("shared", |app| async move { app.resolve::<MemoryStore>().await });
/// });
/// ```
#[derive(Default)]
pub struct Drivers {
    factories: HashMap<String, Factory>,
}

impl fmt::Debug for Drivers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut names: Vec<_> = self.factories.keys().collect();
        names.sort();
        f.debug_struct("Drivers").field("drivers", &names).finish()
    }
}

impl Drivers {
    /// Register a store factory under a case-insensitive driver name.
    /// The factory receives the container, with final configuration
    /// and asynchronous service resolution. A failure fails the request, and
    /// the next request calls the factory again.
    pub fn extend<S, F, Fut>(&mut self, name: &str, factory: F) -> &mut Self
    where
        S: SessionStore,
        F: Fn(Container) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<S>> + Send + 'static,
    {
        self.factories.insert(
            name.to_ascii_lowercase(),
            Arc::new(move |app| {
                let store = factory(app);
                Box::pin(async move { Ok(Backend::Store(Box::new(store.await?))) })
            }),
        );
        self
    }

    pub(crate) fn register(mut self, app: &mut Registrar) -> Result<()> {
        let config = app.config();
        let name = match &config.session.driver {
            Driver::File => "file",
            Driver::Database => "database",
            Driver::Redis => "redis",
            Driver::Cookie => "cookie",
            Driver::Memory => "memory",
            Driver::Custom(name) => name,
        };

        if let Some(factory) = self.factories.remove(&name.to_ascii_lowercase()) {
            app.singleton(move |app| factory(app));
            return Ok(());
        }

        match &config.session.driver {
            Driver::File => {
                let directory = config.app.base_path.join(&config.session.files);
                app.instance(Backend::Store(Box::new(FileStore::new(directory))));
            }
            Driver::Memory => {
                app.instance(Backend::Store(Box::new(MemoryStore::default())));
            }
            Driver::Cookie => {
                app.instance(Backend::Cookie);
            }
            #[cfg(feature = "database")]
            Driver::Database => super::database::register(app)?,
            #[cfg(not(feature = "database"))]
            Driver::Database => {
                return Err(anyhow::anyhow!(
                    "the `database` session driver needs a database driver feature: `database-sqlite`, \
                     `database-postgres` or `database-mysql`"
                )
                .into());
            }
            #[cfg(feature = "redis")]
            Driver::Redis => super::redis::register(app),
            #[cfg(not(feature = "redis"))]
            Driver::Redis => return Err(anyhow::anyhow!("the `redis` session driver needs the `redis` feature").into()),
            Driver::Custom(name) if name == "array" => {
                return Err(anyhow::anyhow!(
                    "the session driver `array` isn't registered: the in-memory driver is `memory`"
                )
                .into());
            }
            Driver::Custom(name) => return Err(anyhow::anyhow!("the session driver `{name}` isn't registered").into()),
        }

        Ok(())
    }
}
