//! Files as responses: shown in the browser, or downloaded.

use laravel::Application;
use laravel::config::Env;
use laravel::config::session::Driver;
use laravel::crypt::{Cipher, Encrypter};
use laravel::http::{File, HeaderValue, Middleware, Next, Request, Response};
use laravel::routing::Router;
use laravel::testing::MakesHttpRequests;

mod support;

use support::{TempDir, WithDir};

/// A directory with a file of known contents.
fn reports() -> TempDir {
    TempDir::with_files("reports", &[("report.txt", "Revenue is up.")])
}

/// Adds a header to the responses of the routes it's on.
struct Tagged;

impl Middleware for Tagged {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        let mut response = next.run(request).await;
        response
            .headers_mut()
            .insert("x-tagged", HeaderValue::from_static("yes"));

        Ok(response)
    }
}

fn app() -> WithDir {
    let reports = reports();
    let report = reports.join("report.txt");

    let app = Application::configure()
        .with_env(Env::default())
        .with_config(|config, _| {
            config.app.key = Some(Encrypter::generate_key(Cipher::Aes256Cbc));
            config.session.driver = Driver::Array;
        })
        .with_routing(move |routing, _| {
            routing.web(move |route: &mut Router| {
                let shown = report.clone();
                route.get("/report", move || async move { File::new(shown) });

                let downloaded = report.clone();
                route
                    .get("/report/download", move || async move {
                        File::download(downloaded).name("Q3 Report.txt")
                    })
                    .middleware(Tagged);

                let exported = report.clone();
                route.post("/report/export", move || async move { File::download(exported) });

                let named = report;
                route.get("/report/resume", move || async move {
                    File::download(named).name("Résumé.txt")
                });

                route.get("/missing", || async { File::new("storage/does-not-exist.txt") });
            });
        })
        .create();

    WithDir::new(app, reports)
}

#[tokio::test]
async fn files_are_shown_in_the_browser() {
    let response = app().get("/report").await;

    response
        .assert_ok()
        .assert_header("content-type", "text/plain")
        .assert_header_missing("content-disposition")
        .assert_see("Revenue is up.");
}

#[tokio::test]
async fn files_are_downloaded_with_a_name() {
    app()
        .get("/report/download")
        .await
        .assert_ok()
        .assert_header("content-disposition", r#"attachment; filename="Q3 Report.txt""#)
        .assert_see("Revenue is up.");
}

#[tokio::test]
async fn names_that_arent_ascii_are_kept_exactly() {
    let response = app().get("/report/resume").await;

    response.assert_header(
        "content-disposition",
        r#"attachment; filename="R_sum_.txt"; filename*=UTF-8''R%C3%A9sum%C3%A9.txt"#,
    );
}

#[tokio::test]
async fn route_middleware_headers_are_kept() {
    app().get("/report/download").await.assert_header("x-tagged", "yes");
}

#[tokio::test]
async fn ranges_of_a_file_can_be_requested() {
    app()
        .get("/report")
        .header("range", "bytes=0-6")
        .await
        .assert_status(206)
        .assert_header("content-range", "bytes 0-6/14");
}

#[tokio::test]
async fn files_can_be_the_response_to_any_method() {
    app()
        .post("/report/export")
        .header("range", "bytes=0-6")
        .await
        .assert_ok()
        .assert_header("content-length", "14")
        .assert_see("Revenue is up.");
}

#[tokio::test]
async fn head_requests_get_a_files_headers() {
    app()
        .request(laravel::http::Method::HEAD, "/report")
        .await
        .assert_ok()
        .assert_header("content-length", "14")
        .assert_dont_see("Revenue");
}

#[tokio::test]
async fn files_that_dont_exist_are_not_found() {
    app().get("/missing").await.assert_not_found();
}

#[tokio::test]
async fn web_middleware_still_runs_around_files() {
    let response = app().get("/report").await;

    assert!(
        response.cookie("XSRF-TOKEN").is_some(),
        "the web group should set its cookies"
    );
}
