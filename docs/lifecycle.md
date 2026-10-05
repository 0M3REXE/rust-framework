# Request Lifecycle

- [Introduction](#introduction)
- [Starting Up](#starting-up)
    - [Creating the Application](#creating-the-application)
    - [Booting](#booting)
- [Handling a Request](#handling-a-request)
    - [The Kernel](#the-kernel)
    - [Global Middleware and Routing](#global-middleware-and-routing)
    - [The Route](#the-route)
- [Focus on Service Providers](#focus-on-service-providers)

<a name="introduction"></a>
## Introduction

When using any tool in the "real world", you feel more confident if you understand how that tool works. Application development is no different. When you understand how your development tools function, you feel more comfortable and confident using them.

The goal of this document is to give you a good, high-level overview of how Laravel Omega works. By getting to know the overall framework better, everything feels less "magical" and you will be more confident building your applications. If you don't understand all of the terms right away, don't lose heart! Just try to get a basic grasp of what is going on, and your knowledge will grow as you explore other sections of the documentation.

<a name="starting-up"></a>
## Starting Up

<a name="creating-the-application"></a>
### Creating the Application

Your application begins in `src/app.rs`, with `Application::configure()`. Like PHP Laravel's `bootstrap/app.php`, it describes your application: its config files, service providers, routes, middleware and error handling. Nothing happens yet; the builder only collects your choices.

When the application is created, by `try_create()` in your `main` function or `create()` in your tests, Laravel Omega puts it together, in this order:

1. **Configuration.** The environment is read, after loading `.env`. Every service provider sets its config defaults, then your config files run, so your application has the last word. If any environment variable was invalid, the application stops here, listing them all.
2. **Services.** With the configuration final, every service provider registers its services.
3. **Middleware and routes.** Every provider adds its middleware, then your `with_middleware` runs. Every provider adds its routes, then your `with_routing` runs. Both receive the final configuration.
4. **Checking.** The encryption key is checked, and every route is validated: two routes for the same method and URI, or paths that conflict, stop the application with a list of every problem.

Because all of this happens when the application is created, it happens in every test, too. A mistake in your routes fails your test suite right away, never in the middle of a request.

<a name="booting"></a>
### Booting

Your services are built when the application boots: just before it starts serving, or on the first request a test sends. Each service is built once, in the order its dependencies need, and then every provider's `boot` method runs, with every service built and ready to be wired together.

From then on, your services are shared, read-only, with every request.

<a name="handling-a-request"></a>
## Handling a Request

<a name="the-kernel"></a>
### The Kernel

Every request first passes through Laravel Omega's HTTP kernel, which does the work every request needs:

1. **Trusted proxies.** `X-Forwarded-*` headers are removed unless the request came through a [trusted proxy](middleware.md#trusting-proxies), so clients can't pretend to be on another host, scheme or IP address.
2. **The request ID and log span.** The request gets its [ID](logging.md#request-ids), and everything that follows runs in a span that tags every log line with it.
3. **The context.** The request gets its [context](context.md), which helpers such as `laravel::route` and `laravel::cookies` read.
4. **Errors and panics.** Anything below that fails is [rendered as a response](errors.md), and a panic becomes a `500` rather than a dropped connection.
5. **Services.** The application boots, if it hasn't yet, and the request gets its services.

Requests for the [health route](routing.md#the-health-route) are answered here, once the application has booted, before any middleware runs.

On the way back out, the kernel sends any cookies you queued, returns the request's ID in `X-Request-Id`, and logs a line with the method, path, status and duration.

<a name="global-middleware-and-routing"></a>
### Global Middleware and Routing

Next, the request passes through the global [middleware](middleware.md), which runs for every request, before it's routed: by default, `TrustHosts`, `HandleCors`, `SpoofMethods`, `TrimStrings` and `ConvertEmptyStringsToNull`, plus any you've appended.

Then the router finds the route that matches the request. If no route matches, a file in `public/` is served, if there is one; otherwise your fallback route handles the request, or the response is a `404`.

<a name="the-route"></a>
### The Route

The matched route runs its middleware, then its handler:

1. **The route file's group.** Routes from your web route file run the `web` group (`EncryptCookies`, `StartSession`, `PreventRequestForgery` and, in the skeleton, `HandleInertiaRequests`). API routes run the `api` group.
2. **The route's own middleware**, from the route and the groups it's in.
3. **The handler**, within the route's [limits](middleware.md#limits) on body size and time, which returns a response.

Errors from the handler and the route's own middleware are rendered just inside the route file's group, so error pages are rendered with everything that group set up, such as the session. The response then travels back out through the same middleware, in reverse.

<a name="focus-on-service-providers"></a>
## Focus on Service Providers

Service providers are the key to how packages plug into a Laravel Omega application. They configure, register and boot services, and add routes and middleware.

Your application has the same hooks without a provider: `src/app.rs` registers its own services with `with_services` and wires them together with `booted`, after every package's provider has run. You can read all about them in the [service provider documentation](providers.md).
