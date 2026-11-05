# Directory structure

- [Introduction](#introduction)
- [The root directory](#the-root-directory)
- [The `src` directory](#the-src-directory)
    - [Adding your own modules](#adding-your-own-modules)
- [The `resources` directory](#the-resources-directory)

<a name="introduction"></a>
## Introduction

A new Laravel Rust application gives your routes, handlers, models, and frontend files a predictable home, so you, your teammates, and your agents always know where to look. You're free to organize your modules however you like, but the skeleton's layout is a great place to start.

A new application starts with these files:

```text
.
├── .env.example
├── Cargo.toml
├── build.rs
├── package.json
├── vite.config.ts
├── database/
│   └── migrations/
│       ├── 0001_01_01_000000_create_users_table.rs
│       └── 0001_01_01_000001_create_jobs_table.rs
├── public/
│   └── favicon.ico
├── resources/
│   ├── css/
│   │   └── app.css
│   ├── images/
│   ├── js/
│   │   ├── app.tsx
│   │   └── pages/
│   │       ├── Error.tsx
│   │       └── Welcome.tsx
│   └── views/
│       └── app.html
├── src/
│   ├── app.rs
│   ├── lib.rs
│   ├── main.rs
│   ├── testing.rs
│   ├── config/
│   │   ├── mod.rs
│   │   ├── cache.rs
│   │   ├── database.rs
│   │   ├── services.rs
│   │   └── ...
│   ├── console/
│   │   ├── mod.rs
│   │   └── inspire.rs
│   ├── events/
│   │   └── mod.rs
│   ├── http/
│   │   ├── mod.rs
│   │   ├── handlers/
│   │   │   ├── mod.rs
│   │   │   └── welcome.rs
│   │   └── middleware/
│   │       ├── mod.rs
│   │       └── handle_inertia_requests.rs
│   ├── listeners/
│   │   └── mod.rs
│   ├── models/
│   │   ├── mod.rs
│   │   └── user.rs
│   └── routes/
│       ├── mod.rs
│       ├── api.rs
│       ├── channels.rs
│       └── web.rs
├── storage/
│   ├── app/
│   ├── framework/
│   │   └── sessions/
│   └── logs/
└── tests/
    ├── api.rs
    └── welcome.rs
```

Git ignores the paths that appear once you start working: Cargo's `target/`, npm's `node_modules/`, Vite's built assets in `public/build/`, the SSR bundle in `bootstrap/ssr/`, and the `.env` file you copy from `.env.example`.

<a name="the-root-directory"></a>
## The root directory

| Path | What it holds |
| --- | --- |
| `Cargo.toml` | Your project's name, dependencies, and the framework's [Cargo features](database.md#drivers). Its library is always named `app`, so your code never mentions the project's name. |
| `build.rs` | Rebuilds your application when you add a migration. |
| `.env` | Your [environment configuration](configuration.md#environment-configuration). |
| `database/migrations/` | Your [migrations](migrations.md), one Rust file per change. |
| `src/` | Your application's Rust code. |
| `resources/` | Your frontend: page components, styles, images, and the root view. |
| `public/` | Static files, such as your favicon and built assets, served as-is when no route matches. |
| `storage/app/` | Files your application keeps, such as uploads or a SQLite database. |
| `storage/framework/sessions/` | Session files, with the `file` session driver. |
| `storage/logs/` | Log files, with the `daily` [log channel](logging.md#channels). |
| `bootstrap/ssr/` | The server-side rendering bundle, built by `npm run build:ssr`. |
| `tests/` | Your [tests](testing.md). |

<a name="the-src-directory"></a>
## The `src` directory

| Path | What it holds |
| --- | --- |
| `src/main.rs` | The binary, which serves your application or runs a [console command](console.md). |
| `src/app.rs` | Configures your application: its migrations, packages' [service providers](providers.md), authentication, routes, and middleware. `app::configure()` returns the builder, and `app::create()` builds it. |
| `src/lib.rs` | Declares your application's modules. |
| `src/testing.rs` | Creates an isolated application for `#[laravel::test]`. Customize your tests' configuration here. |
| `src/config/` | Your [config files](configuration.md#config-files), such as database connections and cache stores, and your [own config sections](configuration.md#your-own-config-sections) in `services.rs`. |
| `src/console/` | Your [console commands](console.md#writing-commands), such as the example `inspire` command, and the [schedule](scheduling.md) that runs them. |
| `src/events/` | Your [events](events.md). |
| `src/listeners/` | Your event listeners. |
| `src/models/` | Your [models](models.md), such as `User`. |
| `src/routes/web.rs` | Web routes, with sessions, cookies, CSRF protection, and Inertia. |
| `src/routes/api.rs` | API routes, prefixed with `/api` and stateless. |
| `src/routes/channels.rs` | Authorization for your private [broadcast channels](broadcasting.md). |
| `src/http/handlers/` | Your [handlers](handlers.md): async functions, in a module per resource. |
| `src/http/middleware/` | Your [middleware](middleware.md), including `HandleInertiaRequests`, which shares data with every page. |

Laravel Rust finds your config files, commands, schedule, and listeners by their attributes, so you don't register them in `src/app.rs`.

<a name="adding-your-own-modules"></a>
### Adding your own modules

As your application grows, you'll add code the skeleton has no directory for yet, such as [jobs](queues.md), [mail](mail.md), [notifications](notifications.md), and [policies](authorization.md). Give each kind a module of its own, such as `src/jobs/` or `src/mail/`, and declare it in `src/lib.rs`:

```rust
// src/lib.rs
pub mod jobs;
pub mod mail;
```

Rust only compiles the modules you declare. If you forget the `mod` line, Laravel Rust can't find the listeners, commands, or config files inside, and your code never runs.

<a name="the-resources-directory"></a>
## The `resources` directory

| Path | What it holds |
| --- | --- |
| `resources/views/app.html` | The [root view](inertia.md#the-root-view): the HTML document your pages render in. |
| `resources/js/app.tsx` | Your frontend's entry point, which starts Inertia. |
| `resources/js/pages/` | Your page components, such as `Welcome.tsx`, rendered by name from your handlers. |
| `resources/css/` | Your styles. |
| `resources/images/` | Images your pages import, bundled by Vite. |
