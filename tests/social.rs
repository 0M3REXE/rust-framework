use std::collections::HashMap;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use laravel::auth::social::{self, Provider, User};
use laravel::foundation::ApplicationBuilder;
use laravel::http::client;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use rstest::rstest;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use url::Url;

const CONSUMER_TENANT: &str = "9188040d-6c67-4c5b-b112-36a304b66dad";
const WORK_TENANT: &str = "c2e6a8f5-2b1d-4f5e-9a3b-1d2c3e4f5a6b";

async fn redirect(Params(provider): Params<Provider>) -> laravel::Result<Redirect> {
    social::redirect(provider)
}

async fn callback(Params(provider): Params<Provider>) -> laravel::Result<Response> {
    let user = match social::user(provider).await {
        Ok(user) => user,
        Err(social::Error::Denied) => return Ok(Redirect::to("/login").into_response()),
        Err(error) => return Err(error.into()),
    };

    Ok(Json(json!({
        "provider": user.provider,
        "id": user.id,
        "name": user.name,
        "nickname": user.nickname,
        "email": user.email.as_ref().map(|email| &email.address),
        "verified_email": user.verified_email(),
        "avatar": user.avatar,
        "token": user.token.access,
        "expires_at": user.token.expires_at.map(|expires_at| expires_at.to_string()),
        "scopes": user.token.scopes,
        "raw": user.raw,
    }))
    .into_response())
}

fn configure() -> ApplicationBuilder {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("GOOGLE_CLIENT_ID", "google-id"),
            ("GOOGLE_CLIENT_SECRET", "google-secret"),
            ("GITHUB_CLIENT_ID", "github-id"),
            ("GITHUB_CLIENT_SECRET", "github-secret"),
            ("MICROSOFT_CLIENT_ID", "microsoft-id"),
            ("MICROSOFT_CLIENT_SECRET", "microsoft-secret"),
        ])
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/auth/{provider}/redirect", redirect);
                route.get("/auth/{provider}/callback", callback);
            });
        })
}

fn id_token(claims: Value) -> String {
    let encode = |value: Value| URL_SAFE_NO_PAD.encode(value.to_string());

    format!("{}.{}.signature", encode(json!({ "alg": "RS256" })), encode(claims))
}

/// Visit the redirect route, and return its response with the authorization URL's query.
async fn start(app: &Application, provider: Provider) -> (TestResponse, HashMap<String, String>) {
    let response = app.get(&format!("/auth/{provider}/redirect")).await;
    let location = Url::parse(response.header("location").expect("the redirect has a location")).unwrap();
    let query = location.query_pairs().into_owned().collect();

    (response, query)
}

async fn finish(app: &Application, provider: Provider, started: &TestResponse, query: &str) -> TestResponse {
    app.get(&format!("/auth/{provider}/callback?{query}"))
        .with_cookies_from(started)
        .await
}

#[tokio::test]
async fn google_logins_exchange_the_code_with_pkce_and_read_the_id_token() {
    let app = configure().create();
    app.travel_to(Timestamp::from_second(1_800_000_000).unwrap());
    app.scope(async || {
        let claims = json!({
            "iss": "https://accounts.google.com",
            "aud": "google-id",
            "sub": "110169484474386276334",
            "name": "Taylor Otwell",
            "email": "taylor@laravel.com",
            "email_verified": true,
            "picture": "https://lh3.googleusercontent.com/a/taylor",
            "hd": "laravel.com",
        });
        let http = client::fake()
            .with(
                "oauth2.googleapis.com/token",
                json!({
                    "access_token": "ya29.token",
                    "expires_in": 3599,
                    "scope": "openid https://www.googleapis.com/auth/userinfo.email",
                    "token_type": "Bearer",
                    "id_token": id_token(claims.clone()),
                }),
            )
            .prevent_stray_requests();

        let (started, query) = start(&app, Provider::Google).await;

        assert!(
            started
                .header("location")
                .unwrap()
                .starts_with("https://accounts.google.com/o/oauth2/v2/auth?")
        );
        assert_eq!(query["client_id"], "google-id");
        assert_eq!(query["redirect_uri"], "http://localhost/auth/google/callback");
        assert_eq!(query["response_type"], "code");
        assert_eq!(query["scope"], "openid email profile");
        assert_eq!(query["state"].len(), 40);
        assert_eq!(query["code_challenge_method"], "S256");

        let callback = format!("state={}&code=4%2F0Ab", query["state"]);
        finish(&app, Provider::Google, &started, &callback)
            .await
            .assert_ok()
            .assert_exact_json(json!({
                "provider": "google",
                "id": "110169484474386276334",
                "name": "Taylor Otwell",
                "nickname": null,
                "email": "taylor@laravel.com",
                "verified_email": "taylor@laravel.com",
                "avatar": "https://lh3.googleusercontent.com/a/taylor",
                "token": "ya29.token",
                "expires_at": "2027-01-15T08:59:59Z",
                "scopes": ["openid", "https://www.googleapis.com/auth/userinfo.email"],
                "raw": claims,
            }));

        let sent = http.sent();
        assert_eq!(sent.len(), 1);
        let form = sent[0].data();
        assert_eq!(form["grant_type"], "authorization_code");
        assert_eq!(form["code"], "4/0Ab");
        assert_eq!(form["redirect_uri"], "http://localhost/auth/google/callback");
        assert_eq!(form["client_id"], "google-id");
        assert_eq!(form["client_secret"], "google-secret");
        let verifier = form["code_verifier"].as_str().unwrap();
        assert_eq!(
            URL_SAFE_NO_PAD.encode(Sha256::digest(verifier)),
            query["code_challenge"]
        );

        finish(&app, Provider::Google, &started, &callback)
            .await
            .assert_forbidden();
    })
    .await;
}

#[tokio::test]
async fn inertia_visits_leave_for_the_provider_with_a_full_page_load() {
    let app = configure().create();
    app.scope(async || {
        let _http = client::fake().with(
            "oauth2.googleapis.com/token",
            json!({
                "access_token": "ya29.token",
                "id_token": id_token(json!({
                    "iss": "https://accounts.google.com",
                    "aud": "google-id",
                    "sub": "110169484474386276334",
                })),
            }),
        );

        let started = app.get("/auth/google/redirect").header("x-inertia", "true").await;

        started.assert_status(409);
        let location = Url::parse(started.header("x-inertia-location").unwrap()).unwrap();
        assert_eq!(location.host_str(), Some("accounts.google.com"));
        let state = location
            .query_pairs()
            .find(|(key, _)| key == "state")
            .unwrap()
            .1
            .into_owned();

        finish(&app, Provider::Google, &started, &format!("state={state}&code=4%2F0Ab"))
            .await
            .assert_ok();
    })
    .await;
}

#[tokio::test]
async fn callbacks_with_another_state_are_forbidden_and_cancelled_logins_are_denied() {
    let app = configure().create();
    app.scope(async || {
        let _http = client::fake().prevent_stray_requests();

        let (started, _) = start(&app, Provider::Google).await;
        finish(&app, Provider::Google, &started, "state=forged&code=4%2F0Ab")
            .await
            .assert_forbidden();

        let (started, query) = start(&app, Provider::Google).await;
        let cancelled = format!("state={}&error=access_denied", query["state"]);
        finish(&app, Provider::Google, &started, &cancelled)
            .await
            .assert_redirect_to("http://localhost/login");
    })
    .await;
}

async fn log_in_with_microsoft(app: &Application, claims: Value) -> TestResponse {
    let _http = client::fake()
        .with(
            "login.microsoftonline.com/common/oauth2/v2.0/token",
            json!({ "access_token": "eyJ0", "expires_in": 3600, "id_token": id_token(claims) }),
        )
        .prevent_stray_requests();
    let (started, query) = start(app, Provider::Microsoft).await;

    finish(
        app,
        Provider::Microsoft,
        &started,
        &format!("state={}&code=M.C5", query["state"]),
    )
    .await
}

fn microsoft_claims(tenant: &str) -> Value {
    json!({
        "iss": format!("https://login.microsoftonline.com/{tenant}/v2.0"),
        "aud": "microsoft-id",
        "tid": tenant,
        "oid": "00000000-0000-0000-66f3-3332eca7ea81",
        "name": "Taylor Otwell",
        "email": "taylor@laravel.com",
    })
}

#[rstest]
#[case::work_account(None, WORK_TENANT, None)]
#[case::work_account_with_a_verified_domain(Some(json!(true)), WORK_TENANT, Some("taylor@laravel.com"))]
#[case::personal_account(None, CONSUMER_TENANT, Some("taylor@laravel.com"))]
#[tokio::test]
async fn microsoft_verifies_emails_of_personal_accounts_and_verified_domains(
    #[case] xms_edov: Option<Value>,
    #[case] tenant: &str,
    #[case] verified: Option<&str>,
) {
    let app = configure().create();
    app.scope(async || {
        let mut claims = microsoft_claims(tenant);
        if let Some(xms_edov) = xms_edov {
            claims["xms_edov"] = xms_edov;
        }

        let response = log_in_with_microsoft(&app, claims).await;

        response.assert_ok();
        assert_eq!(response.json()["id"], "00000000-0000-0000-66f3-3332eca7ea81");
        assert_eq!(response.json()["email"], "taylor@laravel.com");
        assert_eq!(response.json()["verified_email"], json!(verified));
    })
    .await;
}

#[tokio::test]
async fn id_tokens_for_another_client_are_rejected() {
    let app = configure().create();
    app.scope(async || {
        let mut claims = microsoft_claims(CONSUMER_TENANT);
        claims["aud"] = json!("another-app");

        log_in_with_microsoft(&app, claims)
            .await
            .assert_status(502)
            .assert_error_where(|error: &social::Error| {
                error.to_string() == "Microsoft's ID token has an unexpected `aud`: \"another-app\""
            });
    })
    .await;
}

#[tokio::test]
async fn github_logins_read_the_profile_and_the_primary_email() {
    let app = configure().create();
    app.scope(async || {
        let http = client::fake()
            .with(
                "github.com/login/oauth/access_token",
                json!({ "access_token": "gho_token", "scope": "read:user,user:email", "token_type": "bearer" }),
            )
            .with(
                "api.github.com/user/emails",
                json!([
                    { "email": "taylor@example.com", "primary": false, "verified": true },
                    { "email": "taylor@laravel.com", "primary": true, "verified": true },
                ]),
            )
            .with(
                "api.github.com/user",
                json!({
                    "id": 463230,
                    "login": "taylorotwell",
                    "name": "Taylor Otwell",
                    "email": null,
                    "avatar_url": "https://avatars.githubusercontent.com/u/463230",
                }),
            )
            .prevent_stray_requests();
        let (started, query) = start(&app, Provider::GitHub).await;
        assert_eq!(query["scope"], "read:user user:email");

        let response = finish(
            &app,
            Provider::GitHub,
            &started,
            &format!("state={}&code=a1b2", query["state"]),
        )
        .await;

        response.assert_ok().assert_exact_json(json!({
            "provider": "github",
            "id": "463230",
            "name": "Taylor Otwell",
            "nickname": "taylorotwell",
            "email": "taylor@laravel.com",
            "verified_email": "taylor@laravel.com",
            "avatar": "https://avatars.githubusercontent.com/u/463230",
            "token": "gho_token",
            "expires_at": null,
            "scopes": ["read:user", "user:email"],
            "raw": {
                "id": 463230,
                "login": "taylorotwell",
                "name": "Taylor Otwell",
                "email": null,
                "avatar_url": "https://avatars.githubusercontent.com/u/463230",
            },
        }));
        http.assert_sent(|request| {
            request.url() == "https://api.github.com/user"
                && request.has_header("authorization", "Bearer gho_token")
                && request.has_header("user-agent", "Laravel")
        });
    })
    .await;
}

#[tokio::test]
async fn unconfigured_providers_are_not_found() {
    let app = configure()
        .with_config(|config, _| config.social.github = None)
        .create();

    app.get("/auth/github/redirect")
        .await
        .assert_not_found()
        .assert_error_where(|error: &social::Error| matches!(error, social::Error::NotConfigured(Provider::GitHub)))
        .assert_see("Not Found")
        .assert_dont_see("GITHUB_CLIENT_ID");
    app.get("/auth/gitlab/redirect").await.assert_not_found();
}

#[tokio::test]
async fn redirect_uris_replace_the_default_callback_url() {
    let app = configure()
        .with_env("GITHUB_REDIRECT_URI", "https://auth.example.com/github/done")
        .create();
    app.scope(async || {
        let (_, query) = start(&app, Provider::GitHub).await;

        assert_eq!(query["redirect_uri"], "https://auth.example.com/github/done");
    })
    .await;
}

#[tokio::test]
async fn fakes_skip_the_provider() {
    let app = configure()
        .with_config(|config, _| config.social.google = None)
        .create();
    app.scope(async || {
        let social = social::fake()
            .with(
                Provider::GitHub,
                User::fake("463230")
                    .name("Taylor")
                    .verified_email("taylor@laravel.com")
                    .raw(json!({ "company": "Laravel" })),
            )
            .denied(Provider::Google);

        app.get("/auth/github/redirect")
            .await
            .assert_redirect_to("https://social.fake/github/authorize");
        app.get("/auth/github/callback").await.assert_exact_json(json!({
            "provider": "github",
            "id": "463230",
            "name": "Taylor",
            "nickname": null,
            "email": "taylor@laravel.com",
            "verified_email": "taylor@laravel.com",
            "avatar": null,
            "token": "fake-token",
            "expires_at": null,
            "scopes": [],
            "raw": { "company": "Laravel" },
        }));
        app.get("/auth/google/callback")
            .await
            .assert_redirect_to("http://localhost/login");

        social.assert_redirected(Provider::GitHub);
        let missing = std::panic::catch_unwind(|| social.assert_redirected(Provider::Google));
        assert!(missing.is_err());
    })
    .await;
}
