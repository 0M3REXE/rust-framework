# Testing

- [Introduction](#introduction)
- [Writing tests](#unit-and-application-tests)
    - [Running tests](#running-tests)
- [Configuring your tests](#configuring-your-tests)
- [Making requests](#making-requests)
    - [Customizing request headers](#customizing-request-headers)
    - [Sending input](#sending-input)
    - [Cookies and sessions](#cookies-and-sessions)
    - [Acting as a user](#acting-as-a-user)
    - [Following redirects](#following-redirects)
    - [Redirecting back](#redirecting-back)
- [Available assertions](#available-assertions)
- [Testing JSON APIs](#testing-json-apis)
    - [Fluent JSON assertions](#fluent-json-assertions)
- [Testing Inertia pages](#testing-inertia-pages)
- [Testing views](#testing-views)
- [Testing head metadata](#testing-head-metadata)
- [Testing errors](#testing-errors)
- [Testing the database](#testing-the-database)
    - [Refreshing the database](#refreshing-the-database)
    - [Seeding the database](#seeding-the-database)
    - [Database assertions](#database-assertions)
- [Faking events, processes, and HTTP requests](#testing-events)
- [Swapping services](#swapping-services)
- [Time travel](#time-travel)
- [Testing without requests](#testing-without-requests)
- [Testing console commands](#testing-console-commands)

<a name="introduction"></a>
## Introduction

Laravel is built with testing in mind. You can send HTTP requests directly through your application's full middleware, routing, and handler stack without binding a network port, then assert on the resulting responses in a few lines of code:

```rust
use laravel::testing::prelude::*;

#[laravel::test]
async fn the_application_returns_a_successful_response(app: Application) {
    app.get("/").await.assert_ok();
}
```

In this test, `app.get("/")` dispatches a `GET` request through your full middleware, routing, and error-handling pipeline, and `assert_ok()` verifies a `200` status code. Writing feature tests like this exercises your routes, middleware, and handlers together as real browser requests hit them.

`laravel::testing::prelude` imports everything from the [prelude](prelude.md) along with the test client traits on `Application` and the `json!` macro for building JSON payloads and assertions.

<a name="unit-and-application-tests"></a>
## Writing tests

Place integration tests in the `tests/` directory and annotate each test function with `#[laravel::test]`. A test's parameters declare what it needs, so a test with no parameters runs as a lightweight unit test without booting an application:

```rust
use laravel::testing::prelude::*;

#[laravel::test]
fn titles_become_slugs() {
    assert_eq!("Laravel Is Here!".slug(), "laravel-is-here");
}
```

An `Application` argument gives the test a fresh application of its own, which [Configuring your tests](#configuring-your-tests) describes. The whole test runs inside the application, so you may call functions such as `crypt::encrypt_string` or `laravel::config()` directly. Name the argument `_app` when you only need those functions:

```rust
use laravel::crypt;
use laravel::testing::prelude::*;

#[laravel::test]
fn secrets_can_be_decrypted(_app: Application) -> laravel::Result<()> {
    let payload = crypt::encrypt_string("secret")?;

    assert_eq!(crypt::decrypt_string(&payload)?, "secret");

    Ok(())
}
```

A test may be `async` and return a `Result` so you can use `?`. Each test runs with isolated services, clock, and memoized values so concurrent tests never interfere.

<a name="running-tests"></a>
### Running tests

Run your tests with Cargo. To run only some of them, pass part of their names:

```shell
cargo test

cargo test invitations
```

Cargo runs your tests in parallel, and `cargo nextest run` works too. Each test runs with an isolated application and, when you enable [`refresh_database`](#refreshing-the-database), an isolated database, so tests never wait on each other.

<a name="configuring-your-tests"></a>
## Configuring your tests

Application tests call `app::testing::create`, defined in `src/testing.rs`. It builds your application with `for_testing`, which ignores `.env` and your shell environment and sets these defaults instead:

| Variable | Value |
| --- | --- |
| `APP_ENV` | `testing` |
| `APP_DEBUG` | `true` |
| `APP_KEY` | A new key for each application |
| `APP_BASE_PATH` | The path you pass, usually `env!("CARGO_MANIFEST_DIR")` |
| `SESSION_DRIVER` | `memory` |
| `CACHE_STORE` | `memory` |
| `FEATURE_STORE` | `memory` |
| `BCRYPT_ROUNDS` | `4` |
| `QUEUE_CONNECTION` | `sync` |
| `WORKFLOW_STORE` | `memory` |

In the `testing` environment, every job goes to the default queue connection, even one that names its own connection, so queued work runs during the test.

Every other variable keeps its default. To set another variable for every test, such as one your own configuration reads, or to replace one above, pass it to `with_env`, or pass several to `with_envs`, in `src/testing.rs`:

```rust
use laravel::foundation::ApplicationBuilder;

pub fn configure() -> ApplicationBuilder {
    crate::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([("BILLING_CURRENCY", "eur"), ("SESSION_LIFETIME", "5")])
}
```

To configure the application for only some tests, write a function that starts from `app::testing::configure()` and returns an `Application`, then name it in the test's attribute:

```rust
use laravel::testing::prelude::*;

fn app_in_euros() -> Application {
    app::testing::configure().with_env("BILLING_CURRENCY", "eur").create()
}

#[laravel::test(app = app_in_euros)]
async fn prices_are_shown_in_euros(app: Application) {
    app.get("/pricing").await.assert_see("€");
}
```

A test in one of your library's modules, rather than in `tests/`, names the factory by its path inside your crate: `#[laravel::test(app = crate::testing::create)]`.

To test that your application refuses to start, such as with an invalid environment variable, call `try_create` instead of `create`. It returns the reason as an error:

```rust
#[laravel::test]
fn the_application_refuses_an_invalid_debug_flag() {
    let error = app::testing::configure()
        .with_env("APP_DEBUG", "maybe")
        .try_create()
        .expect_err("the application should refuse to start");

    assert!(error.to_string().contains("APP_DEBUG"));
}
```

<a name="making-requests"></a>
## Making requests

Send HTTP requests in a test by calling `get`, `post`, `put`, `patch`, or `delete` on `app` and awaiting the request, which returns a `TestResponse` for chaining [assertions](#available-assertions):

```rust
use laravel::testing::prelude::*;

#[laravel::test]
async fn posts_are_listed(app: Application) {
    app.get("/posts").await.assert_ok().assert_see("Posts");
}
```

Requests target the host configured in `APP_URL` from `127.0.0.1`, and the test client automatically marks them as same-origin requests so [CSRF protection](csrf.md) allows them through.

<a name="customizing-request-headers"></a>
### Customizing request headers

Use `header` to attach custom headers to a test request:

```rust
app.get("/users")
    .header("accept", "application/json")
    .header("accept-language", "fr")
    .await
    .assert_ok();
```

To authenticate an API request with a bearer token, call `token`, which sets the `Authorization` header:

```rust
app.get("/api/me").token("my-api-token").await.assert_ok();
```

To simulate a request arriving from a specific IP address, such as when testing [trusted proxies](middleware.md#trusting-proxies) or [rate limits](rate-limiting.md#testing), call `with_ip`:

```rust
app.post("/login").with_ip([203, 0, 113, 7]).await.assert_redirect();
```

<a name="sending-input"></a>
### Sending input

Use `form` to submit URL-encoded form fields as a browser does, or `json` to send a JSON payload and set the `Accept: application/json` header:

```rust
use laravel::testing::prelude::*;

#[laravel::test]
async fn users_can_sign_up(app: Application) {
    app.post("/sign-up")
        .form([
            ("name", "Taylor"),
            ("email", "taylor@laravel.com"),
            ("password", "secret123"),
            ("password_confirmation", "secret123"),
        ])
        .await
        .assert_redirect_to("/dashboard");

    app.post("/api/users")
        .json(json!({ "name": "Abigail", "email": "abigail@laravel.com" }))
        .await
        .assert_created();
}
```

To test file uploads, pass an [`Attachment`](http-client.md#attaching-files) to `attach`, which encodes the request as a multipart form alongside any `form` fields. `Attachment::from_path` reads a fixture file relative to your application's base path:

```rust
use laravel::http::client::Attachment;

app.post("/avatar")
    .attach("avatar", Attachment::from_path("tests/fixtures/taylor.png"))
    .form([("name", "Taylor")])
    .await
    .assert_ok();
```

For files created inline during a test, use `Attachment::from_data(bytes, "taylor.png")`. To test file size limits or image uploads without checking fixture files into your repository, use `Attachment::fake(name, kilobytes)` or `Attachment::fake_image(name, width, height)` (which generates a valid PNG):

```rust
app.post("/avatar")
    .attach("avatar", Attachment::fake_image("taylor.png", 640, 480))
    .await
    .assert_ok();

app.post("/documents")
    .attach("document", Attachment::fake("report.pdf", 6_000))
    .await
    .assert_invalid(&["document"]);
```

Because `Attachment::fake` fills the file with zero bytes, validation rules that inspect file contents (such as `image` or `mimes`) will reject it.

To send a raw request body verbatim, such as a signed webhook payload, use `body` together with `header` for the content type:

```rust
app.post("/webhooks/stripe")
    .header("content-type", "application/json")
    .body(r#"{"type": "invoice.paid"}"#)
    .await
    .assert_ok();
```

<a name="cookies-and-sessions"></a>
### Cookies and sessions

Each test request starts with an empty cookie jar. To carry cookies (including the session cookie) from one response into a subsequent request, pass the first response to `with_cookies_from`:

```rust
let first = app.post("/settings/theme").form([("theme", "dark")]).await;

app.get("/settings")
    .with_cookies_from(&first)
    .await
    .assert_see("Dark theme");
```

Use `with_session` to seed session data before a request runs, and `assert_session_has` or `assert_session_missing` to verify what the handler stored or flashed:

```rust
app.post("/checkout")
    .with_session(json!({ "coupon": "WELCOME10" }))
    .await
    .assert_redirect_to("/orders")
    .assert_session_has("status", "Order placed!")
    .assert_session_missing("coupon");
```

Session keys support dot notation such as `settings.theme`. Use `assert_session_present` to check only that a key exists, or `assert_session_where` to inspect a deserialized session value with a closure:

```rust
app.post("/cart")
    .form([("product", "7")])
    .await
    .assert_session_present("cart")
    .assert_session_where("cart", |cart: Vec<u64>| cart.contains(&7));
```

Session helpers apply only to routes running the session middleware (such as routes in the `web` group).

To attach a plain cookie to an outgoing request, call `cookie(name, value)`. On the response, assert decrypted cookie values with `assert_cookie`, removed cookies with `assert_cookie_expired`, or presence with `assert_cookie_present` and `assert_cookie_missing`:

```rust
app.get("/").cookie("theme", "dark").await.assert_see("dark");

app.post("/theme").form([("theme", "dark")]).await.assert_cookie("theme", "dark");

app.post("/tour/dismiss").await.assert_cookie_expired("tour");
```

<a name="acting-as-a-user"></a>
### Acting as a user

To send a request as a logged-in user, use `acting_as`, as [Authentication](authentication.md#testing) describes:

```rust
use laravel::model::create;
use laravel::testing::prelude::*;

#[laravel::test]
async fn users_see_their_dashboard(app: Application) -> laravel::Result<()> {
    let user = create!(User { name: "Taylor", email: "taylor@laravel.com", password: "password" }).await?;

    app.get("/dashboard").acting_as(&user).await.assert_ok();

    Ok(())
}
```

To check who is logged in after a request, such as after your login form, use `assert_authenticated`, `assert_authenticated_as(&user)`, or `assert_guest`. They read the session that the request left, so a request sent `acting_as` a user is a guest's unless your handler logs the user in:

```rust
app.post("/login")
    .form([("email", "taylor@laravel.com"), ("password", "password")])
    .await
    .assert_redirect_to("/dashboard")
    .assert_authenticated_as(&user);

app.post("/login")
    .form([("email", "taylor@laravel.com"), ("password", "wrong")])
    .await
    .assert_guest();
```

<a name="following-redirects"></a>
### Following redirects

To test the page that a form redirects to, call `follow_redirects`:

```rust
app.post("/posts")
    .form([("title", "Hello")])
    .follow_redirects()
    .await
    .assert_ok()
    .assert_see("Post created!");
```

The test client follows each redirect with a `GET` and carries the cookies along, so the session and its flashed data reach the final page. It stops at a redirect to another site, such as a payment provider, and returns that redirect for you to check with `assert_redirect_to`.

<a name="redirecting-back"></a>
### Redirecting back

A form that fails validation redirects back to the previous page carrying the validation errors and flashed input. Tell the test client which page the request originated from using `from`, then verify the redirect with `assert_redirect_back_with_errors`:

```rust
use laravel::testing::prelude::*;

#[laravel::test]
async fn sign_ups_need_a_valid_email(app: Application) {
    app.post("/sign-up")
        .from("/sign-up")
        .form([("name", "Taylor"), ("email", "taylor"), ("password", "secret123")])
        .await
        .assert_redirect_back_with_errors(&["email"])
        .assert_session_has_input("email", "taylor")
        .assert_session_missing_input("password");
}
```

`from` sets the request's `Referer` header. `assert_redirect_back` checks only the redirect, and `assert_redirect_back_without_errors` checks that the session has no validation errors too. `assert_session_has_input` checks the old input that the next page reads with `request.old`, and password fields are never flashed.

<a name="available-assertions"></a>
## Available assertions

`TestResponse` has the assertions below. Each one returns the response, so you may chain them.

| Assertion | Asserts |
| --- | --- |
| `assert_status(code)` | The status code, as a number or a `StatusCode` |
| `assert_ok()`, `assert_created()`, `assert_accepted()`, `assert_no_content()` | A `200`, `201`, `202`, or `204` with an empty body |
| `assert_successful()`, `assert_client_error()`, `assert_server_error()` | Any `2xx`, `4xx`, or `5xx` |
| `assert_bad_request()`, `assert_unauthorized()`, `assert_forbidden()`, `assert_not_found()` | A `400`, `401`, `403`, or `404` |
| `assert_unprocessable()`, `assert_too_many_requests()`, `assert_internal_server_error()` | A `422`, `429`, or `500` |
| `assert_redirect()`, `assert_found()`, `assert_moved_permanently()` | Any redirect, a `302`, or a `301` |
| `assert_redirect_to(path)`, `assert_redirect_contains(text)` | A redirect to the path or URL, or to a URL containing the text |
| `assert_redirect_to_route(handler, params)` | A redirect to the route of a handler |
| `assert_redirect_to_signed_route(handler, params)` | A redirect to a valid [signed URL](urls.md#signed-urls) of the route |
| `assert_redirect_back()`, `assert_redirect_back_with_errors(&[..])` | A redirect to the page the request came [from](#redirecting-back) |
| `assert_header(name, value)`, `assert_header_contains(name, text)` | A header's value, or part of it |
| `assert_header_present(name)`, `assert_header_missing(name)` | That a header is set, or isn't |
| `assert_cookie(name, value)`, `assert_cookie_expired(name)` | A cookie's decrypted value, or that the response removes it |
| `assert_cookie_present(name)`, `assert_cookie_missing(name)` | That the response sets a cookie, or doesn't |
| `assert_download(name)` | That the response downloads a file with the name |
| `assert_see(text)`, `assert_dont_see(text)` | That the body contains the text, or doesn't, whether or not it's HTML-escaped |
| `assert_see_in_order(&[..])` | That the body contains the texts in order |
| `assert_see_html(markup)`, `assert_dont_see_html(markup)` | That the body contains the markup exactly as written, or doesn't |
| `assert_json(json)` and the other JSON assertions | The JSON body, as [Testing JSON APIs](#testing-json-apis) describes |
| `assert_inertia()` | That the response is an [Inertia page](#testing-inertia-pages) |
| `assert_view_is(name)`, `assert_view_has(key, value)` | The [view](#testing-views) the response rendered, and its data |
| `assert_valid(&[..])`, `assert_invalid(&[..])` | No validation errors, or errors for the fields, in the JSON or the session |
| `assert_invalid_messages(&[(field, text)])` | A validation error for each field that contains its text |
| `assert_invalid_in(form, &[..])` | Errors for the fields in a [named form](validation.md#pages-with-several-forms) |
| `assert_session_has(key, value)`, `assert_session_missing(key)` | What the request left in the session |
| `assert_session_present(key)`, `assert_session_where(key, check)` | That the session has a value, or a value that passes your check |
| `assert_session_has_input(field, value)`, `assert_session_missing_input(field)` | The old input flashed for the next page |
| `assert_authenticated()`, `assert_authenticated_as(&user)`, `assert_guest()` | Who the session has [logged in](#acting-as-a-user) |
| `assert_error::<E>()` | That the response was rendered for an [error](#testing-errors) of the type |

For custom assertions beyond these helpers, inspect the response directly with `status()`, `header(name)`, `cookie(name)`, `text()`, and `json()`.

Each assertion borrows the response, so bind it to a variable if you also want to reuse its cookies or print its body while debugging:

```rust
let response = app.get("/posts").await;

response.assert_ok().assert_see("Posts");

println!("{}", response.text());
```

Cargo suppresses output from passing tests unless you pass `-- --nocapture` to `cargo test`.

<a name="testing-json-apis"></a>
## Testing JSON APIs

`assert_json` verifies that the response's JSON contains the specified subset of keys and values, allowing extra keys or additional array items to appear in the response:

```rust
use laravel::testing::prelude::*;

#[laravel::test]
async fn users_are_listed(app: Application) {
    app.get("/api/users")
        .await
        .assert_ok()
        .assert_json(json!({ "data": [{ "name": "Taylor" }, { "name": "Abigail" }] }));
}
```

When the assertion fails, the failure message points directly to the first mismatched path, such as `data.1.name`.

To assert a single value using dot notation, call `assert_json_path`; to check an array's length, use `assert_json_count` or `assert_json_count_at`:

```rust
app.get("/api/users")
    .await
    .assert_json_path("data.0.name", "Taylor")
    .assert_json_count_at("data", 2);
```

To inspect a deserialized value with custom logic, pass a typed closure to `assert_json_path_where`, or verify that a key is absent with `assert_json_missing_path`:

```rust
app.get("/api/users")
    .await
    .assert_json_path_where("meta.total", |total: u64| total >= 2)
    .assert_json_missing_path("data.0.password");
```

When you want to match the entire JSON payload with no extra keys or elements, use `assert_exact_json`, or `assert_similar_json` to ignore array ordering.

Whereas `assert_json` matches from the root of the response, `assert_json_fragment` verifies that a JSON object appears anywhere in the payload (such as one item inside an array), and `assert_json_missing` verifies that it does not appear anywhere:

```rust
app.get("/api/users")
    .await
    .assert_json_fragment(json!({ "name": "Taylor", "role": "admin" }))
    .assert_json_missing(json!({ "name": "Jess" }));
```

To verify the keys and nesting of a JSON payload without pinning down exact values, use `assert_json_structure`. Arrays list required keys, objects map keys to nested structures, and `"*"` validates every item in an array:

```rust
app.get("/api/users")
    .await
    .assert_json_structure(json!({
        "data": { "*": ["id", "name", { "team": ["id", "name"] }] },
        "meta": ["total"],
    }));
```

Use `assert_exact_json_structure` if unexpected extra keys should also fail the test.

<a name="fluent-json-assertions"></a>
### Fluent JSON assertions

API responses can accidentally start exposing unintended fields, such as a sensitive attribute added to a model. `assert_json_matches` passes a fluent assertion builder to your closure and fails if any key in the response is left unchecked unless you explicitly opt out with `etc()`:

```rust
use laravel::testing::prelude::*;

#[laravel::test]
async fn users_are_shown_without_their_password(app: Application) {
    app.get("/api/users/1").await.assert_json_matches(|json| {
        json.equals("id", 1)
            .equals("name", "Taylor")
            .missing("password")
            .scope("team", |team| team.has("id").etc())
    });
}
```

Use `scope` to zoom into a nested object or array (paths inside the closure are relative to that path), `first` to inspect an array's first element, `each` to assert on every element, and `etc()` to allow remaining unchecked keys:

```rust
app.get("/api/users").await.assert_json_matches(|json| {
    json.has_count("data", 2)
        .first("data", |user| user.equals("name", "Taylor").etc())
        .each("data", |user| user.satisfies("id", |id: u64| id > 0).missing("password").etc())
        .etc()
});
```

| Method | Asserts |
| --- | --- |
| `has(path)`, `has_any(&[..])`, `missing(path)` | That a path has a value, that one of the paths does, or that it has none |
| `equals(path, value)` | The value at a path |
| `satisfies(path, check)` | That the value at a path passes your check, read as the closure's argument type |
| `contains(path, item)` | That a list or object has an item |
| `has_count(path, n)`, `has_count_in(path, range)` | How many items a list or object has |
| `scope(path, ..)`, `first(path, ..)`, `each(path, ..)` | The value at a path, a list's first item, or each item, in a closure |
| `etc()` | Nothing: it allows the keys the closure doesn't assert on |

<a name="testing-inertia-pages"></a>
## Testing Inertia pages

To test an [Inertia](inertia.md) page, call `assert_inertia`, then assert on the page's component and props:

```rust
app.get("/users/1")
    .await
    .assert_inertia()
    .component("Users/Show")
    .has("user")
    .equals("user.name", "Taylor")
    .missing("user.password");
```

For the full list of Inertia page assertions and partial reload testing, check out [testing pages](inertia.md#testing-pages) in the Inertia guide.

<a name="testing-views"></a>
## Testing views

A response that rendered a [view](views.md) records the view's name and the template data passed to it:

```rust
use laravel::model::create;
use laravel::testing::prelude::*;

#[laravel::test]
async fn the_user_list_shows_each_user(app: Application) -> laravel::Result<()> {
    create!(User { name: "Taylor", email: "taylor@laravel.com", password: "password" }).await?;

    app.get("/users")
        .await
        .assert_view_is("users.index")
        .assert_view_has("users.0.name", "Taylor");

    Ok(())
}
```

<a name="testing-head-metadata"></a>
## Testing head metadata

`assert_head` reads a response's [head metadata](head.md), whether it's an HTML page or an Inertia page:

```rust
app.get("/posts/1")
    .await
    .assert_head()
    .title("Hello World · Laravel")
    .meta("og:title", "Hello World · Laravel")
    .missing("robots");
```

For the full list of `<head>` assertions, check out [testing the head](head.md#testing-the-head) in the head metadata guide.

<a name="testing-errors"></a>
## Testing errors

A response rendered for an [error](errors.md) retains the original error, so you can assert against the error type directly instead of matching HTML output. For example, suppose your checkout handler fails with a custom `PaymentFailed` error. `assert_error` checks the error type, and `assert_error_where` inspects its fields as well:

```rust
app.post("/checkout").await.assert_payment_required().assert_error::<PaymentFailed>();

app.post("/checkout")
    .await
    .assert_error_where(|error: &PaymentFailed| error.reason == "insufficient funds");
```

`assert_reported::<E>()` verifies that an error of type `E` was [reported](errors.md#failures-and-expected-outcomes) (either because it failed the request or because it was passed to [`laravel::report`](errors.md#reporting-and-carrying-on)). Use `assert_not_reported::<E>()` to verify that no error of type `E` was reported, and `assert_nothing_reported()` to assert that no errors were reported at all.

<a name="testing-the-database"></a>
## Testing the database

Tests that create users or place orders need a migrated database isolated from other tests. Laravel gives each test its own database copy and rolls back all writes automatically when the test finishes.

<a name="refreshing-the-database"></a>
### Refreshing the database

To give each test a clean database built from your [migrations](migrations.md), call `refresh_database` in `src/testing.rs`. Point `DATABASE_URL` at a dedicated test database:

```rust
use laravel::foundation::ApplicationBuilder;

pub fn configure() -> ApplicationBuilder {
    crate::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("DATABASE_URL", "postgres://postgres@127.0.0.1/laravel_test")
        .refresh_database()
}
```

Each test borrows a numbered copy of that database, such as `laravel_test_1`, that no other running test uses, so tests run in parallel. Laravel creates the copies on PostgreSQL and MySQL, so the database user needs permission to create databases.

The copies stay between test runs, so your tests don't wait for the migrations every time. When you change your application's code, including a migration, Laravel rebuilds the copies from your migrations. Changing only your tests doesn't. To rebuild the copies anyway, such as after editing a file that a migration reads, touch a source file before you run your tests:

```shell
touch src/app.rs && cargo test
```

Each test runs in a transaction that's never committed, so its changes disappear when the test ends. Keep these differences in mind:

- Auto-increment IDs keep counting from one test to the next, because a rollback doesn't reset them. Assert the IDs that your application returns, not fixed ones such as `1`.
- Create tables in migrations, not in tests. On MySQL, a statement such as `CREATE TABLE` commits the transaction.
- Rows that a test writes aren't visible to other processes, such as a queue worker you started yourself.

To give a test the rows it needs, create them with [`create!`](models.md#creating-models), as the test in [Acting as a user](#acting-as-a-user) does.

<a name="seeding-the-database"></a>
### Seeding the database

To give a test the rows that one of your [seeders](seeding.md) writes, call `seed` with the seeder. It runs in the test's transaction, so its rows disappear when the test ends:

```rust
use app::seeders;
use laravel::testing::prelude::*;

#[laravel::test]
async fn the_archive_lists_every_post(app: Application) -> laravel::Result<()> {
    app.seed(seeders::posts).await;

    app.get("/archive").await.assert_ok().assert_see("Archive");

    Ok(())
}
```

When most of your tests need the same rows, such as your roles, seed each test database once instead. Call `seed_once` in `src/testing.rs`:

```rust
pub fn configure() -> ApplicationBuilder {
    crate::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .refresh_database()
        .seed_once(crate::seeders::roles)
}
```

The seeder runs once for each copy of the test database, right after the migrations. Each test rolls back only its own changes, so every test starts with the seeded rows, including tests that count or list rows. Like the migrations, the seeder runs again when you change your application's code.

A test may still call `seed` for the rows it adds on top. Seeders that already ran for the copy don't run again, so a test that seeds `users`, which calls `roles`, doesn't create the roles twice.

To run a seeder before every test of a test application, without keeping its rows between tests, call `seed` on the builder:

```rust
fn app_with_posts() -> Application {
    app::testing::configure().seed(app::seeders::posts).create()
}

#[laravel::test(app = app_with_posts)]
async fn the_archive_paginates(app: Application) {
    app.get("/archive?page=2").await.assert_ok();
}
```

`seed` and `seed_once` need `refresh_database`, so a test can't write seed data to your development database.

<a name="database-assertions"></a>
### Database assertions

To check what your application wrote, use `assert_database_has` and the other database assertions. Each one reads the table when you await it:

```rust
use laravel::testing::prelude::*;

#[laravel::test]
async fn cancelling_an_import_fails_it(app: Application) {
    app.post("/imports/7/cancel").await.assert_redirect();

    app.assert_database_has("imports", json!({ "id": 7, "status": "failed" })).await;
    app.assert_database_missing("imports", json!({ "id": 7, "failed_at": null })).await;
    app.assert_database_empty("import_chunks").await;
}
```

| Assertion | Asserts |
| --- | --- |
| `assert_database_has(table, columns)` | That a row has all the given column values |
| `assert_database_missing(table, columns)` | That no row has all the given column values |
| `assert_database_count(table, count)` | That the table has exactly `count` rows |
| `assert_database_empty(table)` | That the table has no rows |
| `assert_model_exists(&model)` | That the model's table has a row with the model's key |
| `assert_model_missing(&model)` | That the model's table has no row with the model's key |

`null` matches SQL NULL, and numbers and booleans match however the database stores them. Write dates and times in the database's own text format: PostgreSQL writes a `timestamptz` as `2026-10-23 12:00:00+00`, and MySQL writes a `DATETIME` as `2026-10-23 12:00:00`. When `assert_database_has` fails, it shows the rows that came closest, in that format.

To read a connection other than the default, name it with `connection`, as in `app.assert_database_count("audits", 1).connection("reporting").await`.

<a name="testing-events"></a>
## Faking events, processes, and HTTP requests

Your tests shouldn't call another site's API or run real programs, and sometimes you only want to know that your application dispatched an event, without running its listeners. A fake takes the real thing's place and records what your application asked of it, so you can assert on it afterward.

Each `fake` function returns a handle, and the fake lasts until the handle drops. Keep the handle in a variable until your assertions are done, because `let _ = event::fake();` drops it at once and fakes nothing.

To record [events](events.md#testing-events) without executing their listeners, call `laravel::event::fake()`. (To test an individual listener in isolation, check out [Testing a listener](events.md#testing-a-listener).) For example, suppose placing an order dispatches an `OrderPlaced` event:

```rust
use laravel::event;
use laravel::testing::prelude::*;

#[laravel::test]
async fn placing_an_order_dispatches_an_event(app: Application) {
    let events = event::fake();

    app.post("/orders").await.assert_created();

    events.assert_dispatched::<OrderPlaced>();
    events.assert_dispatched_times::<OrderPlaced>(1);
}
```

To answer your application's [outgoing HTTP requests](http-client.md#testing) without the network, call `laravel::http::client::fake()` with a URL pattern and a response:

```rust
use laravel::http::client;
use laravel::testing::prelude::*;

#[laravel::test]
async fn profiles_show_the_github_name(app: Application) {
    let http = client::fake().with("api.github.com/users/*", json!({ "name": "Taylor Otwell" }));

    app.get("/profile").await.assert_ok().assert_see("Taylor Otwell");

    http.assert_sent(|request| request.url() == "https://api.github.com/users/taylor");
}
```

To record the [processes](processes.md#testing) your application runs without running them, call `laravel::process::fake()`:

```rust
use laravel::process;
use laravel::testing::prelude::*;

#[laravel::test]
async fn deploying_reads_the_commit(app: Application) {
    let processes = process::fake().with("git rev-parse *", "a1b2c3\n");

    app.post("/deploys").await.assert_ok();

    processes.assert_ran("git rev-parse HEAD");
}
```

[Mail](mail.md#testing), [notifications](notifications.md#testing), [queues](queues.md#testing), and [file storage](filesystem.md#testing) each provide dedicated fakes as well; check out their respective guides for the full assertion APIs.

<a name="swapping-services"></a>
## Swapping services

To test code that interacts with an external system, such as a payment gateway, swap the real [service](container.md) for a fake. For example, suppose your `Stripe` service provides a `fake` constructor that records charges instead of hitting the network. `swap` replaces the service in the container and returns a handle for assertions:

```rust
use laravel::testing::prelude::*;

#[laravel::test]
async fn checkout_charges_the_customer(app: Application) {
    let stripe = app.swap(Stripe::fake());

    app.post("/checkout").await.assert_redirect();

    stripe.assert_charged(2_000);
}
```

Be sure to swap the service before sending any requests that resolve it.

When your handlers take a [trait contract](container.md#trait-contracts), such as `Inject<dyn Geocoder>`, your fake can be a small struct of its own that implements the trait. Keep your own `Arc` of it for your assertions, and swap it in with `swap_as`. This fake geocoder returns fixed coordinates and records each address it's asked about, so the test never calls the real geocoding service:

```rust
use std::sync::{Arc, Mutex};

use app::services::geocoder::{Coordinates, Geocoder};
use async_trait::async_trait;
use laravel::testing::prelude::*;

#[derive(Default)]
struct FakeGeocoder {
    addresses: Mutex<Vec<String>>,
}

#[async_trait]
impl Geocoder for FakeGeocoder {
    async fn locate(&self, address: &str) -> laravel::Result<Coordinates> {
        self.addresses.lock().unwrap().push(address.to_owned());

        Ok(Coordinates { latitude: 41.8781, longitude: -87.6298 })
    }
}

#[laravel::test]
async fn stores_are_found_near_the_address(app: Application) {
    let geocoder = Arc::new(FakeGeocoder::default());

    app.swap_as(Arc::clone(&geocoder) as Arc<dyn Geocoder>);

    app.get("/stores?address=Chicago").await.assert_ok();

    assert_eq!(*geocoder.addresses.lock().unwrap(), ["Chicago"]);
}
```

<a name="time-travel"></a>
## Time travel

To test time-dependent behavior, such as an invitation expiring, advance your application's clock instead of sleeping. For example, suppose invitation links expire after 24 hours:

```rust
use laravel::testing::prelude::*;

#[laravel::test]
async fn invitations_expire_after_a_day(app: Application) {
    let invitation = app.post("/invitations").await;
    let link = invitation.json()["link"].as_str().unwrap().to_owned();

    app.travel(25.hours());

    app.get(&link).await.assert_forbidden();
}
```

`travel` takes a span in any unit, such as `25.hours()` or `1.month()`. After it travels, the application's time stands still until you call `travel_back`. You may also call these methods:

- `travel_to(time)` travels to a time, such as a `ZonedDateTime` or a `Timestamp`.
- `freeze_time()` stops time where it is.
- `freeze_second()` stops time at the start of the current second, so a time your test compares with one the database stored to the second matches exactly.
- `travel_back()` returns to the present.

Each test application maintains an isolated clock, so concurrent tests never shift each other's time. Read the current time with [`laravel::now()`](time.md#the-current-time) rather than `ZonedDateTime::now()` or `SystemTime::now()` so tests can control it.

<a name="testing-without-requests"></a>
## Testing without requests

Some code is easier to test by invoking it directly rather than through an HTTP request. Because a test accepting `Application` runs inside the application context, you can call your own functions and resolve [services](container.md) with `app.resolve::<T>()`, returning the same instance your handlers receive. For example, suppose your application registers a `Cart` service with a `count` method:

```rust
use laravel::testing::prelude::*;

#[laravel::test]
async fn the_cart_starts_empty(app: Application) {
    let cart = app.resolve::<Cart>().await;

    assert_eq!(cart.count(), 0);
}
```

<a name="testing-console-commands"></a>
## Testing console commands

Call `app.command(...)` to execute a [console command](console.md), capture its output, and assert on both the exit status and output streams:

```rust
use laravel::testing::prelude::*;

#[laravel::test]
async fn newsletters_can_be_sent(app: Application) {
    app.command("newsletter:send --queue=high")
        .await
        .assert_successful()
        .assert_error_output_contains("Sent.");
}
```

Status messages such as `console.success` write to stderr, so verify them with `assert_error_output_contains`. Verify stdout output (from `line` and tables) with `assert_output_contains`. You may also assert absence with `assert_output_missing`, `assert_error_output_missing`, and `assert_no_output`.

To simulate interactive user input, chain `expects_question`, `expects_confirmation`, or other `expects_` helpers before awaiting the command. To learn more, check out [Testing commands](console.md#testing-commands) in the console guide.
