#![cfg(feature = "minijinja")]

use std::panic::AssertUnwindSafe;

use laravel::Application;
use laravel::config::Env;
use laravel::container::Registrar;
use laravel::foundation::{ApplicationBuilder, ServiceProvider};
use laravel::head::schema::Thing;
use laravel::head::{self, Head};
use laravel::routing::Router;
use laravel::testing::{MakesHttpRequests, TestResponse};
use laravel::view::{View, view};

use crate::support::TempDir;

const PAGE: (&str, &str) = ("resources/views/page.html", "{{ head() }}");
const NOT_FOUND: (&str, &str) = ("resources/views/errors/404.html", "{{ head() }}");

fn configure(name: &str, debug: bool) -> (TempDir, ApplicationBuilder) {
    let root = TempDir::with_files(&format!("head-{name}"), &[PAGE, NOT_FOUND]);
    let builder = Application::configure()
        .replace_env(Env::from_iter([
            ("APP_BASE_PATH", root.to_str().unwrap()),
            ("APP_NAME", "Laravel"),
            ("APP_DEBUG", if debug { "true" } else { "false" }),
        ]))
        .with_head(|head, config| {
            let name = &config.app.name;
            head.defaults(Head::new().title(name).title_suffix(format!(" · {name}")).canonical());
        });

    (root, builder)
}

trait AssertText {
    fn assert_text(&self, expected: &str) -> &Self;
}

impl AssertText for TestResponse {
    #[track_caller]
    fn assert_text(&self, expected: &str) -> &Self {
        assert_eq!(self.text(), expected);
        self
    }
}

fn page() -> View {
    view("page", ())
}

async fn post() -> View {
    head::merge(Head::new().title("Hello World").description("The first post."));

    page()
}

#[tokio::test]
async fn layouts_render_the_defaults_and_a_handlers_metadata() {
    let (_root, builder) = configure("handler", false);
    let app = builder
        .with_routing(|routing, _| {
            routing.routes(|route: &mut Router| {
                route.get("/", || async { page() });
                route.get("/posts/{post}", post);
            });
        })
        .create();

    app.get("/").await.assert_ok().assert_text(concat!(
        "<title>Laravel</title>\n",
        r#"<link rel="canonical" href="http://localhost">"#,
    ));
    app.get("/posts/1?page=2").await.assert_ok().assert_text(concat!(
        "<title>Hello World · Laravel</title>\n",
        r#"<meta name="description" content="The first post.">"#,
        "\n",
        r#"<link rel="canonical" href="http://localhost/posts/1">"#,
    ));
    app.get("/posts/1/")
        .await
        .assert_ok()
        .assert_see_html(r#"<link rel="canonical" href="http://localhost/posts/1">"#);
}

#[tokio::test]
async fn outside_a_request_the_head_renders_the_defaults_without_a_canonical_link() {
    let (_root, builder) = configure("outside", false);
    let app = builder.create();

    let rendered = app.scope(async || page().render().unwrap().into_string()).await;

    assert_eq!(rendered, "<title>Laravel</title>");
}

#[tokio::test]
async fn merging_outside_a_request_panics_with_the_helpers_name() {
    let (_root, builder) = configure("merge-outside", false);
    let app = builder.create();

    let panic = app
        .scope(async || std::panic::catch_unwind(AssertUnwindSafe(|| head::merge(Head::new()))))
        .await
        .unwrap_err();

    assert_eq!(
        panic.downcast_ref::<&str>().copied(),
        Some("`laravel::head::merge()` can only be used while the application handles a request")
    );
}

struct PackageHead;

impl ServiceProvider for PackageHead {
    fn register(&self, app: &mut Registrar) {
        app.head().defaults(
            Head::new()
                .title("Package")
                .description("From the package.")
                .theme_color("#ffffff"),
        );
    }
}

#[tokio::test]
async fn the_applications_defaults_merge_over_a_packages() {
    let (_root, builder) = configure("package", false);
    let app = builder
        .with_providers(|providers| {
            providers.add(PackageHead);
        })
        .with_head(|head, _| {
            head.defaults(Head::new().description("From the application."));
        })
        .with_routing(|routing, _| {
            routing.routes(|route: &mut Router| {
                route.get("/", || async { page() });
            });
        })
        .create();

    app.get("/").await.assert_ok().assert_text(concat!(
        "<title>Laravel</title>\n",
        r#"<meta name="description" content="From the application.">"#,
        "\n",
        r#"<link rel="canonical" href="http://localhost">"#,
        "\n",
        r##"<meta name="theme-color" content="#ffffff">"##,
    ));
}

async fn invalid_schema() -> View {
    head::merge(Head::new().title("Event").schema(Thing::new("Event").set("name", "")));

    page()
}

#[tokio::test]
async fn invalid_schemas_fail_the_render_in_debug_mode() {
    let (_root, builder) = configure("schema-debug", true);
    let app = builder
        .with_routing(|routing, _| {
            routing.routes(|route: &mut Router| {
                route.get("/event", invalid_schema);
            });
        })
        .create();

    app.get("/event")
        .await
        .assert_server_error()
        .assert_see("the `Event` schema has an empty string at `name`");
}

#[tokio::test]
async fn invalid_schemas_are_left_out_outside_debug_mode() {
    let (lines, _guard) = crate::logging::Lines::capture();
    let (_root, builder) = configure("schema", false);
    let app = builder
        .with_routing(|routing, _| {
            routing.routes(|route: &mut Router| {
                route.get("/event", invalid_schema);
            });
        })
        .create();

    app.get("/event").await.assert_ok().assert_text(concat!(
        "<title>Event · Laravel</title>\n",
        r#"<link rel="canonical" href="http://localhost/event">"#,
    ));

    let warnings: Vec<_> = lines
        .json()
        .into_iter()
        .filter(|line| line["fields"]["message"] == "a JSON-LD schema was left out of the head")
        .collect();
    assert_eq!(warnings.len(), 1);
    assert_eq!(
        warnings[0]["fields"]["problem"],
        "the `Event` schema has an empty string at `name`"
    );
}
