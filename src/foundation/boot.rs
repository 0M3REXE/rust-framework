//! Booting the application: building its services, then booting its
//! providers and the application, once.

use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

use tokio::sync::OnceCell;

use super::provider::Providers;
use crate::config::Config;
use crate::container::{Binding, Container, Resolver, Services, boot_error};
use crate::error::Result;

/// What a [`booted`](super::ApplicationBuilder::booted) callback may
/// return: nothing, or an [`laravel::Result`](crate::Result) when it can
/// fail, as `fn main` and tests may.
pub trait BootResult: sealed::Sealed {
    #[doc(hidden)]
    fn into_result(self) -> Result<()>;
}

impl BootResult for () {
    fn into_result(self) -> Result<()> {
        Ok(())
    }
}

// Only `laravel::Result`, not any error type: with a single `Result` to
// choose from, `?` and `Ok(())` infer it, and a closure needs no annotations.
impl BootResult for Result<()> {
    fn into_result(self) -> Result<()> {
        self
    }
}

mod sealed {
    pub trait Sealed {}

    impl Sealed for () {}
    impl Sealed for crate::Result<()> {}
}

/// A [`booted`](super::ApplicationBuilder::booted) callback.
pub(crate) type Booted = Box<dyn FnOnce(&mut Container) -> Result<()> + Send>;

/// The application's services, booted on first use.
pub(crate) struct Boot {
    /// What's needed to boot, taken by the one boot.
    pending: Mutex<Option<Pending>>,
    /// How booting went: the services, or why it failed, for every caller.
    booted: OnceCell<std::result::Result<Arc<Services>, Arc<str>>>,
}

/// What's needed to boot.
struct Pending {
    config: Arc<Config>,
    bindings: Vec<Binding>,
    providers: Providers,
    /// The application's own `booted` callbacks, which run last.
    booted: Vec<Booted>,
}

impl Boot {
    pub(crate) fn new(config: Arc<Config>, bindings: Vec<Binding>, providers: Providers, booted: Vec<Booted>) -> Self {
        Self {
            pending: Mutex::new(Some(Pending {
                config,
                bindings,
                providers,
                booted,
            })),
            booted: OnceCell::new(),
        }
    }

    /// The services, if the application has booted.
    pub(crate) fn get(&self) -> Option<&Arc<Services>> {
        self.booted.get()?.as_ref().ok()
    }

    /// The booted services, booting first if needed.
    pub(crate) async fn services(&self) -> Result<Arc<Services>> {
        let booted = self
            .booted
            .get_or_init(|| async {
                // Only a boot that was cancelled part way finds nothing to take.
                let pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner).take();
                let Some(pending) = pending else {
                    return Err(Arc::from("Booting was interrupted, and can't be resumed"));
                };

                pending
                    .boot()
                    .await
                    .map(Arc::new)
                    .map_err(|error| Arc::from(error.to_string()))
            })
            .await;

        booted.clone().map_err(|failure| boot_error(&*failure))
    }
}

impl Pending {
    async fn boot(self) -> Result<Services> {
        let mut container = Resolver::new(self.config, self.bindings).build_all().await?;

        for provider in self.providers.iter() {
            provider
                .provider
                .boot(&mut container)
                .map_err(|error| boot_error(format!("Booting `{}` failed: {error}", provider.name)))?;
        }

        for booted in self.booted {
            booted(&mut container).map_err(|error| boot_error(format!("Booting the application failed: {error}")))?;
        }

        Ok(container.freeze())
    }
}

impl fmt::Debug for Boot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Boot")
            .field("services", &self.get())
            .finish_non_exhaustive()
    }
}
