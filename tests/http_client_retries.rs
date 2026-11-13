use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::{MethodRouter, get};
use laravel::Application;
use laravel::config::Env;
use laravel::http::client;
use laravel::time::{Timestamp, ToSpan};

use crate::http_client::serve;

async fn server() -> String {
    let router = axum::Router::new()
        .route("/limited", fails_once(StatusCode::TOO_MANY_REQUESTS, "1"))
        .route("/ready", fails_once(StatusCode::SERVICE_UNAVAILABLE, "0"));

    serve(router).await
}

/// A route that answers its first request with `status` and a `Retry-After` header, and later ones with `done`...
fn fails_once(status: StatusCode, retry_after: &'static str) -> MethodRouter {
    let failed = Arc::new(AtomicBool::new(false));
    get(move || {
        let failed = Arc::clone(&failed);
        async move {
            if failed.swap(true, Ordering::SeqCst) {
                "done".into_response()
            } else {
                (status, [("retry-after", retry_after)]).into_response()
            }
        }
    })
}

fn application() -> Application {
    Application::configure().replace_env(Env::default()).create()
}

#[tokio::test]
async fn retry_after_sets_the_shortest_wait_before_the_next_attempt() {
    let url = server().await;
    let app = application();
    app.scope(async || {
        let started = Instant::now();
        let response = client::get(format!("{url}/limited"))
            .retry(2, 10.milliseconds())
            .await
            .unwrap();
        assert_eq!(response.text(), "done");
        assert!(
            started.elapsed() >= Duration::from_secs(1),
            "the server asked for a second: {:?}",
            started.elapsed()
        );

        let started = Instant::now();
        client::get(format!("{url}/ready"))
            .retry(2, 200.milliseconds())
            .await
            .unwrap();
        assert!(
            started.elapsed() >= Duration::from_millis(200),
            "a shorter Retry-After keeps the backoff: {:?}",
            started.elapsed()
        );
    })
    .await;
}

#[tokio::test]
async fn retry_after_longer_than_the_timeout_returns_the_response() {
    let app = application();
    app.travel_to(Timestamp::from_second(1_445_412_480).unwrap());
    app.scope(async || {
        let http = client::fake().with(
            "example.com/*",
            client::sequence()
                .push(client::response().status(429).header("retry-after", "3600"))
                .push(
                    client::response()
                        .status(503)
                        .header("retry-after", "Wed, 21 Oct 2015 07:28:30 GMT"),
                )
                .push(
                    client::response()
                        .status(503)
                        .header("retry-after", "Wed, 21 Oct 2015 07:28:05 GMT"),
                )
                .push("done"),
        );
        let request = client::get("https://example.com/rates")
            .retry(3, 100.milliseconds())
            .timeout(10.seconds());

        let error = request.clone().await.unwrap_err();
        assert_eq!(
            error.response().map(|response| response.status()),
            Some(StatusCode::TOO_MANY_REQUESTS)
        );
        http.assert_sent_count(1);

        let error = request.clone().await.unwrap_err();
        assert_eq!(
            error.response().map(|response| response.status()),
            Some(StatusCode::SERVICE_UNAVAILABLE),
            "the date is 30 seconds after the application's clock"
        );
        http.assert_sent_count(2);

        assert_eq!(request.await.unwrap().text(), "done", "5 seconds fits the timeout");
        http.assert_sent_count(4);
    })
    .await;
}
