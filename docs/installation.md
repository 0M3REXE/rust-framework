# Installation

- [Meet Laravel Rust](#meet-laravel)
- [Creating an application](#creating-an-application)
    - [Running the application](#running-the-application)
- [Initial configuration](#initial-configuration)
    - [Databases and migrations](#databases-and-migrations)
- [Running in production](#running-in-production)
- [Next steps](#next-steps)

<a name="meet-laravel"></a>
## Meet Laravel Rust

Laravel Rust is a web application framework for Rust. It handles what every web application needs, like routing, middleware, sessions, databases, queues, and testing, so you can focus on what your application does.

Laravel Rust is built on [Axum](https://docs.rs/axum), so any Axum extractor or Tower layer works in your application. Day to day, you'll use Laravel Rust's own router, request, middleware, and test client. When you need Axum directly, Laravel Rust re-exports it as `laravel::axum`.

<a name="creating-an-application"></a>
## Creating an application

New applications start from the `laravel-rust-skeleton` application skeleton, which pairs the framework with [Inertia](inertia.md), React, TypeScript, Tailwind, and [Vite Plus](https://viteplus.dev/).

You'll need Rust 1.99 or later, and Node.js 22.18+ (on 22.x), 24.11+ (on 24.x), or 26+. For now, the projects depend on each other through sibling paths, so follow the [workspace setup](https://github.com/laravel/omega-workspace#setup) and work in its `rust/` directory. A standalone copy won't build without adjusting those dependencies.

From the skeleton's directory, create your `.env` file and generate an encryption key:

```shell
cp .env.example .env
cargo run -- key:generate
```

The `key:generate` command sets `APP_KEY` in your `.env` file. This key encrypts your cookies and sessions, so keep it secret. To change it later, follow the [key rotation guide](encryption.md#gracefully-rotating-encryption-keys).

> [!NOTE]
> The skeleton's library is always named `app`, whatever you call your project, so your imports start with `app::`. To rename your project, change the `name` in the `[package]` section of `Cargo.toml`.

<a name="running-the-application"></a>
### Running the application

Install your frontend dependencies, then start your application, a queue worker, and Vite Plus together:

```shell
npm install
npm run dev
```

Your application is now running at `http://127.0.0.1:8000`, ready for your first route. When you change your Rust code or `.env`, the server and the queue worker rebuild and restart, and the page in your browser [refreshes](templates.md#assets-with-vite) once the server is back. Compile errors appear in the terminal.

To run one process on its own, use `npm run dev:server`, `npm run dev:queue`, or `npm run dev:vite`. Plain `cargo run` starts the application without watching for changes.

While Vite runs, frontend edits appear in the browser through hot reloading, and the page refreshes when you edit a template in `resources/views/`. Server-side rendering is off by default. To render pages on the server through Vite too, set `INERTIA_SSR=true` in `.env`.

To check your frontend's formatting, lint rules, and types, run `npm run check`, or `npm run check:fix` to apply fixes.

<a name="initial-configuration"></a>
## Initial configuration

Laravel Rust needs almost no configuration to get started. Settings that change between your machine and your servers, such as database URLs and API keys, live in your `.env` file. Keep `.env` out of source control: each developer and server has its own, and it holds your secrets. The [configuration guide](configuration.md) covers `.env` and the config files in `src/config/`.

<a name="databases-and-migrations"></a>
### Databases and migrations

The skeleton uses PostgreSQL, with a `laravel` database on your machine:

```ini
DB_CONNECTION=postgres
DATABASE_URL=postgres://postgres@127.0.0.1/laravel
```

Change `DATABASE_URL` to match your database's user and password, then run your [migrations](migrations.md) to create the `users` table and the queue's tables:

```shell
cargo run -- migrate
```

If the database doesn't exist yet, `migrate` offers to create it.

You may use SQLite or MySQL instead. Enable the driver's Cargo feature on `laravel-rust` in `Cargo.toml`, such as `database-sqlite` in place of `database-postgres`, then point `.env` at the database:

```ini
DB_CONNECTION=sqlite
DATABASE_URL=sqlite://storage/app/database.sqlite?mode=rwc
```

The `?mode=rwc` creates the SQLite file the first time your application connects. The skeleton's migrations use PostgreSQL's SQL, so check them before you run them on another database. The [database guide](database.md#configuration) covers connections in detail.

<a name="running-in-production"></a>
## Running in production

To try production mode, stop Vite, build your frontend assets, and run the application in release mode:

```shell
npm run build
cargo run --release
```

For SSR, set `INERTIA_SSR=true`, build with `npm run build:ssr` instead, and run `node bootstrap/ssr/app.js` alongside your application.

Start your application from its root directory, or tell it where its files are with [`APP_BASE_PATH`](configuration.md#the-base-path).

> [!WARNING]
> Before deploying, check that `APP_ENV` is `production` and `APP_DEBUG` is `false`. In production, debug pages expose your application's details.

The skeleton includes a [health route](routing.md#the-health-route) at `/up` for your load balancer, and the server [shuts down gracefully](console.md#stopping-gracefully), giving requests in progress time to finish.

<a name="next-steps"></a>
## Next steps

Start with these guides as you build your first routes:

- [Configuration](configuration.md)
- [Directory structure](structure.md)
- [Routing](routing.md)
- [Request lifecycle](lifecycle.md)
- [Testing](testing.md)
