# Coming From PHP Laravel

- [Introduction](#introduction)
- [The Big Ideas](#the-big-ideas)
    - [The Compiler Is Your First Test](#the-compiler-is-your-first-test)
    - [Errors Are Values](#errors-are-values)
    - [Everything Is Async](#everything-is-async)
    - [Nothing Is Discovered, Everything Is Declared](#nothing-is-discovered-everything-is-declared)
    - [Your Application Has No Service Providers](#your-application-has-no-service-providers)
    - [Mistakes Stop the Application From Starting](#mistakes-stop-the-application-from-starting)
- [A Little Rust for PHP Developers](#a-little-rust-for-php-developers)
- [Side by Side](#side-by-side)
    - [A Controller](#a-controller)
    - [A Middleware](#a-middleware)
    - [Your Application's Services](#your-applications-services)
    - [A Test](#a-test)
- [The Translation Table](#the-translation-table)
- [What Isn't Here Yet](#what-isnt-here-yet)

<a name="introduction"></a>
## Introduction

If you've built applications with PHP Laravel, you already know most of Laravel Omega. Service providers, the service container, middleware, sessions, flash data, `abort(404)`, `once`, HTTP tests that read like sentences: they're all here, under names you'll recognize, in the places you'd look for them.

What's different is the language, and Rust changes a few things about how a framework feels. This page walks you through those differences, translates the PHP Laravel you know into Laravel Omega, and shows a few familiar pieces of code side by side. It isn't a Rust tutorial (for that, [The Rust Programming Language](https://doc.rust-lang.org/book/) is wonderful), but it covers the Rust you'll meet on your first day.

<a name="the-big-ideas"></a>
## The Big Ideas

<a name="the-compiler-is-your-first-test"></a>
### The Compiler Is Your First Test

In PHP, many mistakes wait for the line of code to run: a typo in a config key, a route name that no longer exists, a service you forgot to bind. Rust checks your program before it runs, and Laravel Omega leans into that by replacing strings with types wherever it can:

- **Config values are fields**, not dot-notation strings. `config('app.nmae')` quietly returns `null`; `config.app.nmae` doesn't compile.
- **Routes are identified by their handlers**, not names. `route('users.show', $user)` becomes `laravel::route(users::show, user.id)`, and if you rename `users::show`, every link to it fails to compile instead of failing in production.
- **Services are found by type.** `Inject<Stripe>` gives you exactly a `Stripe`, never "whatever was bound to that key".
- **Middleware parameters are fields.** `'role:editor'` becomes `EnsureUserHasRole::new(Role::Editor)`, and a typo in the role is a compile error.

You'll spend a little more time getting your code to compile, and a lot less time finding out what's wrong with it later.

<a name="errors-are-values"></a>
### Errors Are Values

PHP throws exceptions; Rust returns them. A function that can fail returns a `Result`, which is either `Ok(value)` or `Err(error)`, and the `?` operator returns the error to the caller for you, much like letting an exception bubble up:

```php
public function show(int $id)
{
    $user = User::findOrFail($id);   // throws, and Laravel renders a 404

    return view('users.show', ['user' => $user]);
}
```

```rust
pub async fn show(inertia: Inertia, users: Inject<Users>, Path(id): Path<u64>) -> laravel::Result<Response> {
    let user = users.find(id).await?.or_abort(404)?;   // returns early, and Laravel renders a 404

    Ok(inertia.render("Users/Show", props! { "user" => user }))
}
```

The difference is that you can see every place a function might fail: it's wherever there's a `?`. And there's no `null` either. A value that might be missing is an `Option`, either `Some(value)` or `None`, and Rust makes you decide what to do about `None` before you can use the value.

<a name="everything-is-async"></a>
### Everything Is Async

A PHP request runs from top to bottom, blocking while it waits on the database. A Laravel Omega application serves many requests at once on a handful of threads, so anything that waits (a query, an HTTP call, reading a request's body) is `async`, and you `.await` it:

```rust
let user = users.find(id).await?;
```

The good news is that `.await` reads like ordinary sequential code, and it marks exactly where your code might wait. Your handlers are `async fn`s, and that's most of what you need to know to begin.

<a name="nothing-is-discovered-everything-is-declared"></a>
### Nothing Is Discovered, Everything Is Declared

PHP Laravel finds things for you: package discovery, reflection-based dependency injection, controllers resolved from strings. Rust has no runtime reflection, so in Laravel Omega things are declared instead:

- Your **modules** are declared, with `mod users;`, much like Composer's autoloader needing to know where a namespace lives.
- Your **packages' service providers** are listed in `src/app.rs`.
- **Dependencies** are asked for explicitly: a handler names the services it needs as its arguments, rather than having them injected into a constructor.

It's a little more typing, and in exchange, there's never any question about where something came from.

<a name="your-application-has-no-service-providers"></a>
### Your Application Has No Service Providers

Laravel 11 moved most of an application's setup into `bootstrap/app.php`, but kept `AppServiceProvider` for services. Laravel Omega finishes the move: a new application has no service providers at all, only `src/app.rs`.

Every service provider hook has a twin on the application builder, taking the same arguments: `register` is `with_services`, `boot` is `booted`, `routes` is `with_routing`, and so on. Your application always runs after every package's provider, in every phase, so it has the last word. Its config replaces packages' defaults, its services replace theirs, and its `booted` callbacks run once every provider has booted, just like PHP Laravel's. See [Your Application's Services](#your-applications-services) for both side by side.

Service providers are still how packages plug in. When a part of your application grows large, you may give it a provider of its own, such as a `BillingServiceProvider`, by moving its closures into the matching hooks, unchanged. See [Service Providers](providers.md#your-application-doesnt-need-one).

<a name="mistakes-stop-the-application-from-starting"></a>
### Mistakes Stop the Application From Starting

PHP Laravel checks most things lazily, on the request that needs them. Laravel Omega checks as much as it can when the application starts, and refuses to start if something's wrong, listing every problem at once:

- an invalid environment variable, such as `APP_DEBUG=maybe`;
- two routes for the same method and URI;
- a service that depends on a service nobody registered, or on itself;
- an encryption key of the wrong length.

Since your tests create the application too, your test suite catches all of these before your users ever could.

<a name="a-little-rust-for-php-developers"></a>
## A Little Rust for PHP Developers

| PHP | Rust | Notes |
| --- | --- | --- |
| `string` | `String` and `&str` | `String` owns its text; `&str` borrows someone else's. Functions usually take `&str` and return `String`. |
| `?string`, `null` | `Option<String>` | `Some("Taylor")` or `None`, and you must handle both. |
| Exceptions | `Result<T, E>` and `?` | See [Errors Are Values](#errors-are-values). |
| Arrays | `Vec<T>`, `HashMap<K, V>` and structs | A struct with named fields replaces most associative arrays. |
| Interfaces | Traits | Traits can have default methods, like Laravel Omega's `ServiceProvider`. |
| Namespaces | Modules | `use crate::http::handlers::users;` is your `use App\Http\Controllers\UserController;`. |
| Closures, `fn () =>` | Closures, `\|x\| x + 1` | `move \|\|` takes ownership of what the closure uses. |
| `json_encode` / casts | `#[derive(Serialize, Deserialize)]` | [serde](https://serde.rs) turns your types into JSON and back. |
| `dd($value)` | `dbg!(value)` | Prints the value, with its file and line, and keeps going. |
| Composer | Cargo | `composer require` is `cargo add`, and `composer.json` is `Cargo.toml`. |
| `php artisan` | `cargo run --` | Your application's binary is its [console](console.md). |

A word on **ownership**, the concept that's newest to most PHP developers: every value in Rust has one owner, and other code can *borrow* it (`&value`) without taking it. You'll mostly see this as `&` in function arguments, and as the occasional `.clone()` when two places each need their own copy. The compiler will tell you when you need either, and its suggestions are usually right.

<a name="side-by-side"></a>
## Side by Side

<a name="a-controller"></a>
### A Controller

```php
class UserController extends Controller
{
    public function store(Request $request)
    {
        $user = User::create($request->validate([
            'name' => 'required',
            'email' => 'required|email',
        ]));

        return redirect()->route('users.show', $user)->with('status', 'User created!');
    }
}
```

```rust
#[derive(Deserialize)]
struct NewUser {
    name: String,
    email: String,
}

pub async fn store(users: Inject<Users>, request: Request) -> laravel::Result<Redirect> {
    let user = users.create(request.parse::<NewUser>()?).await?;

    Ok(Redirect::route(show, user.id)?.with("status", "User created!"))
}
```

A controller becomes a module of [handlers](handlers.md), functions rather than a class, and each handler asks for what it needs as arguments. Input that doesn't match `NewUser` is rejected with a `422`. Richer validation, with rules on the type, is coming soon.

<a name="a-middleware"></a>
### A Middleware

```php
class EnsureUserIsAdmin
{
    public function handle(Request $request, Closure $next): Response
    {
        abort_unless($request->user()->isAdmin(), 403);

        return $next($request);
    }
}
```

```rust
pub struct EnsureUserIsAdmin;

impl Middleware for EnsureUserIsAdmin {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        laravel::abort_unless(current_user(&request).is_admin(), 403)?;

        Ok(next.run(request).await)
    }
}
```

The same shape, with `next.run(request)` for `$next($request)`. See [Middleware](middleware.md).

<a name="your-applications-services"></a>
### Your Application's Services

```php
class AppServiceProvider extends ServiceProvider
{
    public function register(): void
    {
        $this->app->singleton(Stripe::class, fn ($app) => new Stripe(config('services.stripe.key')));
    }

    public function boot(): void
    {
        Event::listen(PaymentSucceeded::class, SendReceipt::class);
    }
}
```

```rust
// src/app.rs
Application::configure()
    .with_services(|app| {
        app.singleton(|app| async move {
            Ok(Stripe::new(&app.config().section::<Services>().stripe_key))
        });
    })
    .booted(|app| {
        app.service_mut::<Events>().listen(send_receipt);
    })
```

Laravel Omega applications have no `AppServiceProvider`: `src/app.rs` registers and boots its services directly, after every package's provider. The phases are the same, and in Laravel Omega they're enforced by types: `with_services` can't use services, because nothing has been built yet, and `booted` gets every service, ready to wire together. Packages, and larger applications that want to group things, still write [service providers](providers.md), with the same two hooks as `register` and `boot`.

<a name="a-test"></a>
### A Test

```php
public function test_users_can_be_created(): void
{
    $this->postJson('/users', ['name' => 'Taylor', 'email' => 'taylor@laravel.com'])
        ->assertRedirect(route('users.show', 1));
}
```

```rust
#[tokio::test]
async fn users_can_be_created() {
    app::create()
        .post("/users")
        .json(&json!({ "name": "Taylor", "email": "taylor@laravel.com" }))
        .await
        .assert_redirect_to_route(users::show, 1);
}
```

See [HTTP Tests](testing.md).

<a name="the-translation-table"></a>
## The Translation Table

| PHP Laravel | Laravel Omega |
| --- | --- |
| `bootstrap/app.php` | `src/app.rs`, with `Application::configure()` |
| `bootstrap/providers.php` | `with_providers` in `src/app.rs` |
| `AppServiceProvider` | `with_services` and `booted` in `src/app.rs` |
| `config/*.php` | `.env`, and `src/config/*.rs` when you need code: functions returning typed sections |
| `config('app.name')` | `request.config().app.name` |
| `env('KEY', $default)` | `env.get("KEY").unwrap_or(default)`, in a config file |
| `App\` namespace | the `app` crate |
| `base_path()`, `storage_path(..)` | `config.app.base_path`, `config.app.storage_path(..)` |
| `php artisan serve` | `cargo run`, which stops gracefully on `SIGTERM` |
| `php artisan route:list` | `cargo run -- route:list` |
| `php artisan key:generate` | `cargo run -- key:generate` |
| `Route::get('/', ...)` | `route.get("/", ...)`, in a route file |
| `->name('users.show')` | Not needed: routes are identified by their handlers |
| `route('users.show', $user)` | `laravel::route(users::show, user.id)?` |
| `url('/about')` | `laravel::url("/about")` |
| `URL::signedRoute(...)` | `laravel::signed_route(handler, params)?` |
| `URL::temporarySignedRoute(...)` | `laravel::temporary_signed_route(handler, Duration::from_secs(..), params)?` |
| `->middleware('signed')` | `.middleware(ValidateSignature::new())` |
| `$request->hasValidSignature()` | `request.has_valid_signature()` |
| `ValidateSignature::except([...])` | `APP_SIGNED_URL_IGNORE=utm_source,..` |
| `redirect()->route(...)` | `Redirect::route(users::show, user.id)` |
| `back()` | `Redirect::back()` |
| `->with('status', ...)` | `.with("status", ..)` on a `Redirect` |
| `response()->download($path, $name)` | `File::download(path).name(name)` |
| `response()->file($path)` | `File::new(path)` |
| `response()->stream(...)` | Axum's `Body::from_stream(..)` |
| `response()->eventStream(...)` | `laravel::http::sse::EventStream` |
| Controller classes | Modules of handler functions |
| Constructor injection | `Inject<T>` handler arguments |
| `app(Stripe::class)` | `laravel::service::<Stripe>()` |
| `$this->app->singleton(...)` | `app.singleton(\|app\| async { .. })` |
| `$request->input('user.name')` | `request.input("user.name")` |
| `$request->boolean('subscribe')` | `request.boolean("subscribe")` |
| `$request->validate([...])` | `request.parse::<T>()?`, for now |
| `$request->merge([...])` | `request.merge(json!({ .. })).await?` |
| `abort(404)` | `laravel::abort!(404)` |
| `abort(429, headers: [...])` | `laravel::abort(429).with_header(..)` |
| An exception's `render()` or status | `exceptions.status::<E>(402)` |
| `ValidationException` | `InvalidInput`, with PHP Laravel's JSON shape |
| `Log::info('...', [...])` | `tracing::info!(field = .., "...")` |
| `Log::withContext([...])` | Automatic: every line carries the request's ID, method, path and route |
| `LOG_STACK=daily,stderr` | `LOG_CHANNEL=daily,stderr` |
| A Sentry log channel | `with_logging(..)`, adding Sentry's `tracing` layer |
| `$exceptions->report(fn (Throwable $e) => ...)` | `exceptions.report_all(\|error\| ..)` |
| `withRouting(health: '/up')` | `routing.health("/up")` |
| `config/cors.php` | `config.cors`, in a config file |
| `$middleware->trustHosts()` | On by default in production; `middleware.trust_hosts([..])` |
| `@method('DELETE')` | A hidden `_method` field, as in PHP Laravel |
| `abort_if(...)` | `laravel::abort_if(..)?` |
| `findOrFail` | `.or_abort(404)?` |
| `->withExceptions(...)` | `.with_exceptions(..)` |
| `$exceptions->render(fn (CardDeclined $e, Request $request) => ...)` | `exceptions.render(\|error: &CardDeclined, request, status\| ..)` |
| `$exceptions->shouldRenderJsonWhen(fn ($request) => $request->is('api/*'))` | Nothing: `api` routes always expect JSON |
| `session()->flash(...)` | `session.flash(..)`, with a `Session` argument |
| `Cookie::queue(...)` | `laravel::cookies().queue(..)` |
| `Crypt::encryptString(...)` | `laravel::crypt::encrypt_string(..)` |
| `once(fn () => ...)` | `laravel::once(\|\| async { .. }).await` |
| `Inertia::render('Page', [...])` | `inertia.render("Page", props! { .. })` |
| `HandleInertiaRequests::share()` | `inertia::Middleware::share` |
| `view('users.index', [...])` and Blade | `view("users.index", data! { .. })`, with Jinja templates: see [Coming From Blade](templates.md#coming-from-blade) |
| `@vite([...])` | `{{ vite(...) }}`, in a view |
| `@csrf`, `csrf_token()` | `{{ csrf_field() }}` and `{{ csrf_token() }}` in a view; `laravel::csrf_token()` in Rust |
| `View::share(...)` | `views.share(..)` in `with_views`, or `laravel::view::share(..)` for one request |
| `$this->mergeConfigFrom(...)` | A package's config section, with its defaults; apps change a setting with `config.section_mut::<T>()` |
| `$this->loadViewsFrom(...)` | `views.namespace("courier", laravel::embed!("resources/views"))`, in a provider's `views` hook |
| `$this->publishes([... => public_path('vendor/courier')])` | `routing.assets("courier", laravel::embed!("public"))`: served from the binary, nothing to publish |
| `$this->get('/')->assertOk()` | `app.get("/").await.assert_ok()` |
| `dd($value)` | `dbg!(value)` |

<a name="what-isnt-here-yet"></a>
## What Isn't Here Yet

Laravel Omega is young, and a few things you'll reach for aren't here yet: Eloquent and the database, validation rules, queues, the scheduler, authentication and more. The [documentation index](README.md#whats-next) keeps the list. Until they arrive, the Rust ecosystem has excellent crates for most of them, and since Laravel Omega is built on Axum, they plug right in.
