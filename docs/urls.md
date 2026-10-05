# URL Generation

- [Introduction](#introduction)
- [URLs for Routes](#urls-for-routes)
    - [Route Parameters](#route-parameters)
    - [Your Own Types as Parameters](#your-own-types-as-parameters)
    - [When Linking Fails](#when-linking-fails)
- [URLs for Paths](#urls-for-paths)
    - [Packages' Assets](#packages-assets)
- [Signed URLs](#signed-urls)
    - [Validating Signed Route Requests](#validating-signed-route-requests)
    - [Responding to Invalid Signed Routes](#responding-to-invalid-signed-routes)
- [Outside of a Request](#outside-of-a-request)

<a name="introduction"></a>
## Introduction

Laravel Omega provides several helpers to assist you in generating URLs for your application. These helpers are primarily helpful when building links in your templates and API responses, or when generating redirect responses to another part of your application.

<a name="urls-for-routes"></a>
## URLs for Routes

Laravel Omega routes don't have names. Instead, a route is identified by its handler, so the URL of a route is generated from the handler itself:

```rust
// route.get("/users/{user}", users::show);

let url = laravel::route(users::show, 1)?;    // "http://example.com/users/1"
```

This has a couple of lovely consequences. Links follow their route when its URI changes, since nothing but the route itself mentions the URI. And because the handler is a real function, renaming or removing it turns every link to it into a compile error, rather than a broken link you find in production.

A handler can even link to its own route, such as to its next page.

<a name="route-parameters"></a>
### Route Parameters

Parameters fill the route's `{placeholders}` in order. Pass a single value, a tuple of values, or `()` for none:

```rust
laravel::route(home, ())?;                         // "http://example.com/"
laravel::route(users::show, 1)?;                   // "http://example.com/users/1"
laravel::route(comments::show, (1, 2))?;           // "http://example.com/posts/1/comments/2"
```

You may also pass parameters by name. Any that aren't placeholders are added to the query string:

```rust
laravel::route(users::index, [("page", 2)])?;      // "http://example.com/users?page=2"
laravel::route(users::show, [("user", "1"), ("tab", "posts")])?;  // "http://example.com/users/1?tab=posts"
```

Values are percent-encoded for you.

<a name="your-own-types-as-parameters"></a>
### Your Own Types as Parameters

Strings and integers are parameters out of the box. To pass your own types, such as models, implement `RouteParam`:

```rust
use laravel::routing::RouteParam;

impl RouteParam for User {
    fn to_route_param(&self) -> String {
        self.id.to_string()
    }
}

let url = laravel::route(users::show, &user)?;
```

<a name="when-linking-fails"></a>
### When Linking Fails

Generating a route's URL returns a `laravel::Result`, since it can fail:

- when the handler handles no route;
- when the handler handles routes with different URIs, so there's no telling which one you mean. Give each route its own handler, or make the others [redirect routes](routing.md#redirect-routes);
- when a parameter is missing.

In a handler that returns `laravel::Result`, the `?` operator turns a failure into an error response, with a message explaining exactly what went wrong.

<a name="urls-for-paths"></a>
## URLs for Paths

The `url` helper generates an absolute URL for any path in your application:

```rust
let url = laravel::url("/about");     // "http://example.com/about"
```

As with PHP Laravel's `url()`, trailing slashes are trimmed, so `url("/")` is `http://example.com`, and a URL is returned as it is, such as `https://laravel.com` or `mailto:taylor@laravel.com`, so you may pass along whatever you were given.

<a name="packages-assets"></a>
### Packages' Assets

The `vendor_asset` helper generates the URL of an asset a [package](packages.md#assets) serves, with a hash of the file, so the URL changes when the file does:

```rust
let url = laravel::vendor_asset("inspire", "inspire.css");   // "http://example.com/vendor/inspire/inspire.css?id=34b6aba934cd2bfe"
```

<a name="signed-urls"></a>
## Signed URLs

Laravel Omega allows you to easily create "signed" URLs to routes. These URLs have a "signature" appended to the query string that allows Laravel Omega to verify that the URL has not been modified since it was created. Signed URLs are especially useful for routes that are publicly accessible yet need a layer of protection against URL manipulation.

For example, you might use signed URLs to implement a public "unsubscribe" link that is emailed to your customers. To create a signed URL to a route, use the `signed_route` helper:

```rust
let url = laravel::signed_route(newsletter::unsubscribe, user.id)?;
```

The signature covers the whole URL: its scheme, host, path and query string. Changing any of it, such as the user's ID, makes the signature invalid.

If you would like to generate a temporary signed route URL that expires after a specified amount of time, use `temporary_signed_route`. When Laravel Omega validates a temporary signed route URL, it will ensure that the expiration timestamp that is encoded into the signed URL has not elapsed. The expiration may be a `Duration` from now, or the `SystemTime` it expires at:

```rust
use std::time::Duration;

let url = laravel::temporary_signed_route(invoices::download, Duration::from_secs(30 * 60), invoice.id)?;
```

Signatures are made with your application's `APP_KEY`, so generating one fails if you don't have a key. Since the signature and expiration are carried in the `signature` and `expires` query parameters, those names can't be used for your own parameters.

> [!NOTE]
> Laravel Omega computes signatures as PHP Laravel does, so a Laravel Omega application and a PHP Laravel application sharing an `APP_KEY` accept each other's absolute signed URLs, which is handy while moving an application from one to the other. The URLs themselves may differ in their query's order and encoding, and PHP Laravel's relative signed URLs aren't supported.

<a name="validating-signed-route-requests"></a>
### Validating Signed Route Requests

To verify that an incoming request has a valid signature, assign the `ValidateSignature` [middleware](middleware.md#assigning-middleware-to-routes) to the route:

```rust
use laravel::http::middleware::ValidateSignature;

route.get("/unsubscribe/{user}", newsletter::unsubscribe).middleware(ValidateSignature::new());
```

Or, check the signature yourself, with the request's `has_valid_signature` method:

```rust
pub async fn unsubscribe(request: Request) -> laravel::Result<Redirect> {
    laravel::abort_unless(request.has_valid_signature(), 403)?;

    // ...
}
```

Sometimes, you may need to allow your application's frontend, or a service such as your email provider's link tracking, to add parameters to a signed URL. Let the middleware ignore them:

```rust
ValidateSignature::new().ignore(["utm_source", "utm_campaign"])
```

To ignore parameters on every signed URL, such as the ones your email provider adds to every link, list them in `APP_SIGNED_URL_IGNORE` instead. They're ignored by `has_valid_signature` too:

```ini
APP_SIGNED_URL_IGNORE=utm_source,utm_campaign,fbclid
```

Ignored parameters can be changed by anyone, so don't trust their values. The `expires` parameter is never ignored, even if you ask, since ignoring it would let anyone extend a temporary link.

Signed URLs are validated against the scheme and host the request was made to. If your application runs behind a load balancer that terminates TLS, make sure it's [trusted](middleware.md#trusting-proxies), so a URL signed for `https` isn't checked as `http`.

<a name="responding-to-invalid-signed-routes"></a>
### Responding to Invalid Signed Routes

When someone visits a signed URL that has an invalid or expired signature, they receive a `403` response. The error is an `InvalidSignature`, which tells you why: `InvalidSignature::Incorrect` when the URL was changed or never signed, or `InvalidSignature::Expired` when a temporary link's time has passed. To customize the response, such as offering a fresh link when one expired, register a [renderer](errors.md#rendering-errors):

```rust
use laravel::routing::InvalidSignature;

exceptions.render(|invalid: &InvalidSignature, _request, status| {
    (*invalid == InvalidSignature::Expired).then_some((status, "This link has expired. Please request a new one."))
});
```

<a name="outside-of-a-request"></a>
## Outside of a Request

While handling a request, URLs start with the scheme and host the request was made to. In [`Application::scope`](context.md#working-outside-a-request), where there's no request, they start with your application's `APP_URL` instead. Either way, the helpers need the application's [context](context.md), so they can't be used in a task you spawned without taking the context along.
