use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::{MethodRouter, get};
use laravel::Application;
use laravel::config::Env;
use laravel::http::client;
use laravel::time::ToSpan;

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
