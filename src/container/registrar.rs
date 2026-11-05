//! Registering services: the bindings that providers and the application declare, and discovery.

use std::any::{TypeId, type_name};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::future::Future;
use std::marker::PhantomData;
use std::sync::Arc;

use futures_util::FutureExt;
use futures_util::future::BoxFuture;

use super::{Container, Lazy};
use crate::config::Config;
use crate::console::Commands;
use crate::error::Result;
use crate::event::Dispatcher;
use crate::exceptions::Exceptions;
use crate::foundation::LogLayers;
use crate::head::HeadConfig;
use crate::http::MiddlewareConfig;
use crate::routing::Routing;
use crate::schedule::Schedule;
use crate::session::Drivers;
use crate::task::Ticks;
use crate::type_map::Erased;
use crate::view::ViewConfig;

pub(super) type Factory = Arc<dyn Fn(Container) -> BoxFuture<'static, Result<Erased>> + Send + Sync>;

pub(super) enum Kind {
    Instance(Erased),
    Singleton(Factory, Lazy<Erased>),
    Transient(Factory),
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Lifetime {
    Singleton,
    Transient,
}

pub(crate) struct Binding {
    pub(super) type_id: TypeId,
    pub(super) name: &'static str,
    /// The provider that registered it, or `None` for the application.
    pub(super) provider: Option<&'static str>,
    pub(super) kind: Kind,
}

/// Declares services and subsystem definitions, in
/// [`ServiceProvider::register`](crate::foundation::ServiceProvider::register).
///
/// The config is final by then, so a provider can decide which services to
/// register, or which implementation to build:
///
/// ```
/// use std::sync::Arc;
/// use laravel::container::Registrar;
/// # pub struct Database;
/// # impl Database { async fn connect(url: &str) -> laravel::Result<Self> { Ok(Database) } }
/// # pub struct Orders;
/// # impl Orders { fn new(database: Arc<Database>) -> Self { Orders } }
/// # pub struct Telescope;
/// pub struct DatabaseConfig { url: String }
/// pub struct TelescopeConfig { enabled: bool }
///
/// fn register(app: &mut Registrar) {
///     if app.config().section::<TelescopeConfig>().enabled {
///         app.instance(Telescope);
///     }
///
///     app.singleton(|app| async move {
///         Database::connect(&app.config().section::<DatabaseConfig>().url).await
///     });
///
///     app.singleton(|app| async move {
///         let database = app.resolve::<Database>().await?;
///         Ok(Orders::new(database))
///     });
/// }
/// ```
pub struct Registrar {
    config: Arc<Config>,
    pub(crate) bindings: Vec<Binding>,
    provider: Option<&'static str>,
    pub(crate) events: Dispatcher,
    pub(crate) sessions: Drivers,
    pub(crate) features: crate::feature::Drivers,
    pub(crate) cache: crate::cache::Drivers,
    pub(crate) mail: crate::mail::Drivers,
    pub(crate) queue: crate::queue::Drivers,
    pub(crate) routing: Routing,
    pub(crate) middleware: MiddlewareConfig,
    pub(crate) views: ViewConfig,
    pub(crate) logging: LogLayers,
    pub(crate) exceptions: Exceptions,
    pub(crate) head: HeadConfig,
    pub(crate) auth: crate::auth::AuthConfig,
    pub(crate) commands: Commands,
    pub(crate) schedule: Schedule,
    pub(crate) ticks: Ticks,
    #[cfg(feature = "database")]
    pub(crate) migrations: crate::db::Migrations,
    /// The crates whose services have been discovered.
    discovered_crates: HashSet<String>,
    /// While a crate is discovered, which of its registrations bound each key, to catch two binding the same one.
    discovering: Option<HashMap<TypeId, &'static str>>,
    /// Keys bound by two discovered registrations in the same crate, as startup errors.
    pub(crate) conflicts: Vec<String>,
}

impl Registrar {
    pub(crate) fn new(config: Arc<Config>) -> Self {
        Self {
            views: ViewConfig::new(&config),
            config,
            bindings: Vec::new(),
            provider: None,
            events: Dispatcher::default(),
            sessions: Drivers::default(),
            features: crate::feature::Drivers::default(),
            cache: crate::cache::Drivers::default(),
            mail: crate::mail::Drivers::default(),
            queue: crate::queue::Drivers::default(),
            routing: Routing::default(),
            middleware: MiddlewareConfig::default(),
            logging: LogLayers::default(),
            exceptions: Exceptions::default(),
            head: HeadConfig::default(),
            auth: crate::auth::AuthConfig::default(),
            commands: Commands::default(),
            schedule: Schedule::default(),
            ticks: Ticks::default(),
            #[cfg(feature = "database")]
            migrations: crate::db::Migrations::default(),
            discovered_crates: HashSet::new(),
            discovering: None,
            conflicts: Vec::new(),
        }
    }

    pub(crate) const fn provider(&mut self, provider: Option<&'static str>) {
        self.provider = provider;
    }

    pub(crate) fn is_bound<T: ?Sized + 'static>(&self) -> bool {
        self.bindings.iter().any(|binding| binding.type_id == TypeId::of::<T>())
    }

    pub(crate) fn register_events(&mut self) {
        let events = std::mem::take(&mut self.events);
        self.instance(events);
    }

    /// The application's configuration, after every config file has run.
    #[must_use]
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Register event listeners before automatic application discovery and application callbacks.
    pub const fn events(&mut self) -> &mut Dispatcher {
        &mut self.events
    }

    /// Register named session factories. Only the selected factory runs, when a request first uses the session.
    pub const fn sessions(&mut self) -> &mut Drivers {
        &mut self.sessions
    }

    /// Register named feature store drivers. Only the selected driver's factory runs, when the
    /// application boots.
    pub const fn features(&mut self) -> &mut crate::feature::Drivers {
        &mut self.features
    }

    /// Register named cache drivers. A driver's factory creates each store that uses the driver
    /// when the store is first used.
    ///
    /// ```
    /// use laravel::{cache::MemoryStore, container::Registrar, foundation::ServiceProvider};
    /// struct Package;
    /// impl ServiceProvider for Package {
    ///     fn register(&self, app: &mut Registrar) {
    ///         app.cache().extend("package", |_app, _definition| async { Ok(MemoryStore::default()) });
    ///     }
    /// }
    /// ```
    pub const fn cache(&mut self) -> &mut crate::cache::Drivers {
        &mut self.cache
    }

    /// Register named mail transports. A driver's factory creates the transport of each mailer
    /// that uses the driver on the mailer's first send.
    ///
    /// ```
    /// use laravel::container::Registrar;
    /// use laravel::foundation::ServiceProvider;
    /// use laravel::mail::{Email, SentMessage, Transport};
    ///
    /// struct Postmark;
    ///
    /// impl Transport for Postmark {
    ///     async fn send(&self, _email: &Email) -> laravel::Result<SentMessage> {
    ///         Ok(SentMessage::default())
    ///     }
    /// }
    ///
    /// struct PostmarkProvider;
    ///
    /// impl ServiceProvider for PostmarkProvider {
    ///     fn register(&self, app: &mut Registrar) {
    ///         app.mail().extend("postmark", |_app, _definition| async { Ok(Postmark) });
    ///     }
    /// }
    /// ```
    pub const fn mail(&mut self) -> &mut crate::mail::Drivers {
        &mut self.mail
    }

    /// Register named queue drivers. A driver's factory creates the driver of each connection
    /// that uses it, when a job is first pushed to the connection or a worker first works it.
    /// See [`Drivers`](crate::queue::Drivers) for writing a driver.
    pub const fn queue(&mut self) -> &mut crate::queue::Drivers {
        &mut self.queue
    }

    /// Register routes and package assets before application routing callbacks.
    pub const fn routing(&mut self) -> &mut Routing {
        &mut self.routing
    }

    /// Configure middleware before application middleware callbacks.
    pub const fn middleware(&mut self) -> &mut MiddlewareConfig {
        &mut self.middleware
    }

    /// Register view engines, namespaces and shared data before application view callbacks.
    pub const fn views(&mut self) -> &mut ViewConfig {
        &mut self.views
    }

    /// Register tracing layers before application logging callbacks.
    pub const fn logging(&mut self) -> &mut LogLayers {
        &mut self.logging
    }

    /// Register error reporting and rendering before application exception callbacks.
    pub const fn exceptions(&mut self) -> &mut Exceptions {
        &mut self.exceptions
    }

    /// Set head defaults and error metadata before application head callbacks, so the
    /// application's settings win.
    pub const fn head(&mut self) -> &mut HeadConfig {
        &mut self.head
    }

    /// Register commands before application command callbacks.
    ///
    /// ```
    /// use laravel::{container::Registrar, foundation::ServiceProvider, console::clap};
    /// #[derive(clap::Parser)]
    /// #[command(name = "package:run")]
    /// struct Run;
    /// #[laravel::console::command]
    /// impl Run { async fn handle(self) {} }
    /// struct Package;
    /// impl ServiceProvider for Package {
    ///     fn register(&self, app: &mut Registrar) {
    ///         app.commands().add::<Run>();
    ///         app.routing().web(|route| { route.get("/package", || async { "hello" }); });
    ///     }
    /// }
    /// ```
    pub const fn commands(&mut self) -> &mut Commands {
        &mut self.commands
    }

    /// Append scheduled tasks before application schedule callbacks.
    ///
    /// ```
    /// use laravel::{container::Registrar, foundation::ServiceProvider};
    /// struct Package;
    /// impl ServiceProvider for Package {
    ///     fn register(&self, app: &mut Registrar) {
    ///         app.schedule().call(|| async {}).name("package:prune").daily();
    ///     }
    /// }
    /// ```
    pub const fn schedule(&mut self) -> &mut Schedule {
        &mut self.schedule
    }

    /// Add ticks, which repeat while the application serves, before the application's.
    ///
    /// ```
    /// use laravel::time::ToSpan;
    /// use laravel::{container::Registrar, foundation::ServiceProvider};
    /// struct Package;
    /// impl ServiceProvider for Package {
    ///     fn register(&self, app: &mut Registrar) {
    ///         app.ticks().every(30.seconds(), || async {}).name("package:refresh");
    ///     }
    /// }
    /// ```
    pub const fn ticks(&mut self) -> &mut Ticks {
        &mut self.ticks
    }

    /// Register a package's migrations, which run with the application's in name order. Build them
    /// with [`migrations!`](crate::db::migrations!), which embeds them in the binary:
    ///
    /// ```ignore
    /// fn register(&self, app: &mut Registrar) {
    ///     app.migrations().add(laravel::db::migrations!("database/migrations"));
    /// }
    /// ```
    #[cfg(feature = "database")]
    pub const fn migrations(&mut self) -> &mut crate::db::Migrations {
        &mut self.migrations
    }

    /// Register a service that's already built.
    pub fn instance<T: Send + Sync + 'static>(&mut self, service: T) -> &mut Self {
        self.instance_as(Arc::new(service))
    }

    /// Register an existing shared service under `T`, including a trait object.
    ///
    /// The key is `T`, not `Arc<T>`. Consumers resolve `T` or take `Inject<T>`.
    /// Later registrations under the same key replace this one.
    ///
    /// ```
    /// use std::sync::Arc;
    /// use laravel::{Application, config::Env};
    /// trait Greeting: Send + Sync { fn text(&self) -> &str; }
    /// struct Hello;
    /// impl Greeting for Hello { fn text(&self) -> &str { "Hello" } }
    /// let app = Application::configure().replace_env(Env::default())
    ///     .with_services(|app| {
    ///         app.instance_as(Arc::new(Hello) as Arc<dyn Greeting>);
    ///     }).create();
    /// laravel::testing::__run(async {
    ///     assert_eq!(app.resolve::<dyn Greeting>().await.text(), "Hello");
    /// });
    /// ```
    pub fn instance_as<T: ?Sized + Send + Sync + 'static>(&mut self, service: Arc<T>) -> &mut Self {
        self.register::<T>(Kind::Instance(Arc::new(service)))
    }

    /// Register a service built anew by an async factory on every resolution.
    ///
    /// Concurrent resolutions run independent factories. Cloning the returned handle
    /// shares that particular instance. A transient binding has no per-request lifetime, but its
    /// factory runs in the context that resolves it, so it sees the request's
    /// [context values](crate::context) and URL. A singleton's factory runs in a context of its
    /// own, and a singleton that stores the service keeps the instance it received when it was built.
    /// Later registrations under the same type replace this one.
    ///
    /// ```
    /// use std::sync::Arc;
    /// use laravel::{Application, config::Env};
    /// struct Report;
    /// let app = Application::configure().replace_env(Env::default())
    ///     .with_services(|services| {
    ///         services.bind(|_| async { Ok(Report) });
    ///     }).create();
    /// laravel::testing::__run(async {
    ///     let first: Arc<Report> = app.resolve::<Report>().await.into();
    ///     let second: Arc<Report> = app.resolve::<Report>().await.into();
    ///     assert!(!Arc::ptr_eq(&first, &second));
    /// });
    /// ```
    pub fn bind<T, F, Fut>(&mut self, factory: F) -> &mut Self
    where
        T: Send + Sync + 'static,
        F: Fn(Container) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<T>> + Send + 'static,
    {
        self.bind_as(move |app| factory(app).map(|built| built.map(Arc::new)))
    }

    /// Register an uncached factory returning a handle, including a trait object.
    ///
    /// The factory runs on every resolution and returns `Arc<T>`, and the key is `T`.
    /// Returning an existing handle deliberately shares it instead of creating a new instance.
    ///
    /// ```
    /// use std::sync::Arc;
    /// use laravel::container::Registrar;
    /// trait Reports: Send + Sync {}
    /// struct Report;
    /// impl Reports for Report {}
    /// fn register(app: &mut Registrar) {
    ///     app.bind_as(|_| async { Ok(Arc::new(Report) as Arc<dyn Reports>) });
    /// }
    /// ```
    pub fn bind_as<T, F, Fut>(&mut self, factory: F) -> &mut Self
    where
        T: ?Sized + Send + Sync + 'static,
        F: Fn(Container) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Arc<T>>> + Send + 'static,
    {
        self.factory(factory, Lifetime::Transient)
    }

    /// Register a service built by an async factory the first time it's
    /// resolved, then shared. The factory resolves the services it depends
    /// on from the [`Container`] it's given, whatever order they were
    /// registered in. When the factory fails, the next resolution calls it again.
    ///
    /// Registering the same type again replaces the registration, so a later provider,
    /// such as the application's own, can swap a package's service.
    pub fn singleton<T, F, Fut>(&mut self, factory: F) -> &mut Self
    where
        T: Send + Sync + 'static,
        F: Fn(Container) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<T>> + Send + 'static,
    {
        self.singleton_as(move |app| factory(app).map(|built| built.map(Arc::new)))
    }

    /// Register a shared service built on first resolution, including a trait object.
    ///
    /// The factory returns `Arc<T>` and the key is `T`. The factory may resolve a concrete
    /// singleton and return its handle as a trait object without rebuilding it.
    /// The trait must support dynamic dispatch and be `Send + Sync + 'static`.
    ///
    /// ```
    /// use std::sync::Arc;
    /// use laravel::{Application, config::Env, container::Inject};
    /// trait Greeting: Send + Sync { fn text(&self) -> &str; }
    /// struct Hello;
    /// impl Greeting for Hello { fn text(&self) -> &str { "Hello" } }
    /// let app = Application::configure().replace_env(Env::default())
    ///     .with_services(|app| {
    ///         app.singleton(|_| async { Ok(Hello) });
    ///         app.singleton_as(|app| async move {
    ///             Ok(app.resolve::<Hello>().await? as Arc<dyn Greeting>)
    ///         });
    ///     }).with_routing(|routing, _| {
    ///         routing.routes(|route| {
    ///             route.get("/", |greeting: Inject<dyn Greeting>| async move {
    ///                 greeting.text().to_owned()
    ///             });
    ///         });
    ///     }).create();
    /// laravel::testing::__run(async {
    ///     use laravel::testing::MakesHttpRequests;
    ///     app.get("/").await.assert_see("Hello");
    /// });
    /// ```
    pub fn singleton_as<T, F, Fut>(&mut self, factory: F) -> &mut Self
    where
        T: ?Sized + Send + Sync + 'static,
        F: Fn(Container) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Arc<T>>> + Send + 'static,
    {
        self.factory(factory, Lifetime::Singleton)
    }

    fn factory<T, F, Fut>(&mut self, factory: F, lifetime: Lifetime) -> &mut Self
    where
        T: ?Sized + Send + Sync + 'static,
        F: Fn(Container) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Arc<T>>> + Send + 'static,
    {
        let factory: Factory = Arc::new(move |container| {
            let built = factory(container);
            Box::pin(async move { Ok(Arc::new(built.await?) as Erased) })
        });

        self.register::<T>(match lifetime {
            Lifetime::Singleton => Kind::Singleton(factory, Lazy::default()),
            Lifetime::Transient => Kind::Transient(factory),
        })
    }

    /// Register this crate's [`#[singleton]`](macro@super::singleton) functions and [`#[derive(Service)]`](derive@super::Service)
    /// types, its [`#[listener]`](crate::event::listener) functions, its
    /// [command functions](macro@crate::console::command), and its
    /// [`#[schedule::tasks]`](macro@crate::schedule::tasks) functions.
    ///
    /// Applications discover the `app` crate automatically. They register its services after
    /// providers register theirs and before `with_services` callbacks, and its listeners as
    /// [`Dispatcher::discover`] describes. To opt in, pass `env!("CARGO_CRATE_NAME")` from a
    /// package's provider, or from an application with a custom library name. Each crate is
    /// discovered once. If two of a crate's services register under the same type, the
    /// application doesn't start.
    ///
    /// ```
    /// use laravel::{container::Registrar, foundation::ServiceProvider};
    /// struct BillingServiceProvider;
    /// impl ServiceProvider for BillingServiceProvider {
    ///     fn register(&self, app: &mut Registrar) {
    ///         app.discover(env!("CARGO_CRATE_NAME"));
    ///     }
    /// }
    /// ```
    pub fn discover(&mut self, crate_name: &str) -> &mut Self {
        self.discover_services(crate_name);
        self.events.discover(crate_name);
        self.commands.discover(crate_name);
        self.schedule.discover(crate_name, &self.config);

        self
    }

    pub(crate) fn discover_services(&mut self, crate_name: &str) {
        if !self.discovered_crates.insert(crate_name.to_owned()) {
            return;
        }

        let mut services: Vec<_> = inventory::iter::<__Registration>
            .into_iter()
            .filter(|service| service.crate_name == crate_name)
            .collect();
        services.sort_unstable_by_key(|service| (service.name)());

        let provider = self.provider;
        self.discovering = Some(HashMap::new());
        for service in services {
            self.provider = Some((service.name)());
            (service.register)(self);
        }
        self.discovering = None;
        self.provider = provider;
    }

    /// Register a discovered service's factory, returning a handle to add its contracts.
    #[doc(hidden)]
    pub fn __service<T, F, Fut>(&mut self, factory: F, transient: bool) -> __Service<'_, T>
    where
        T: Send + Sync + 'static,
        F: Fn(Container) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<T>> + Send + 'static,
    {
        let lifetime = if transient {
            Lifetime::Transient
        } else {
            Lifetime::Singleton
        };
        self.factory(move |app| factory(app).map(|built| built.map(Arc::new)), lifetime);

        __Service {
            registrar: self,
            lifetime,
            service: PhantomData,
        }
    }

    fn register<T: ?Sized + 'static>(&mut self, kind: Kind) -> &mut Self {
        let binding = Binding {
            type_id: TypeId::of::<T>(),
            name: type_name::<T>(),
            provider: self.provider,
            kind,
        };

        if let (Some(discovering), Some(registered_by)) = (&mut self.discovering, self.provider)
            && let Some(previous) = discovering.insert(binding.type_id, registered_by)
        {
            self.conflicts.push(format!(
                "`{}` is registered by both `{previous}` and `{registered_by}`",
                binding.name
            ));
        }

        match self
            .bindings
            .iter_mut()
            .find(|existing| existing.type_id == binding.type_id)
        {
            Some(existing) => *existing = binding,
            None => self.bindings.push(binding),
        }

        self
    }
}

impl fmt::Debug for Registrar {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Registrar")
            .field(
                "services",
                &self.bindings.iter().map(|binding| binding.name).collect::<Vec<_>>(),
            )
            .finish_non_exhaustive()
    }
}

/// A discovered service's registration, for adding the trait contracts it's also registered under.
#[doc(hidden)]
pub struct __Service<'a, T> {
    registrar: &'a mut Registrar,
    lifetime: Lifetime,
    service: PhantomData<fn() -> T>,
}

impl<T> fmt::Debug for __Service<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("__Service")
            .field("service", &std::any::type_name::<T>())
            .field("lifetime", &self.lifetime)
            .finish_non_exhaustive()
    }
}

impl<T: Send + Sync + 'static> __Service<'_, T> {
    /// Resolve `C` through the service, using the same lifetime.
    #[doc(hidden)]
    pub fn __contract<C: ?Sized + Send + Sync + 'static>(&mut self, coerce: fn(Arc<T>) -> Arc<C>) -> &mut Self {
        self.registrar.factory(
            move |app| async move { Ok(coerce(app.resolve::<T>().await?)) },
            self.lifetime,
        );

        self
    }
}

/// A discovered service: what [`Registrar::discover`] registers for its crate.
#[doc(hidden)]
#[derive(Debug)]
pub struct __Registration {
    pub crate_name: &'static str,
    pub name: fn() -> &'static str,
    pub register: fn(&mut Registrar),
}
inventory::collect!(__Registration);
