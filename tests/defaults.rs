//! The production defaults: trusted hosts, CORS, method spoofing, and the
//! limits on a request's body and time.

use std::time::Duration;

use laravel::axum::Json;
use laravel::config::Env;
use laravel::config::cors::Allowed;
use laravel::crypt::{Cipher, Encrypter};
use laravel::http::middleware::{BodyLimit, TimedOut, Timeout};
use laravel::http::{Middleware, Next, Response};
use laravel::routing::Router;
use laravel::testing::MakesHttpRequests;
use laravel::{Application, Request};
use serde_json::{Value, json};

fn app(env: &[(&str, &str)]) -> Application {
    app_with(env, |_| {})
}

fn app_with(env: &[(&str, &str)], configure: impl FnOnce(&mut laravel::config::Config) + 'static) -> Application {
    let env: Env = env.iter().copied().collect();

    Application::configure()
        .with_env(env)
        .with_config(move |config, _| configure(config))
        .with_routing(|routing, _| {
            routing.routes(|route: &mut Router| {
                route.get("/", || async { "home" });
                route.delete("/posts/1", || async { "deleted" });
                route.post("/posts/1", || async { "posted" });
                route.post("/echo", |Json(body): Json<Value>| async move { Json(body) });
                route
                    .post(
                        "/tiny",
                        |request: Request| async move { request.all().len().to_string() },
                    )
                    .middleware(BodyLimit::bytes(10));
                route
                    .post("/tiny-json", |Json(body): Json<Value>| async move { Json(body) })
                    .middleware(BodyLimit::bytes(10));
                route
                    .get("/slow", || async {
                        tokio::time::sleep(Duration::from_secs(5)).await;
                        "done"
                    })
                    .middleware(Timeout::after(Duration::from_millis(50)));
            });
            routing.api(|route: &mut Router| {
                route.get("/users", || async { "users" });
            });
        })
        .create()
}

const PRODUCTION: &[(&str, &str)] = &[("APP_ENV", "production"), ("APP_URL", "https://example.com")];

#[tokio::test]
async fn requests_for_the_apps_host_and_subdomains_are_trusted() {
    let app = app(PRODUCTION);

    app.get("/").await.assert_ok();
    app.get("/").header("host", "api.example.com").await.assert_ok();
}

#[tokio::test]
async fn requests_for_other_hosts_are_rejected() {
    app(PRODUCTION)
        .get("/")
        .header("host", "evil.com")
        .await
        .assert_status(400)
        .assert_see("The host `evil.com`");
}

#[tokio::test]
async fn hosts_with_user_info_are_rejected() {
    // `example.com:@evil.com` must not pass for `example.com`: URLs built
    // from it would point at `evil.com`.
    app(PRODUCTION)
        .get("/")
        .header("host", "example.com:@evil.com")
        .await
        .assert_status(400);
}

#[tokio::test]
async fn hosts_arent_checked_locally() {
    app(&[("APP_ENV", "local"), ("APP_URL", "https://example.com")])
        .get("/")
        .header("host", "127.0.0.1:8000")
        .await
        .assert_ok();
}

#[tokio::test]
async fn preflight_requests_are_answered_for_api_routes() {
    app(&[])
        .request(laravel::http::Method::OPTIONS, "/api/users")
        .header("origin", "https://spa.example.com")
        .header("access-control-request-method", "GET")
        .await
        .assert_ok()
        .assert_header("access-control-allow-origin", "*");
}

#[tokio::test]
async fn cross_origin_requests_to_other_paths_get_no_cors_headers() {
    app(&[])
        .get("/")
        .header("origin", "https://spa.example.com")
        .await
        .assert_ok()
        .assert_header_missing("access-control-allow-origin");
}

#[tokio::test]
async fn credentials_allow_only_the_requests_origin() {
    let app = app_with(&[], |config| {
        config.cors.origins = Allowed::only(["https://spa.example.com"]);
        config.cors.credentials = true;
    });

    app.get("/api/users")
        .header("origin", "https://spa.example.com")
        .await
        .assert_header("access-control-allow-origin", "https://spa.example.com")
        .assert_header("access-control-allow-credentials", "true");
}

#[tokio::test]
async fn forms_spoof_their_method() {
    app(&[])
        .post("/posts/1")
        .form(&[("_method", "DELETE")])
        .await
        .assert_ok()
        .assert_see("deleted");
}

#[tokio::test]
async fn javascript_spoofs_with_a_header() {
    app(&[])
        .post("/posts/1")
        .header("x-http-method-override", "delete")
        .await
        .assert_see("deleted");
}

#[tokio::test]
async fn only_state_changing_methods_can_be_spoofed() {
    app(&[])
        .post("/posts/1")
        .form(&[("_method", "GET")])
        .await
        .assert_see("posted");
}

#[tokio::test]
async fn bodies_over_the_routes_limit_are_too_large() {
    let app = app(&[]);

    app.post("/tiny")
        .json(&json!({ "name": "Taylor Otwell" }))
        .await
        .assert_status(413);
    app.post("/tiny-json")
        .json(&json!({ "name": "Taylor Otwell" }))
        .await
        .assert_status(413);
}

/// Reads the body before the route's own middleware run, as
/// `PreventRequestForgery` does for forms without a token header.
struct ReadsInput;

impl Middleware for ReadsInput {
    async fn handle(&self, mut request: Request, next: Next) -> laravel::Result<Response> {
        request.load_input().await?;
        Ok(next.run(request).await)
    }
}

fn limited_app(configure: impl FnOnce(&mut laravel::http::middleware::MiddlewareConfig) + 'static) -> Application {
    let echo = |request: Request| async move { request.all().len().to_string() };

    Application::configure()
        .with_env(Env::default())
        .with_config(|config, _| {
            config.app.key = Some(Encrypter::generate_key(Cipher::Aes256Cbc));
        })
        .with_routing(move |routing, _| {
            routing.web(move |route: &mut Router| {
                route.post("/tiny", echo).middleware(BodyLimit::bytes(10));
                route.post("/large", echo).middleware(BodyLimit::bytes(10_000));
                route.middleware(ReadsInput).group(|route| {
                    route.post("/grouped/tiny", echo).middleware(BodyLimit::bytes(10));
                });
            });
        })
        .with_middleware(|middleware, _| configure(middleware))
        .create()
}

fn form_of(bytes: usize) -> Value {
    json!({ "bio": "x".repeat(bytes) })
}

#[tokio::test]
async fn a_routes_limit_applies_when_middleware_read_the_body_first() {
    // The global `SpoofMethods` reads form bodies, and the group's
    // middleware may too, before the route's `BodyLimit` runs.
    let app = limited_app(|middleware| {
        middleware.remove::<laravel::http::middleware::PreventRequestForgery>();
        middleware.web(|group| {
            group.append(ReadsInput);
        });
    });

    app.post("/tiny").form(&form_of(100)).await.assert_status(413);
    app.post("/grouped/tiny").form(&form_of(100)).await.assert_status(413);
}

#[tokio::test]
async fn a_route_may_allow_more_than_the_global_limit() {
    let app = limited_app(|middleware| {
        middleware.remove::<laravel::http::middleware::PreventRequestForgery>();
        middleware.prepend(BodyLimit::bytes(100));
        middleware.web(|group| {
            group.append(ReadsInput);
        });
    });

    app.post("/large")
        .form(&form_of(1_000))
        .await
        .assert_ok()
        .assert_see("1");
}

#[tokio::test]
async fn a_routes_limit_wins_over_its_groups_when_the_group_reads_the_body() {
    let app = limited_app(|middleware| {
        middleware.remove::<laravel::http::middleware::PreventRequestForgery>();
        middleware.web(|group| {
            group.append(BodyLimit::bytes(10)).append(ReadsInput);
        });
    });

    app.post("/large").form(&form_of(100)).await.assert_ok().assert_see("1");
    app.post("/large").form(&form_of(20_000)).await.assert_status(413);
}

#[tokio::test]
async fn bodies_within_the_default_limit_are_read() {
    let body = json!({ "bio": "x".repeat(100_000) });

    app(&[]).post("/echo").json(&body).await.assert_ok().assert_json(body);
}

#[tokio::test]
async fn slow_requests_time_out() {
    let response = app(&[]).get("/slow").await;

    response.assert_status(503).assert_reported::<TimedOut>();
}
