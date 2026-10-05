//! The `web` group's middleware: encrypted cookies, sessions, forgery
//! protection, and the global input and proxy middleware.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use laravel::config::session::Driver;
use laravel::config::{Config, Env};
use laravel::crypt::{Cipher, Encrypter};
use laravel::http::middleware::{Middleware, Next, PreventRequestForgery, TrimStrings};
use laravel::http::{HeaderValue, IntoResponse, Json, Response, header};
use laravel::routing::Router;
use laravel::session::{ArrayStore, SessionStore, StartSession};
use laravel::testing::MakesHttpRequests;
use laravel::testing::{TestRequest, TestResponse};
use laravel::{Application, Redirect, Request};
use rstest::rstest;
use serde_json::json;

fn key() -> String {
    Encrypter::generate_key(Cipher::Aes256Cbc)
}

fn configure(config: &mut Config, driver: Driver) {
    config.app.key = Some(key());
    config.session.driver = driver;
    config.session.files = std::env::temp_dir().join(format!("laravel-sessions-{}", std::process::id()));
}

async fn remember(request: Request) -> laravel::Result<Redirect> {
    let session = request.session()?;
    session.put("name", request.string("name").unwrap_or_default());
    session.flash("status", "Saved!");

    Ok(Redirect::to("/show"))
}

async fn show(request: Request) -> laravel::Result<Json<serde_json::Value>> {
    let session = request.session()?;

    Ok(Json(json!({
        "name": session.get::<String>("name"),
        "status": session.get::<String>("status"),
    })))
}

async fn set_cookie() -> Response {
    (
        [(header::SET_COOKIE, HeaderValue::from_static("theme=dark; Path=/"))],
        "set",
    )
        .into_response()
}

async fn read_cookie(request: Request) -> String {
    request.cookie("theme").unwrap_or_else(|| "none".to_owned())
}

async fn queue_cookie() -> &'static str {
    laravel::cookies().queue(("theme", "dark"));
    "queued"
}

async fn queue_cookie_then_fail() -> laravel::Result<()> {
    laravel::cookies().queue(("theme", "dark"));
    Err(laravel::abort(422))
}

async fn read_jar() -> String {
    laravel::cookies().get("theme").unwrap_or_else(|| "none".to_owned())
}

async fn echo(request: Request) -> Json<serde_json::Value> {
    Json(serde_json::Value::Object(request.all().clone()))
}

fn routes(route: &mut Router) {
    route.post("/remember", remember);
    route.get("/show", show);
    route.get("/previous", |request: Request| async move {
        Ok::<_, laravel::Error>(request.session()?.previous_url().unwrap_or_default())
    });
    route.post("/go-back", || async { Redirect::back() });
    route.get("/has-session", |request: Request| async move {
        request.session().is_ok().to_string()
    });
    route.post("/logout-twice", |request: Request| async move {
        let session = request.session()?;
        session.invalidate()?;
        session.invalidate()
    });
    route.post("/regenerate-then-logout", |request: Request| async move {
        let session = request.session()?;
        session.regenerate()?;
        session.invalidate()
    });
    route.get("/cookie", set_cookie);
    route.get("/theme", read_cookie);
    route.get("/queue", queue_cookie);
    route.get("/queue-then-fail", queue_cookie_then_fail);
    route.get("/queue-then-panic", || async {
        laravel::cookies().queue(("theme", "dark"));
        panic!("the handler failed");
        #[expect(unreachable_code, reason = "the handler's response type")]
        "unreachable"
    });
    route.get("/jar", read_jar);
    route.get("/queue-unusual", || async {
        laravel::cookies().queue(("theme", "dark; café+"));
        "queued"
    });
    route.get("/forget", || async { laravel::cookies().forget("theme") });
    route.post("/echo", echo);
    route.get("/token", |request: Request| async move {
        Ok::<_, laravel::Error>(request.session()?.token())
    });
    route.post("/webhooks/stripe", || async { "received" });
    route.get("/url", || async { laravel::url("/home") });
    route.post("/saved", || async {
        Redirect::to("/show").with("status", "Saved with the redirect!")
    });
}

fn app(driver: Driver) -> Application {
    Application::configure()
        .with_env(Env::default())
        .with_config(move |config, _| configure(config, driver))
        .with_routing(|routing, _| {
            routing.web(routes).api(|route| {
                route.get("/queue", queue_cookie);
                route.get("/has-session", |request: Request| async move {
                    request.session().is_ok().to_string()
                });
                route.get("/remember", |request: Request| async move {
                    request.session()?.put("name", "Taylor");
                    Ok::<_, laravel::Error>("remembered")
                });
            });
        })
        .with_middleware(|middleware, _| {
            middleware.replace(PreventRequestForgery::new().except(["webhooks/*"]));
        })
        .create()
}

/// Store a name and flash a status, as the first request of a session.
async fn remember_taylor(app: &Application) -> TestResponse {
    app.post("/remember").json(&json!({ "name": "Taylor" })).await
}

#[rstest]
#[case::array(Driver::Array)]
#[case::file(Driver::File)]
#[case::cookie(Driver::Cookie)]
#[tokio::test]
async fn sessions_persist_to_the_next_request(#[case] driver: Driver) {
    let app = app(driver);
    let first = remember_taylor(&app).await;

    app.get("/show")
        .with_cookies_from(&first)
        .await
        .assert_json(json!({ "name": "Taylor", "status": "Saved!" }));
}

#[rstest]
#[case::array(Driver::Array)]
#[case::file(Driver::File)]
#[case::cookie(Driver::Cookie)]
#[tokio::test]
async fn sessions_expire_after_their_lifetime(#[case] driver: Driver) {
    let app = app(driver);
    let first = remember_taylor(&app).await;

    // The default lifetime is two hours.
    app.travel(Duration::from_secs(121 * 60));
    app.get("/show")
        .with_cookies_from(&first)
        .await
        .assert_json_path("name", serde_json::Value::Null);
}

#[rstest]
#[case::array(Driver::Array)]
#[case::file(Driver::File)]
#[case::cookie(Driver::Cookie)]
#[tokio::test]
async fn sessions_keep_values_with_semicolons_and_non_ascii_text(#[case] driver: Driver) {
    let app = app(driver);
    let first = app.post("/remember").json(&json!({ "name": "Café; ¿qué?" })).await;

    app.get("/show")
        .with_cookies_from(&first)
        .await
        .assert_json(json!({ "name": "Café; ¿qué?", "status": "Saved!" }));
}

#[tokio::test]
async fn a_semicolon_in_the_url_doesnt_end_a_cookie_session() {
    // The session remembers the URL as the previous one. A link to such a
    // URL from another site mustn't be able to log a user out.
    let app = app(Driver::Cookie);
    let first = remember_taylor(&app).await;
    let visit = app.get("/show?x;y").with_cookies_from(&first).await;

    app.get("/show")
        .with_cookies_from(&visit)
        .await
        .assert_json(json!({ "name": "Taylor", "status": null }));
}

#[tokio::test]
async fn queued_cookies_keep_values_with_semicolons_and_non_ascii_text() {
    let app = app(Driver::Array);
    let response = app.get("/queue-unusual").await;

    app.get("/jar")
        .with_cookies_from(&response)
        .await
        .assert_see("dark; café+");
}

/// A store of the application's own: memory, counting its writes.
#[derive(Clone, Default)]
struct CountingStore {
    sessions: ArrayStore,
    writes: Arc<AtomicUsize>,
}

impl SessionStore for CountingStore {
    async fn read(&self, id: &str, lifetime: Duration) -> laravel::Result<Option<String>> {
        self.sessions.read(id, lifetime).await
    }

    async fn write(&self, id: &str, payload: String, lifetime: Duration) -> laravel::Result<()> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        self.sessions.write(id, payload, lifetime).await
    }

    async fn destroy(&self, id: &str) -> laravel::Result<()> {
        self.sessions.destroy(id).await
    }
}

#[tokio::test]
async fn sessions_can_be_kept_in_a_store_of_the_apps_own() {
    let store = CountingStore::default();
    let app = Application::configure()
        // The file driver is configured, but the app's store wins.
        .with_config(|config, _| configure(config, Driver::File))
        .with_routing(|routing, _| {
            routing.web(routes);
        })
        .with_middleware({
            let store = store.clone();
            move |middleware, _| {
                middleware.replace(StartSession::with_store(store));
            }
        })
        .create();

    let first = remember_taylor(&app).await;
    app.get("/show")
        .with_cookies_from(&first)
        .await
        .assert_json(json!({ "name": "Taylor", "status": "Saved!" }));

    assert_eq!(store.writes.load(Ordering::SeqCst), 2);
}

#[rstest]
#[case::array(Driver::Array)]
#[case::cookie(Driver::Cookie)]
#[tokio::test]
async fn redirects_flash_data_to_the_next_request(#[case] driver: Driver) {
    let app = app(driver);
    let saved = app.post("/saved").await;
    saved.assert_redirect_to("/show");

    let next = app.get("/show").with_cookies_from(&saved).await;
    next.assert_json(json!({ "status": "Saved with the redirect!" }));

    app.get("/show")
        .with_cookies_from(&next)
        .await
        .assert_json(json!({ "status": null }));
}

#[tokio::test]
async fn redirects_flash_nothing_without_a_session() {
    let app = Application::configure()
        .with_env(Env::default())
        .with_config(|config, _| configure(config, Driver::Array))
        .with_routing(|routing, _| {
            routing.api(|route| {
                route.get("/saved", || async { Redirect::to("/").with("status", "Lost") });
            });
        })
        .create();

    // The data has nowhere to go: the redirect still happens, and the kernel logs a warning.
    app.get("/api/saved").await.assert_redirect_to("/");
}

#[rstest]
#[case::array(Driver::Array)]
#[case::file(Driver::File)]
#[case::cookie(Driver::Cookie)]
#[tokio::test]
async fn flash_data_is_gone_the_request_after(#[case] driver: Driver) {
    let app = app(driver);
    let first = remember_taylor(&app).await;
    let second = app.get("/show").with_cookies_from(&first).await;

    app.get("/show")
        .with_cookies_from(&second)
        .await
        .assert_json(json!({ "name": "Taylor", "status": null }));
}

#[rstest]
#[case::invalidated_twice("/logout-twice")]
#[case::regenerated_then_invalidated("/regenerate-then-logout")]
#[tokio::test]
async fn invalidated_sessions_cant_be_used_again(#[case] logout: &str) {
    let app = app(Driver::File);
    let login = remember_taylor(&app).await;

    app.post(logout).with_cookies_from(&login).await.assert_ok();

    app.get("/show")
        .with_cookies_from(&login)
        .await
        .assert_json(json!({ "name": null, "status": null }));
}

#[tokio::test]
async fn the_previous_url_is_the_page_before_this_one() {
    let app = app(Driver::Array);
    let first = app.get("/show").await;

    let second = app.get("/previous").with_cookies_from(&first).await;
    second.assert_see("http://localhost/show");

    // Without a `Referer`, back goes to the last page the session saw.
    app.post("/go-back")
        .with_cookies_from(&second)
        .await
        .assert_redirect_to("/previous");
}

#[tokio::test]
async fn sessions_are_there_in_the_web_group_only() {
    let app = app(Driver::Array);

    app.get("/has-session").await.assert_see("true");
    app.get("/api/has-session").await.assert_see("false");

    let response = app.get("/api/remember").await;
    response.assert_server_error();
    let error = response.error().unwrap().to_string();
    assert!(error.contains("only routes in the `web` group have one"), "{error}");
}

#[rstest]
#[case::array(Driver::Array)]
#[case::file(Driver::File)]
#[case::cookie(Driver::Cookie)]
#[tokio::test]
async fn tests_start_sessions_with_values_and_assert_what_they_saved(#[case] driver: Driver) {
    let app = app(driver);

    app.get("/show")
        .with_session(json!({ "name": "Abigail", "cart.items": [1, 2] }))
        .await
        .assert_json(json!({ "name": "Abigail", "status": null }))
        .assert_session_has("cart.items.1", 2);

    // Flashed for the next request, as a redirect's status message is.
    remember_taylor(&app)
        .await
        .assert_session_has("name", "Taylor")
        .assert_session_has("status", "Saved!")
        .assert_session_missing("cart");
    app.post("/saved")
        .await
        .assert_session_has("status", "Saved with the redirect!");
}

#[tokio::test]
#[should_panic(expected = "the route has no session")]
async fn session_assertions_need_a_session() {
    app(Driver::Array)
        .get("/api/queue")
        .await
        .assert_session_missing("anything");
}

#[tokio::test]
async fn the_browser_only_sees_encrypted_cookies() {
    let response = app(Driver::Array).get("/cookie").await;

    assert_ne!(response.cookie("theme").unwrap(), "dark");
}

#[tokio::test]
async fn encrypted_cookies_are_decrypted() {
    let app = app(Driver::Array);
    let theme = app.get("/cookie").await.cookie("theme").unwrap();

    app.get("/theme").cookie("theme", &theme).await.assert_see("dark");
}

#[tokio::test]
async fn unencrypted_cookies_are_dropped() {
    app(Driver::Array)
        .get("/theme")
        .cookie("theme", "dark")
        .await
        .assert_see("none");
}

#[tokio::test]
async fn values_encrypted_for_another_cookie_are_dropped() {
    let app = app(Driver::Array);
    let session = app.get("/cookie").await.cookie("laravel_session").unwrap();

    app.get("/theme").cookie("theme", &session).await.assert_see("none");
}

#[tokio::test]
async fn queued_cookies_are_sent_encrypted() {
    let app = app(Driver::Array);
    let theme = app.get("/queue").await.cookie("theme").unwrap();

    assert_ne!(theme, "dark");
    app.get("/jar").cookie("theme", &theme).await.assert_see("dark");
}

#[tokio::test]
async fn queued_cookies_are_sent_with_errors() {
    let response = app(Driver::Array).get("/queue-then-fail").await;

    response.assert_unprocessable();
    assert!(response.cookie("theme").is_some());
}

#[tokio::test]
async fn queued_cookies_are_sent_encrypted_after_a_panic() {
    let app = app(Driver::Array);
    let response = app.get("/queue-then-panic").await;

    response.assert_server_error();
    let theme = response.cookie("theme").unwrap();
    assert_ne!(theme, "dark");
    app.get("/jar").cookie("theme", &theme).await.assert_see("dark");
}

/// Queues a cookie after the `web` group's middleware have returned.
struct QueueAfterResponse;

impl Middleware for QueueAfterResponse {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        let response = next.run(request).await;
        laravel::cookies().queue(("theme", "dark"));
        Ok(response)
    }
}

#[tokio::test]
async fn cookies_queued_by_outer_middleware_are_sent_encrypted() {
    let app = Application::configure()
        .with_env(Env::default())
        .with_config(|config, _| configure(config, Driver::Array))
        .with_routing(|routing, _| {
            routing.web(routes).api(|route| {
                route.get("/queue", queue_cookie);
            });
        })
        .with_middleware(|middleware, _| {
            middleware.append(QueueAfterResponse);
        })
        .create();

    let theme = app.get("/show").await.cookie("theme").unwrap();
    assert_ne!(theme, "dark");
    app.get("/jar").cookie("theme", &theme).await.assert_see("dark");

    // Without the `web` group, cookies are sent as they are.
    assert_eq!(app.get("/api/queue").await.cookie("theme").as_deref(), Some("dark"));
}

#[tokio::test]
async fn queued_cookies_are_sent_without_the_web_group() {
    let response = app(Driver::Array).get("/api/queue").await;

    assert_eq!(response.cookie("theme").as_deref(), Some("dark"));
}

#[tokio::test]
async fn forgotten_cookies_expire() {
    let response = app(Driver::Array).get("/forget").await;
    let set_cookie = response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find(|value| value.starts_with("theme="))
        .unwrap();

    assert!(set_cookie.contains("Max-Age=0"), "{set_cookie}");
}

/// A cross-site request: one without the browser's same-origin header.
fn cross_site(app: &Application) -> TestRequest {
    app.post("/echo").header("sec-fetch-site", "cross-site")
}

#[tokio::test]
async fn same_origin_writes_are_allowed() {
    app(Driver::Array).post("/echo").await.assert_ok();
}

#[tokio::test]
async fn cross_site_writes_without_the_csrf_token_are_rejected() {
    cross_site(&app(Driver::Array))
        .await
        .assert_status(419)
        .assert_see("CSRF token mismatch.");
}

#[tokio::test]
async fn cross_site_writes_with_the_xsrf_token_are_allowed() {
    let app = app(Driver::Array);
    let page = app.get("/show").await;
    let xsrf = page.cookie("XSRF-TOKEN").unwrap();

    cross_site(&app)
        .with_cookies_from(&page)
        .header("x-xsrf-token", &xsrf)
        .await
        .assert_ok();
}

#[tokio::test]
async fn cross_site_writes_with_a_forged_xsrf_token_are_rejected() {
    let app = app(Driver::Array);
    let page = app.get("/show").await;

    cross_site(&app)
        .with_cookies_from(&page)
        .header("x-xsrf-token", "forged")
        .await
        .assert_status(419);
}

#[tokio::test]
async fn the_token_field_comes_before_the_headers() {
    // Like PHP Laravel, so a form's fresh `_token` wins over a header pinned
    // when the page loaded, such as htmx's `hx-headers`, after a login
    // regenerates the token.
    let app = app(Driver::Array);
    let page = app.get("/token").await;
    let token = page.text();

    cross_site(&app)
        .with_cookies_from(&page)
        .header("x-csrf-token", "stale")
        .form(&[("_token", token.as_str())])
        .await
        .assert_ok();

    cross_site(&app)
        .with_cookies_from(&page)
        .header("x-csrf-token", &token)
        .form(&[("_token", "")])
        .await
        .assert_ok();
}

#[tokio::test]
async fn the_xsrf_header_only_accepts_the_xsrf_cookie() {
    let app = app(Driver::Array);
    let page = app.get("/show").await;
    let session = page.cookie("laravel_session").unwrap();

    cross_site(&app)
        .with_cookies_from(&page)
        .header("x-xsrf-token", &session)
        .await
        .assert_status(419);
}

#[tokio::test]
async fn excepted_paths_skip_forgery_protection() {
    app(Driver::Array)
        .post("/webhooks/stripe")
        .header("sec-fetch-site", "cross-site")
        .await
        .assert_ok();
}

#[tokio::test]
async fn same_site_writes_need_a_token_unless_allowed() {
    let same_site = |app: &Application| app.post("/echo").header("sec-fetch-site", "same-site");

    same_site(&app(Driver::Array)).await.assert_status(419);

    let allowing = Application::configure()
        .with_env(Env::default())
        .with_config(|config, _| configure(config, Driver::Array))
        .with_routing(|routing, _| {
            routing.web(routes);
        })
        .with_middleware(|middleware, _| {
            middleware.replace(PreventRequestForgery::new().allow_same_site());
        })
        .create();
    same_site(&allowing).await.assert_ok();
    cross_site(&allowing).await.assert_status(419);
}

#[tokio::test]
async fn excepted_cookies_are_sent_as_they_are() {
    let app = Application::configure()
        .with_env(Env::default())
        .with_config(|config, _| configure(config, Driver::Array))
        .with_routing(|routing, _| {
            routing.web(routes);
        })
        .with_middleware(|middleware, _| {
            middleware.replace(laravel::cookie::EncryptCookies::except(["theme"]));
        })
        .create();

    assert_eq!(app.get("/queue").await.cookie("theme").as_deref(), Some("dark"));
    app.get("/theme").cookie("theme", "light").await.assert_see("light");
}

#[tokio::test]
async fn only_routed_pages_are_remembered_as_previous() {
    let app = app(Driver::Array);

    for request in [
        app.get("/jar").header("x-requested-with", "XMLHttpRequest"),
        app.get("/jar").header("purpose", "prefetch"),
        app.post("/echo"),
        app.get("/no-such-page"),
    ] {
        let first = app.get("/show").await;
        request.with_cookies_from(&first).await;
        app.get("/previous")
            .with_cookies_from(&first)
            .await
            .assert_see("http://localhost/show");
    }
}

fn origin_only_app() -> Application {
    Application::configure()
        .with_env(Env::default())
        .with_config(|config, _| configure(config, Driver::Array))
        .with_routing(|routing, _| {
            routing.web(routes);
        })
        .with_middleware(|middleware, _| {
            middleware.replace(PreventRequestForgery::new().origin_only());
        })
        .create()
}

#[tokio::test]
async fn origin_only_protection_rejects_cross_site_requests_outright() {
    cross_site(&origin_only_app()).await.assert_forbidden();
}

#[tokio::test]
async fn origin_only_protection_allows_same_origin_requests() {
    origin_only_app().post("/echo").await.assert_ok();
}

#[tokio::test]
async fn origin_only_protection_sets_no_token_cookie() {
    let page = origin_only_app().get("/show").await;

    assert!(page.cookie("XSRF-TOKEN").is_none());
}

#[tokio::test]
async fn input_is_trimmed_and_empty_strings_become_null() {
    app(Driver::Array)
        .post("/echo")
        .json(&json!({ "name": "  Taylor ", "bio": "", "password": " secret " }))
        .await
        .assert_json(json!({ "name": "Taylor", "bio": null, "password": " secret " }));
}

#[tokio::test]
async fn removed_middleware_doesnt_run() {
    let untrimmed = Application::configure()
        .with_env(Env::default())
        .with_config(|config, _| configure(config, Driver::Array))
        .with_routing(|routing, _| {
            routing.web(routes);
        })
        .with_middleware(|middleware, _| {
            middleware.remove::<TrimStrings>();
        })
        .create();

    untrimmed
        .post("/echo")
        .json(&json!({ "name": " Taylor " }))
        .await
        .assert_json(json!({ "name": " Taylor " }));
}

#[tokio::test]
async fn forwarded_headers_are_ignored_without_trusted_proxies() {
    app(Driver::Array)
        .get("/url")
        .header("x-forwarded-proto", "https")
        .header("x-forwarded-host", "evil.example")
        .await
        .assert_see("http://localhost/home");
}

#[tokio::test]
async fn web_routes_need_an_encryption_key() {
    let app = Application::configure()
        .with_env(Env::default())
        .with_config(|config, _| {
            config.app.key = None;
            config.app.debug = true;
        })
        .with_routing(|routing, _| {
            routing.web(routes);
        })
        .create();

    app.get("/show")
        .header("accept", "application/json")
        .await
        .assert_server_error()
        .assert_json(json!({ "message": "No application encryption key has been specified. Run `cargo run -- key:generate` to create one." }));
}

#[tokio::test]
async fn routes_can_opt_out_of_group_middleware() {
    let app = Application::configure()
        .with_env(Env::default())
        .with_config(|config, _| configure(config, Driver::Array))
        .with_routing(|routing, _| {
            routing.web(|route: &mut Router| {
                route.post("/protected", || async { "protected" });
                route
                    .post("/webhook", || async { "received" })
                    .without_middleware::<PreventRequestForgery>();
            });
        })
        .create();

    app.post("/protected")
        .header("sec-fetch-site", "cross-site")
        .await
        .assert_status(419);
    app.post("/webhook")
        .header("sec-fetch-site", "cross-site")
        .await
        .assert_ok();

    let webhook = app.routes().iter().find(|route| route.uri == "/webhook").unwrap();
    assert!(
        !webhook
            .middleware
            .iter()
            .any(|middleware| middleware.contains("PreventRequestForgery"))
    );
}

#[tokio::test]
async fn fallbacks_handle_the_uris_under_their_groups_prefix() {
    let app = Application::configure()
        .with_env(Env::default())
        .with_config(|config, _| configure(config, Driver::Array))
        .with_routing(|routing, _| {
            routing
                .web(|route: &mut Router| {
                    route.get("/", || async { "home" });
                    route.fallback(|| async { "web fallback" });
                    route.prefix("/admin").group(|route| {
                        route.fallback(|| async { "admin fallback" });
                    });
                })
                .api(|route: &mut Router| {
                    route.fallback(|| async { "api fallback" });
                });
        })
        .create();

    app.get("/nowhere").await.assert_see("web fallback");
    app.get("/admin/nowhere/deeper").await.assert_see("admin fallback");
    app.get("/api/nowhere").await.assert_see("api fallback");
    app.get("/api").await.assert_see("api fallback");
    app.get("/").await.assert_see("home");

    let uris: Vec<&str> = app.routes().iter().map(|route| route.uri.as_str()).collect();
    assert!(uris.contains(&"/{fallback}"), "{uris:?}");
    assert!(uris.contains(&"/admin/{fallback}"), "{uris:?}");
    assert!(uris.contains(&"/api/{fallback}"), "{uris:?}");
}

#[tokio::test]
async fn fallback_routes_run_their_groups_middleware() {
    let app = Application::configure()
        .with_env(Env::default())
        .with_config(|config, _| configure(config, Driver::Array))
        .with_routing(|routing, _| {
            routing.web(|route: &mut Router| {
                route.fallback(|| async { laravel::abort(404) });
            });
        })
        .create();

    let response = app.get("/nowhere").await;

    response.assert_not_found();
    assert!(
        response.cookie("XSRF-TOKEN").is_some(),
        "the web group should run for the fallback"
    );
}
