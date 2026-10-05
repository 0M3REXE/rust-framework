# Laravel Omega

A full-stack Rust web framework, inspired by PHP Laravel. This crate is the framework, `laravel/framework`'s counterpart; new applications start from the [`laravel-omega-skeleton`](../laravel-omega-skeleton) skeleton.

Laravel Omega is built on [Axum](https://docs.rs/axum) the way PHP Laravel is built on Symfony's HTTP components. Handlers are Axum handlers, so any Axum extractor or Tower layer works, but applications program against Laravel Omega's own API: its router, requests, middleware, errors and test client.

```rust
use laravel::prelude::*;

pub fn routes(route: &mut Router) {
    route.get("/", home);
    route.post("/users", store);
}

async fn home() -> &'static str {
    "Welcome to Laravel"
}

async fn store(request: Request) -> laravel::Result<Redirect> {
    let name = request.string("name").or_abort(422)?;
    // ...

    Redirect::route(home, ())
}
```

```rust
#[tokio::test]
async fn users_can_be_created() {
    app::create()
        .post("/users")
        .json(&json!({ "name": "Taylor" }))
        .await
        .assert_redirect_to_route(home, ());
}
```

## Documentation

The [documentation](docs/README.md) covers everything, from [installation](docs/installation.md) and [routing](docs/routing.md) to [service providers](docs/providers.md), [sessions](docs/session.md), [Inertia](docs/inertia.md) and [testing](docs/testing.md).

## Development

```bash
cargo test
cargo clippy --all-targets
```
