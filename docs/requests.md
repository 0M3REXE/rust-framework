# Requests

- [Introduction](#introduction)
- [Accessing the Request](#accessing-the-request)
- [Request Path, Host and Method](#request-path-host-and-method)
- [Request Headers](#request-headers)
- [Content Negotiation](#content-negotiation)
- [Input](#input)
    - [Retrieving Input](#retrieving-input)
    - [Typed Input Values](#typed-input-values)
    - [Determining if Input Is Present](#determining-if-input-is-present)
    - [Deserializing Input](#deserializing-input)
    - [Body Size](#body-size)
- [Input in Middleware](#input-in-middleware)
    - [Changing Input](#changing-input)
    - [Transforming Input](#transforming-input)
- [Cookies](#cookies)

<a name="introduction"></a>
## Introduction

Laravel Omega's `Request` provides an object-oriented way to interact with the current HTTP request being handled by your application, as well as retrieve the input, cookies and headers that were submitted with it. Its helpers will feel familiar if you've used PHP Laravel's.

<a name="accessing-the-request"></a>
## Accessing the Request

To obtain the current request in a handler, take a `Request` argument:

```rust
use laravel::Request;

pub async fn store(request: Request) -> laravel::Result<Redirect> {
    let name = request.string("name").or_abort(422)?;

    // Store the user...

    Redirect::route(users::index, ())
}
```

As a handler argument, `Request` reads the request's body, so JSON and form input are available right away. Because it reads the body, it must be the handler's last argument.

<a name="request-path-host-and-method"></a>
## Request Path, Host and Method

```rust
request.path();          // "/users/1"
request.url();           // "https://example.com/users/1", without the query string
request.full_url();      // "https://example.com/users/1?tab=posts"
request.root();          // "https://example.com"
request.method();        // &Method::GET

if request.is("admin/*") {
    // The path matches the pattern...
}

if *request.method() == Method::POST {
    // ...
}
```

The client's IP address, as reported by a [trusted proxy](middleware.md#trusting-proxies) or the connection itself, is available from `request.ip()`.

<a name="request-headers"></a>
## Request Headers

```rust
let agent = request.header("user-agent");          // Option<&str>
let token = request.bearer_token();                // from `Authorization: Bearer ...`
let headers = request.headers();                   // every header
```

<a name="content-negotiation"></a>
## Content Negotiation

```rust
request.wants_json();     // the client's preferred type is JSON
request.expects_json();   // an `api` route, or the client asked for JSON, or made an AJAX request without preferring HTML
request.ajax();           // an `X-Requested-With: XMLHttpRequest` request
```

Laravel Omega's [error handler](errors.md) uses `expects_json` to decide whether to render an error as JSON or as an HTML page. Unlike PHP Laravel's `expectsJson`, it's true for every request to a route in the `api` group, whatever its headers, so an API client that sends no `Accept` header still gets JSON errors.

<a name="input"></a>
## Input

<a name="retrieving-input"></a>
### Retrieving Input

You may access all of the user's input, from the query string merged with a JSON or URL-encoded form body, without worrying about which HTTP verb was used. Multipart bodies, which carry file uploads, aren't read yet:

```rust
let all = request.all();                   // &Map<String, Value>
let name = request.input("name");          // Option<&Value>
```

Nested input, from a JSON body or form fields such as `user[name]` and `tags[]`, is reached with "dot" notation:

```rust
let name = request.input("user.name");
let first_tag = request.input("tags.0");
```

As in PHP, form fields may be nested up to 64 levels deep. A field nested deeper is ignored.

To retrieve only the query string, ignoring the body, use `query`:

```rust
let page = request.query("page");          // Option<String>
```

<a name="typed-input-values"></a>
### Typed Input Values

Input values are JSON, so helpers retrieve them as the type you want:

```rust
let name = request.string("name");         // Option<&str>
let age = request.integer("age");          // Option<i64>, parsing strings from forms
let subscribe = request.boolean("subscribe");
```

`boolean` returns `true` for `true`, `1`, `"1"`, `"true"`, `"on"` and `"yes"`, which makes it perfect for checkboxes, and `false` for everything else, including missing input.

To retrieve a subset of the input, use `only` or `except`:

```rust
let credentials = request.only(&["email", "password"]);
let everything_else = request.except(&["password"]);
```

<a name="determining-if-input-is-present"></a>
### Determining if Input Is Present

```rust
if request.has("name") {
    // The input has a value, even an empty one...
}

if request.filled("name") {
    // The input has a value that isn't empty...
}
```

<a name="deserializing-input"></a>
### Deserializing Input

The helpers above are convenient for a field or two. When a handler needs several, describe them with a type of your own, and deserialize the input into it:

```rust
#[derive(Deserialize)]
struct NewUser {
    name: String,
    email: String,
    #[serde(default)]
    subscribe: bool,
}

pub async fn store(request: Request) -> laravel::Result<Redirect> {
    let user: NewUser = request.parse()?;
    // ...
}
```

If the input doesn't match the type, `parse` fails with [`InvalidInput`](errors.md#invalid-input), a `422 Unprocessable Content` that names the field: a missing `email` is "The email field is required."

<a name="body-size"></a>
### Body Size

Bodies up to 16 MB are read into memory, unless the route has a [`BodyLimit`](middleware.md#body-size) of its own. A larger body is rejected with a `413 Payload Too Large` response, and a body that isn't valid for its content type, such as malformed JSON, with a `400 Bad Request`.

<a name="input-in-middleware"></a>
## Input in Middleware

[Middleware](middleware.md) receive a `Request` too. There, the body isn't read until something needs it, so a middleware that never looks at input doesn't pay for reading it. To read body input in a middleware, load it first:

```rust
request.load_input().await?;

let name = request.string("name");
```

<a name="changing-input"></a>
### Changing Input

A middleware may change the input the rest of the application sees. Changing input may read the body, so these methods are `async`, and the `.await` shows you where that happens:

```rust
request.merge(json!({ "source": "import" })).await?;     // add input, replacing the same keys
request.replace(json!({ "only": "this" })).await?;       // replace all input

let input = request.input_mut().await?;                   // &mut Map<String, Value>
input.remove("internal");
```

<a name="transforming-input"></a>
### Transforming Input

Sometimes you want to change input *whenever* it's read, like PHP Laravel's `TransformsRequest` middleware, without reading the body just to do it. Use `transform_input`: the transform runs on the input read so far right away, and on the body when it's read. Transforms run in the order middleware added them:

```rust
impl Middleware for LowercaseEmails {
    async fn handle(&self, mut request: Request, next: Next) -> laravel::Result<Response> {
        request.transform_input(|input| {
            if let Some(Value::String(email)) = input.get_mut("email") {
                *email = email.to_lowercase();
            }
        });

        Ok(next.run(request).await)
    }
}
```

That's exactly how Laravel Omega's own `TrimStrings` and `ConvertEmptyStringsToNull` middleware work.

<a name="cookies"></a>
## Cookies

To read a cookie the browser sent, use `cookie`. With the `web` middleware group, its value is already decrypted:

```rust
let theme = request.cookie("theme");     // Option<String>
```

To also see cookies queued for the response, and to queue cookies of your own, use [`laravel::cookies()`](cookies.md).
