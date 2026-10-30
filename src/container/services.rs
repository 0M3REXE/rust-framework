//! Resolving services: building each one once, or on every resolution, and catching services that depend on
//! themselves.

use std::any::{TypeId, type_name};
use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock, Weak};

use futures_util::FutureExt;
use futures_util::future::{self, BoxFuture};
use tracing::Instrument;

use super::registrar::{Binding, Factory, Lifetime, Source};
use super::{boot_error, unregistered};
use crate::config::Config;
use crate::context::{self, Context};
use crate::error::{Error, Result};
use crate::exceptions::panic;
use crate::type_map::Erased;

struct Slot {
    product: Product,
    provider: Option<&'static str>,
    kind: Kind,
}

enum Kind {
    Instance(Erased),
    Singleton(Factory, Mutex<State>),
    Transient(Factory),
}

enum State {
    Idle,
    /// Every caller awaits the same build, which runs as a task of its own. A caller that stops
    /// waiting doesn't cancel it for the others, and a build nobody awaits still finishes, which
    /// lets go of the application its factory's context holds.
    Building(Build),
    Built(Erased),
}

type Build = future::Shared<BoxFuture<'static, Result<Erased>>>;

impl Slot {
    fn new(binding: Binding) -> Self {
        Self {
            product: Product::Service {
                type_id: binding.type_id,
                name: binding.name,
            },
            provider: binding.provider,
            kind: match binding.source {
                Source::Instance(service) => Kind::Instance(service),
                Source::Singleton(factory) => Kind::Singleton(factory, Mutex::new(State::Idle)),
                Source::Transient(factory) => Kind::Transient(factory),
            },
        }
    }

    fn built(&self) -> Option<Erased> {
        match &self.kind {
            Kind::Instance(service) => Some(Arc::clone(service)),
            Kind::Singleton(_, state) => match &*state.lock().unwrap_or_else(PoisonError::into_inner) {
                State::Built(service) => Some(Arc::clone(service)),
                State::Idle | State::Building(_) => None,
            },
            Kind::Transient(_) => None,
        }
    }

    fn registered_by(&self) -> String {
        match self.provider {
            Some(provider) => format!("`{provider}`"),
            None => "the application".to_owned(),
        }
    }
}

#[derive(Clone)]
pub(crate) struct Services(Arc<Inner>);

struct Inner {
    config: Arc<Config>,
    /// The application, held weakly since it holds its services. Factories run in its context.
    app: Weak<context::Shared>,
    slots: RwLock<HashMap<TypeId, Arc<Slot>>>,
    /// Which factories are waiting for which others, as `(dependent, dependency)`. A cycle
    /// here is a service that depends on itself, whether through one chain of factories or
    /// factories resolving services concurrently.
    waiting: Mutex<Vec<(Product, Product)>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Product {
    Service {
        type_id: TypeId,
        name: &'static str,
    },
    /// The work as errors name it, such as "the cache store `redis`".
    Work(Arc<str>),
}

impl Product {
    fn name(&self) -> &str {
        match self {
            Self::Service { name, .. } => name,
            Self::Work(work) => work,
        }
    }
}

impl fmt::Display for Product {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Service { name, .. } => write!(f, "`{name}`"),
            Self::Work(work) => f.write_str(work),
        }
    }
}

#[derive(Clone)]
pub(crate) struct BuildScope(Arc<BuildFrame>);

struct BuildFrame {
    product: Product,
    lifetime: Lifetime,
    parent: Option<BuildScope>,
    done: AtomicBool,
}

impl BuildScope {
    fn new(product: Product, lifetime: Lifetime, parent: Option<Self>) -> Self {
        Self(Arc::new(BuildFrame {
            product,
            lifetime,
            parent,
            done: AtomicBool::new(false),
        }))
    }

    pub(crate) fn active(&self) -> bool {
        !self.0.done.load(Ordering::Acquire)
    }

    fn product(&self) -> &Product {
        &self.0.product
    }

    fn shared_owner(&self) -> Option<&Product> {
        if !self.active() {
            return None;
        }

        match self.0.lifetime {
            Lifetime::Singleton => Some(self.product()),
            Lifetime::Transient => self.0.parent.as_ref()?.shared_owner(),
        }
    }

    fn transient_cycle(&self, product: &Product) -> Option<Vec<Product>> {
        let mut chain = Vec::new();
        let mut current = Some(self);
        while let Some(scope) = current {
            if !scope.active() || matches!(scope.0.lifetime, Lifetime::Singleton) {
                break;
            }

            chain.push(scope.product().clone());
            if scope.product() == product {
                chain.reverse();
                return Some(chain);
            }
            current = scope.0.parent.as_ref();
        }

        None
    }
}

struct FinishBuild {
    scope: BuildScope,
}

impl Drop for FinishBuild {
    fn drop(&mut self) {
        self.scope.0.done.store(true, Ordering::Release);
    }
}

impl Services {
    pub(crate) fn new(app: Weak<context::Shared>, config: Arc<Config>, bindings: Vec<Binding>) -> Self {
        let slots = bindings
            .into_iter()
            .map(|binding| (binding.type_id, Arc::new(Slot::new(binding))))
            .collect();

        Self(Arc::new(Inner {
            config,
            app,
            slots: RwLock::new(slots),
            waiting: Mutex::new(Vec::new()),
        }))
    }

    fn slot(&self, type_id: TypeId) -> Option<Arc<Slot>> {
        self.0
            .slots
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&type_id)
            .cloned()
    }

    pub(crate) fn is_registered(&self, type_id: TypeId) -> bool {
        self.slot(type_id).is_some()
    }

    pub(crate) async fn resolve<T: ?Sized + Send + Sync + 'static>(&self) -> Result<Arc<T>> {
        self.resolve_for(None).await
    }

    pub(super) async fn resolve_for<T: ?Sized + Send + Sync + 'static>(
        &self,
        scope: Option<&BuildScope>,
    ) -> Result<Arc<T>> {
        let scope = scope.filter(|scope| scope.active());
        let Some(slot) = self.slot(TypeId::of::<T>()) else {
            return Err(missing(type_name::<T>(), scope.map(BuildScope::product)));
        };

        // Work spawned by a factory keeps its context after the build finishes, and a built service can't be part of a cycle...
        if let Some(service) = slot.built() {
            return Ok(downcast(&service));
        }

        let service = match &slot.kind {
            Kind::Instance(service) => Arc::clone(service),
            Kind::Transient(factory) => {
                if let Some(cycle) = scope.and_then(|scope| scope.transient_cycle(&slot.product)) {
                    return Err(self.depends_on_itself(cycle));
                }

                let scope = BuildScope::new(slot.product.clone(), Lifetime::Transient, scope.cloned());
                self.construct(&slot, factory, scope).await?
            }
            Kind::Singleton(factory, state) => {
                let _waiting = match scope.and_then(BuildScope::shared_owner) {
                    Some(dependent) => Some(self.wait_for(dependent.clone(), slot.product.clone())?),
                    None => None,
                };

                self.build(&slot, factory, state).await?
            }
        };

        Ok(downcast(&service))
    }

    pub(crate) fn built<T: ?Sized + Send + Sync + 'static>(&self) -> Option<Arc<T>> {
        Some(downcast(&self.slot(TypeId::of::<T>())?.built()?))
    }

    pub(crate) fn container(&self) -> Container {
        Container {
            config: Arc::clone(&self.0.config),
            services: Arc::downgrade(&self.0),
            dependent: None,
        }
    }

    pub(crate) fn insert<T: ?Sized + Send + Sync + 'static>(&self, service: Arc<T>) {
        let slot = Slot::new(Binding {
            type_id: TypeId::of::<T>(),
            name: type_name::<T>(),
            provider: None,
            source: Source::Instance(Arc::new(service)),
        });

        let replaced = self
            .0
            .slots
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(TypeId::of::<T>(), Arc::new(slot));

        // Drop the replaced service after the lock, since its `Drop` can reenter the container...
        drop(replaced);
    }

    async fn build(&self, slot: &Arc<Slot>, factory: &Factory, state: &Mutex<State>) -> Result<Erased> {
        let build = {
            let mut state = state.lock().unwrap_or_else(PoisonError::into_inner);

            match &*state {
                State::Built(service) => return Ok(Arc::clone(service)),
                State::Building(build) => build.clone(),
                State::Idle => {
                    let scope = BuildScope::new(slot.product.clone(), Lifetime::Singleton, None);
                    let build = tokio::spawn(self.construct(slot, factory, scope).in_current_span());
                    let slot = Arc::downgrade(slot);
                    let build = async move {
                        // A build its runtime cancelled never published a result, so the next caller starts another...
                        build.await.unwrap_or_else(|cancelled| {
                            if let Some(slot) = slot.upgrade()
                                && let Kind::Singleton(_, state) = &slot.kind
                            {
                                *state.lock().unwrap_or_else(PoisonError::into_inner) = State::Idle;
                            }
                            Err(cancelled.into())
                        })
                    }
                    .boxed()
                    .shared();
                    *state = State::Building(build.clone());

                    build
                }
            }
        };

        build.await
    }

    fn wait_for(&self, dependent: Product, dependency: Product) -> Result<Waiting> {
        let mut waiting = self.0.waiting.lock().unwrap_or_else(PoisonError::into_inner);

        if let Some(cycle) = dependency_chain(&waiting, &dependency, &dependent) {
            return Err(self.depends_on_itself(cycle));
        }

        waiting.push((dependent.clone(), dependency.clone()));

        Ok(Waiting {
            services: self.clone(),
            edge: (dependent, dependency),
        })
    }

    fn depends_on_itself(&self, mut cycle: Vec<Product>) -> Error {
        let first_service = cycle
            .iter()
            .position(|product| matches!(product, Product::Service { .. }))
            .unwrap_or(0);
        cycle.rotate_left(first_service);

        let names: Vec<&str> = cycle.iter().chain(cycle.first()).map(Product::name).collect();

        boot_error(format!("{} depends on itself: {}", cycle[0], names.join(" → ")))
    }

    fn construct(
        &self,
        slot: &Arc<Slot>,
        factory: &Factory,
        scope: BuildScope,
    ) -> impl Future<Output = Result<Erased>> + Send + 'static {
        let factory = Arc::clone(factory);
        let container = Container {
            config: Arc::clone(&self.0.config),
            services: Arc::downgrade(&self.0),
            dependent: Some(scope.clone()),
        };
        let (name, registered_by) = (slot.product.name().to_owned(), slot.registered_by());
        let slot = Arc::downgrade(slot);
        let app = self.0.app.clone();

        async move {
            let built = run_factory(&app, scope, async move { factory(container).await })
                .await
                .map_err(|error| error.context(format!("building `{name}`, registered by {registered_by}, failed")));

            if let Some(slot) = slot.upgrade()
                && let Kind::Singleton(_, state) = &slot.kind
            {
                *state.lock().unwrap_or_else(PoisonError::into_inner) = match &built {
                    Ok(service) => State::Built(Arc::clone(service)),
                    Err(_) => State::Idle,
                };
            }

            built
        }
    }
}

fn missing(name: &str, dependent: Option<&Product>) -> Error {
    let needed_by = match dependent {
        Some(dependent) => format!(", which {dependent} needs"),
        None => String::new(),
    };

    unregistered(name, &needed_by)
}

/// The service a slot holds, as the type it's registered under.
fn downcast<T: ?Sized + 'static>(service: &Erased) -> Arc<T> {
    service
        .downcast_ref::<Arc<T>>()
        .cloned()
        .expect("a slot holds an `Arc` of the type it's registered under")
}

async fn run_factory<T>(
    app: &Weak<context::Shared>,
    scope: BuildScope,
    factory: impl Future<Output = Result<T>>,
) -> Result<T> {
    let app = app
        .upgrade()
        .ok_or_else(|| boot_error("the application was dropped before its services were built"))?;

    let _finish = FinishBuild { scope: scope.clone() };
    let context = Context::building(app, scope);
    context
        .scope(AssertUnwindSafe(factory).catch_unwind())
        .await
        .unwrap_or_else(|panic| Err(panic::into_error(&*panic)))
}

pub(crate) fn wait_for_work(context: &Context, work: &str) -> Result<Option<Waiting>> {
    let Some(dependent) = context.build_scope().and_then(BuildScope::shared_owner) else {
        return Ok(None);
    };

    context
        .services()
        .wait_for(dependent.clone(), Product::Work(work.into()))
        .map(Some)
}

impl fmt::Debug for Services {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let slots = self.0.slots.read().unwrap_or_else(PoisonError::into_inner);
        let mut names: Vec<_> = slots.values().map(|slot| slot.product.name()).collect();
        names.sort_unstable();

        f.debug_list().entries(names).finish()
    }
}

pub(crate) struct Waiting {
    services: Services,
    edge: (Product, Product),
}

impl Drop for Waiting {
    fn drop(&mut self) {
        let mut waiting = self.services.0.waiting.lock().unwrap_or_else(PoisonError::into_inner);

        if let Some(position) = waiting.iter().position(|edge| *edge == self.edge) {
            waiting.swap_remove(position);
        }
    }
}

fn dependency_chain(waiting: &[(Product, Product)], from: &Product, to: &Product) -> Option<Vec<Product>> {
    if from == to {
        return Some(vec![from.clone()]);
    }

    waiting
        .iter()
        .filter(|(dependent, _)| dependent == from)
        .find_map(|(_, dependency)| {
            let mut rest = dependency_chain(waiting, dependency, to)?;
            rest.insert(0, from.clone());

            Some(rest)
        })
}

/// The application's services. Factories receive it to resolve the services they depend on,
/// and providers' [`boot`](crate::foundation::ServiceProvider::boot) methods and the
/// application's [`booted`](crate::foundation::ApplicationBuilder::booted) callbacks receive it
/// to validate services and initialize integrations through their public APIs.
///
/// ```
/// use laravel::container::Container;
/// # pub struct Search;
/// # impl Search { fn validate(&self) -> laravel::Result<()> { Ok(()) } }
///
/// async fn boot(app: &Container) -> laravel::Result<()> {
///     app.resolve::<Search>().await?.validate()
/// }
/// ```
///
/// Shared services can't be reconfigured by assigning their fields. Configure them in their
/// factories instead:
///
/// ```compile_fail
/// use laravel::container::Container;
/// struct Search { host: String }
/// async fn boot(app: &Container) -> laravel::Result<()> {
///     app.resolve::<Search>().await?.host = "search.example.com".into();
///     Ok(())
/// }
/// ```
///
/// A service may keep the container its factory received. It holds the services weakly, so it
/// doesn't keep the application alive, and resolving through it after the application is gone
/// fails.
#[derive(Clone)]
pub struct Container {
    config: Arc<Config>,
    /// Held weakly, so a service that keeps its factory's container doesn't keep the services alive.
    services: Weak<Inner>,
    /// What the factory that received this container builds, if any.
    dependent: Option<BuildScope>,
}

impl Container {
    /// The application's configuration, after every config file has run.
    #[must_use]
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Resolve a service using its binding's lifetime. The handle keeps the
    /// same instance alive when stored in another service, and `T` needn't be `Clone`.
    ///
    /// # Errors
    ///
    /// Fails when no provider registered the service, when building it
    /// fails, or when it depends on itself.
    pub async fn resolve<T: ?Sized + Send + Sync + 'static>(&self) -> Result<Arc<T>> {
        let services = self
            .services
            .upgrade()
            .ok_or_else(|| boot_error("the application was dropped before its services were built"))?;

        Services(services).resolve_for(self.dependent.as_ref()).await
    }

    pub(crate) fn build_work<T, F, Fut>(
        &self,
        work: &str,
        factory: F,
    ) -> impl Future<Output = Result<T>> + Send + 'static
    where
        F: FnOnce(Container) -> Fut + Send + 'static,
        Fut: Future<Output = Result<T>> + Send + 'static,
        T: Send + 'static,
    {
        let scope = BuildScope::new(Product::Work(work.into()), Lifetime::Singleton, None);
        let container = Self {
            dependent: Some(scope.clone()),
            ..self.clone()
        };

        async move {
            let services = container
                .services
                .upgrade()
                .ok_or_else(|| boot_error("the application was dropped before its services were built"))?;
            let app = services.app.clone();
            drop(services);

            run_factory(&app, scope, async move { factory(container).await }).await
        }
    }

    #[cfg(any(feature = "database", feature = "redis"))]
    pub(crate) fn built<T: ?Sized + Send + Sync + 'static>(&self) -> Option<Arc<T>> {
        Services(self.services.upgrade()?).built()
    }
}

impl fmt::Debug for Container {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Container").finish_non_exhaustive()
    }
}
