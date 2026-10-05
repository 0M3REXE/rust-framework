# Installation

- [Meet Laravel Omega](#meet-laravel)
    - [Why Laravel Omega?](#why-laravel)
- [Creating an Application](#creating-an-application)
    - [Running the Application](#running-the-application)
    - [Running in Production](#running-in-production)
- [Next Steps](#next-steps)

<a name="meet-laravel"></a>
## Meet Laravel Omega

Laravel Omega is a web application framework for Rust, with expressive, elegant APIs inspired by PHP Laravel. It takes care of the parts every web application needs (routing, middleware, sessions, encryption, error handling and testing) so you can focus on what makes your application yours.

Laravel Omega is built on [Axum](https://docs.rs/axum), much as PHP Laravel is built on Symfony's HTTP components. Your handlers are Axum handlers, so any Axum extractor or Tower layer works in a Laravel Omega application. Day to day, though, you'll program against Laravel Omega's own API: its router, request, middleware, errors and test client. When you do need to reach underneath, Axum is re-exported as `laravel::axum`.

<a name="why-laravel"></a>
### Why Laravel Omega?

If you love PHP Laravel, you'll feel at home: service providers, a service container, `bootstrap/app.php`-style configuration, `abort(404)`, flash data, `once`, and HTTP tests that read like sentences. If you love Rust, you'll find those ideas expressed the way you'd expect:

- **Mistakes are caught early.** Routes are checked when the application starts, and every problem is listed at once. Using a service before it's built doesn't compile. Linking to a route whose handler you renamed doesn't compile either.
- **Configuration is typed.** There are no string keys to mistype: settings are fields, and an invalid environment variable stops the application with its name instead of being quietly ignored.
- **Costs are visible.** Nothing reads a request body unless something asks for it, and where it might, there's an `.await` to show it.
- **It's compatible with PHP Laravel where it counts.** Laravel Omega encrypts data exactly as PHP Laravel does, so the two can share encrypted values.

<a name="creating-an-application"></a>
## Creating an Application

Every new Laravel Omega application starts from the application skeleton, `laravel-omega-skeleton`, which is to Laravel Omega what `laravel/laravel` is to PHP Laravel. It pairs the framework with [Inertia](inertia.md), React, TypeScript, Tailwind and Vite.

Before you begin, make sure you have a recent Rust toolchain (Rust 1.91 or later) and Node.js installed. Then copy the skeleton, and from its directory, create your `.env` file and generate an encryption key:

```shell
cp .env.example .env
cargo run -- key:generate
```

The `key:generate` command sets `APP_KEY` in your `.env` file. The key encrypts your application's cookies and sessions, so keep it secret, and don't change it once your application is in use.

> [!NOTE]
> The skeleton's library is always named `app`, whatever you call your project, much like PHP Laravel's `App` namespace. To rename your project, you only need to change the `name` in the `[package]` section of `Cargo.toml`.

<a name="running-the-application"></a>
### Running the Application

Install your frontend dependencies, then start Vite and Laravel Omega in two terminals:

```shell
npm install
npm run dev
```

```shell
cargo run
```

Your application is now running at `http://127.0.0.1:8000`. While Vite runs, pages load their assets from it, and pages are server-side rendered through it, so you can edit your React components and see the changes right away.

<a name="running-in-production"></a>
### Running in Production

For production, build your assets and the server-side rendering bundle, start the SSR server, and run your application in release mode:

```shell
npm run build:ssr
node bootstrap/ssr/app.js
cargo run --release
```

Start your application from its root directory, or tell it where its files are with [`APP_BASE_PATH`](configuration.md#the-base-path). Before deploying, make sure `APP_ENV` is `production` and `APP_DEBUG` is `false` in your environment. Debug mode shows detailed error pages, which are wonderful in development and something you never want your users to see.

Your application is ready for the platforms you'll deploy it to. Point your load balancer's health checks at its [health route](routing.md#the-health-route), `/up`, and when a deploy replaces it, it [stops gracefully](console.md#stopping-gracefully), finishing the requests in progress first.

<a name="next-steps"></a>
## Next Steps

Now that you've created your application, you may be wondering what to learn next. We suggest getting comfortable with the following:

- [Configuration](configuration.md)
- [Directory Structure](structure.md)
- [Routing](routing.md)
- [Request Lifecycle](lifecycle.md)
- [HTTP Tests](testing.md)
