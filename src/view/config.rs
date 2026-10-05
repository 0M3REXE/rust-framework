//! Configuring views: engines, namespaces, and data shared with every view.

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use serde::Serialize;
use serde_json::{Map, Value};

use super::{Engine, ViewFinder, ViewSource};
use crate::config::Config;

/// Configures views, in a service provider's `views` hook or with
/// [`with_views`](crate::foundation::ApplicationBuilder::with_views):
/// PHP Laravel's `View` facade, at boot.
///
/// ```
/// use laravel::config::Config;
/// use laravel::view::ViewConfig;
///
/// fn views(views: &mut ViewConfig, config: &Config) {
///     views
///         .share("app_name", &config.app.name)
///         .namespace("billing", "vendor/billing/resources/views");
/// }
/// ```
pub struct ViewConfig {
    engines: Vec<(String, Arc<dyn Engine>)>,
    namespaces: BTreeMap<String, ViewSource>,
    shared: Map<String, Value>,
    base_path: PathBuf,
}

impl ViewConfig {
    pub(crate) fn new(config: &Config) -> Self {
        let mut views = Self {
            engines: Vec::new(),
            namespaces: BTreeMap::new(),
            shared: Map::new(),
            base_path: config.app.base_path.clone(),
        };

        #[cfg(feature = "minijinja")]
        views.engine("html", super::MiniJinja::new());

        // As PHP Laravel shares `$errors` with every view, so templates can
        // check a field's without checking for `errors` first.
        views
            .shared
            .insert("errors".to_owned(), serde_json::Value::Object(Map::new()));

        views
    }

    /// Render views with this extension, such as `"twig"`, through an
    /// engine, replacing any engine for it. A view whose name has no
    /// extension is looked for with the latest engine's extension first,
    /// as with PHP Laravel's `View::addExtension`.
    pub fn engine(&mut self, extension: &str, engine: impl Engine) -> &mut Self {
        let extension = extension.trim_start_matches('.').to_owned();
        self.engines.retain(|(existing, _)| *existing != extension);
        self.engines.insert(0, (extension, Arc::new(engine)));
        self
    }

    /// Find views named `namespace::name` in a directory, or in files
    /// embedded with [`embed!`](crate::embed!), as a package's are:
    /// PHP Laravel's `loadViewsFrom`. A relative directory is in the
    /// application's base path.
    ///
    /// ```
    /// # use laravel::view::ViewConfig;
    /// fn views(views: &mut ViewConfig) {
    ///     // `mail::receipt` is `resources/mail/receipt.html`.
    ///     views.namespace("mail", "resources/mail");
    /// }
    /// ```
    ///
    /// A package embeds its views, so a deployed binary has them:
    /// `views.namespace("billing", laravel::embed!("resources/views"))`.
    pub fn namespace(&mut self, namespace: &str, source: impl Into<ViewSource>) -> &mut Self {
        let source = match source.into() {
            ViewSource::Directory(directory) if directory.is_relative() => {
                ViewSource::Directory(self.base_path.join(directory))
            }
            source => source,
        };
        self.namespaces.insert(namespace.to_owned(), source);
        self
    }

    /// Share a value with every view the application renders, under the
    /// given name: PHP Laravel's `View::share`. A view's own data takes its
    /// place when they have the same name.
    ///
    /// To share data with the views of one request, such as the signed-in
    /// user, call [`view::share`](super::share) from a middleware instead.
    ///
    /// # Panics
    ///
    /// Panics when the value can't be serialized, such as a map whose keys
    /// aren't strings.
    #[track_caller]
    pub fn share(&mut self, key: &str, value: impl Serialize) -> &mut Self {
        let value = match serde_json::to_value(value) {
            Ok(value) => value,
            Err(error) => panic!("the shared view data `{key}` can't be serialized: {error}"),
        };
        self.shared.insert(key.to_owned(), value);
        self
    }

    /// The extensions views are looked for with, in order.
    pub fn extensions(&self) -> impl Iterator<Item = &str> {
        self.engines.iter().map(|(extension, _)| extension.as_str())
    }

    /// Freeze the configuration, for the application.
    pub(crate) fn build(self, config: &Config) -> Views {
        let extensions = self.engines.iter().map(|(extension, _)| extension.clone()).collect();
        let finder = ViewFinder::new(
            config.app.resource_path("views"),
            self.namespaces,
            extensions,
            config.app.debug,
        );

        Views {
            engines: self.engines,
            finder: Arc::new(finder),
            shared: Arc::new(self.shared),
        }
    }
}

impl fmt::Debug for ViewConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ViewConfig")
            .field("extensions", &self.extensions().collect::<Vec<_>>())
            .field("namespaces", &self.namespaces)
            .field("shared", &self.shared.keys().collect::<Vec<_>>())
            .finish()
    }
}

/// An application's views, as configured.
pub(crate) struct Views {
    engines: Vec<(String, Arc<dyn Engine>)>,
    pub(super) finder: Arc<ViewFinder>,
    pub(super) shared: Arc<Map<String, Value>>,
}

impl Views {
    pub(super) fn engine(&self, extension: &str) -> Option<&dyn Engine> {
        self.engines
            .iter()
            .find(|(existing, _)| existing == extension)
            .map(|(_, engine)| &**engine)
    }
}

impl fmt::Debug for Views {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Views")
            .field("finder", &self.finder)
            .field("shared", &self.shared.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}
