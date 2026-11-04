# Request lifecycle

- [Introduction](#introduction)
- [Starting up](#starting-up)
    - [Creating the application](#creating-the-application)
    - [Booting](#booting)
- [Handling a request](#handling-a-request)
    - [The kernel](#the-kernel)
    - [Global middleware and routing](#global-middleware-and-routing)
    - [The route](#the-route)
- [Focus on service providers](#focus-on-service-providers)

<a name="introduction"></a>
## Introduction

You feel more confident with a tool when you understand how it works. This guide gives you a high-level tour of a Laravel Rust application: how it starts, how it handles a request, and how the response makes its way back out. Along the way, you'll see where to register services, add middleware, and handle errors. If some of the terms are new, don't worry. Each one links to the guide that covers it.

<a name="starting-up"></a>
## Starting up

<a name="creating-the-application"></a>
### Creating the application

Your application begins in `src/app.rs`, with `Application::configure()`. The builder collects your providers, routes, middleware, and other settings, but nothing runs yet. Your `main` function calls `run()` to start the application, and your tests call `create()`. Laravel Rust then puts the application together in this order:

1. **Configuration.** Laravel Rust reads your environment variables and `.env` file. [Service providers](providers.md) set their defaults, then your [config files](configuration.md#config-files) run, so your application has the last word.
2. **Providers register.** Each package's provider declares its services and adds its routes, middleware, commands, and so on.
3. **Your application registers.** Laravel Rust finds your [service functions](container.md#service-functions), listeners, and commands. Then your `with_services`, `with_routing`, `with_middleware`, and other callbacks in `src/app.rs` run, after every provider.
4. **Everything is checked.** Mistakes such as an invalid environment variable, two routes that conflict, or a task scheduled for a command that doesn't exist stop the application with a list of what's wrong.

These steps run in every test too, so a mistake in your routes fails your test suite instead of a request in production.

<a name="booting"></a>
### Booting

Next, the application boots: every provider's `boot` method runs, followed by your application's `booted` callbacks. The application boots once, before it serves its first request or runs a command, and every request and command after that shares its [services](container.md#services-are-shared). If a boot hook fails, the application stops before it handles anything.

Booting doesn't build your services. Laravel Rust builds each one the first time something asks for it, such as a handler's `Inject<T>` argument, and then shares it.

<a name="handling-a-request"></a>
## Handling a request

<a name="the-kernel"></a>
### The kernel

Every request first enters Laravel Rust's HTTP kernel. Think of the kernel as a black box that is your whole application: it receives a request and returns a response. Before it passes the request on, the kernel gives it a [request ID](logging.md#request-ids) for your logs and a [context](context.md), which helpers such as `laravel::config()` and `laravel::url::route` read.

The kernel also [renders errors as responses](errors.md). Any error or panic that nothing else handled becomes an error page, so one failing request never takes down the server.

<a name="global-middleware-and-routing"></a>
### Global middleware and routing

Next, the request passes through the global [middleware](middleware.md), which run on every request, before routing. They handle work such as CORS, and trimming the strings in form input.

Then the router finds the route that matches the request. If no route matches, Laravel Rust serves a matching file from `public/`. If no file matches either, your fallback route handles the request, or the response is a `404`.

<a name="the-route"></a>
### The route

The matched route runs its middleware, then its handler:

1. **The route file's group.** Routes from your web route file run the `web` group, which starts the session, checks the CSRF token, and, in the skeleton, shares data with your Inertia pages. API routes run the `api` group.
2. **The route's own middleware.** These come from the route and from the groups it's in, such as authentication.
3. **The handler.** It does your application's work and returns a response.

The response then travels back out through the middleware in reverse order, giving each a chance to inspect or change it. When a handler returns an error or panics, Laravel Rust renders the error page first, so the route's middleware see a finished response, just like any other.

<a name="focus-on-service-providers"></a>
## Focus on service providers

Packages plug into an application through service providers, which configure, register, and boot their services, and can add routes, middleware, and more. Your application doesn't need a provider of its own, because `src/app.rs` has the same hooks, such as `with_services` and `booted`, and they always run after every package's provider. [Service providers](providers.md) covers these hooks in detail.
