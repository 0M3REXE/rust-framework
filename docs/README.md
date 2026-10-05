# Laravel Omega Documentation

Welcome! Laravel Omega is a full-stack Rust web framework with the feel of PHP Laravel (expressive APIs, sensible conventions, and first-class frontend integration), written the way an experienced Rust developer would expect: typed, explicit about cost, and free of surprises.

If you're new here, start with [Installation](installation.md) and then read [Routing](routing.md). Coming from PHP Laravel? Start with [Coming From PHP Laravel](coming-from-laravel.md), which translates what you know into Laravel Omega. You'll find most concepts where you expect them, and each page points out where Laravel Omega does things differently, and why.

<a name="the-prelude"></a>
### The Prelude

Most of the examples in these docs assume Laravel Omega's prelude, which imports what most applications and packages use in one line:

```rust
use laravel::prelude::*;
```

It brings in `Application`, `Request`, `Redirect`, `Router`, `Json`, `StatusCode`, `Middleware`, `Session`, the service provider and container types, and the `OrAbort` trait, among others. It leaves out `Result` and `Error`, which would shadow the standard library's, so write those as `laravel::Result` and `laravel::Error`.

## Getting Started

- [Installation](installation.md)
- [Coming From PHP Laravel](coming-from-laravel.md)
- [Configuration](configuration.md)
- [Directory Structure](structure.md)

## Architecture Concepts

- [Request Lifecycle](lifecycle.md)
- [Service Container](container.md)
- [Service Providers](providers.md)
- [The Context](context.md)

## The Basics

- [Routing](routing.md)
- [Middleware](middleware.md)
- [CSRF Protection](csrf.md)
- [Handlers](handlers.md)
- [Requests](requests.md)
- [Responses](responses.md)
- [URL Generation](urls.md)
- [Session](session.md)
- [Cookies](cookies.md)
- [Error Handling](errors.md)
- [Logging](logging.md)

## Frontend

- [Inertia](inertia.md)
- [Views](views.md)
- [Templates](templates.md)
- [htmx](htmx.md)

## Digging Deeper

- [Console](console.md)
- [Package Development](packages.md)

## Security

- [Encryption](encryption.md)

## Testing

- [HTTP Tests](testing.md)

<a name="whats-next"></a>
## What's Next

Laravel Omega is young, and some of what you'd expect from PHP Laravel isn't here yet: resource routes, route model binding, optional route parameters and constraints, rate limiting, validation, the database (and with it a database session driver), queues, the scheduler and maintenance mode.

Validation is the next big piece. Rather than porting PHP Laravel's string rules, Laravel Omega will lead with typed input: a `Valid<T>` extractor that deserializes the request into your own type, validates it, and responds with a `422` (or, for Inertia, redirects back with the errors) when it fails.
