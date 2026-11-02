# Validation

- [Introduction](#introduction)
- [Typed input](#typed-input)
- [Validation responses](#validation-responses)
- [Authorization and rules from the request](#request-hooks)
    - [Authorizing the request](#authorizing-the-request)
    - [Adding rules from the request](#adding-rules-from-the-request)
    - [Reading the request with the input](#reading-the-request-with-the-input)
- [Validating in a handler](#validating-in-a-handler)
    - [Adding rules in the handler](#adding-rules-in-the-handler)
    - [Writing rules by hand](#writing-rules-by-hand)
- [Rules](#rules)
    - [Text and choices](#text-and-choices)
    - [Numeric bounds](#numeric-bounds)
    - [Decimal places and multiples](#decimal-places-and-multiples)
    - [Comparing numeric fields](#comparing-numeric-fields)
    - [Calendar dates](#calendar-dates)
    - [Date-times](#date-times)
    - [Date formats](#date-formats)
    - [Timezones](#timezones)
    - [Formats](#formats)
    - [Regular expressions](#regular-expressions)
    - [Presence and acceptance](#presence-and-acceptance)
    - [Database records](#database-records)
    - [Current password](#current-password)
    - [Files](#files)
- [Conditional rules](#conditional-rules)
- [Custom messages and labels](#custom-messages-and-labels)
    - [Type errors](#type-errors)
    - [Manual rules](#manual-rules)
- [Custom rules](#custom-rules)
- [Asynchronous checks](#async-rules)
- [Stopping on a field's first failure](#bail)
- [Nested objects](#nested-objects)
- [Validating lists](#validating-lists)
    - [Contains and distinct](#contains-and-distinct)
    - [Requiring a sequential list](#requiring-a-sequential-list)
- [Collection keys](#collection-keys)
- [Errors and old input](#errors-and-old-input)
    - [Pages with several forms](#pages-with-several-forms)
- [Testing](#testing)

<a name="introduction"></a>
## Introduction

Laravel Omega lets you describe a form's input as a plain Rust struct, annotate its fields with rules, and receive the validated struct in your handler. When validation fails, Laravel Omega sends the response that fits the request, so your handler only ever sees good data. API clients get a `422` JSON error, and browsers and Inertia get a redirect back to the form with errors and old input.

<a name="typed-input"></a>
## Typed input

Derive `Deserialize` and `Validate` on a struct, say who may submit it, and take `Valid<T>` as the handler's last argument:

```rust
use laravel::validation::{Valid, Validate};
use serde::Deserialize;

#[derive(Deserialize, Validate)]
#[validate(public)]
struct NewUser {
    #[validate(required, max_length = 100)]
    name: String,
    #[validate(max_length = 100)]
    nickname: Option<String>,
}

pub async fn store(Valid(user): Valid<NewUser>) -> Redirect {
    // Store the user...
    Redirect::route(users::index, ())
}
```

Your handler runs only once the request is [authorized](#authorizing-the-request) and the input fits both the type and its rules.

Every type you validate from a request implements `ValidatesRequest`, whose one required function is [`authorize`](#authorizing-the-request). `#[validate(public)]` implements it for a type that anyone may submit, such as `NewUser` above, and `#[validate(authorize(..))]` implements it with a [policy](#authorizing-with-a-policy). A handler that validates a type without any of them doesn't compile. The rule examples later on this page leave out `#[validate(public)]` and the `ValidatesRequest` impl.

A `String` field already requires string input, so you don't need to add `string`. An `Option<T>` field accepts missing or null input, which makes the field nullable. Adding `required` still rejects missing, null, and empty values.

`Valid<T>` reads input as follows:

- Input comes from the query string and request body, as with [`Request`](requests.md). Your input middleware runs first, so `TrimStrings` and `ConvertEmptyStringsToNull` change the input before validation.
- Rules inspect the submitted values, before serde defaults fill in missing fields.
- Laravel Omega reports decoding errors and rule errors together, so a bad type in one field doesn't hide a length error in another.
- The struct receives its declared fields, including fields without rules. Serde ignores other submitted keys unless you add `#[serde(deny_unknown_fields)]`. Map and `serde_json::Value` fields keep their contents.

The derive supports named structs and serde's `rename`, `rename_all`, `alias`, `default`, and `skip`. It recognizes `String`, `Option`, `Vec`, and [`Password`](hashing.md#password-length) by their written type, so type aliases, `flatten`, and `deserialize_with` need a [manual `Validate` implementation](#validating-in-a-handler). The derive doesn't support field names that contain literal dots, because dots in rule paths mean nesting.

<a name="validation-responses"></a>
## Validation responses

When validation fails, Laravel Omega responds based on the kind of request:

- JSON requests and routes in the `api` group receive a `422` with `message` and `errors`.
- Browser forms in the `web` group redirect back with errors and old input in the session. Laravel Omega never flashes password fields.
- Inertia forms get the same redirect, and the next page receives the `errors` prop. Redirects after `PUT`, `PATCH`, and `DELETE` become `303`s, and errors survive an asset-version reload.
- Browser requests to routes without a session can't carry errors through a redirect, so they receive the `422` error page instead.

A failed JSON request receives a response like this:

```json
{
    "message": "The name field is required. (and 1 more error)",
    "errors": {
        "name": ["The name field is required."],
        "items.0.name": ["The items.0.name field is required."]
    }
}
```

The top-level `message` shows the first error and a count of the rest.

<a name="request-hooks"></a>
## Authorization and rules from the request

Implement `ValidatesRequest` with `authorize` to decide who may submit a type and, optionally, `rules` to add rules that depend on the request. `Valid<T>`, `ValidRequest<T>`, `request.validate()`, and `request.validate_with()` all require the trait and run both functions:

```rust
use laravel::http::Request;
use laravel::validation::{Rule, Rules, Valid, Validate, ValidatesRequest};

#[derive(Deserialize, Validate)]
pub struct UpdateTeam {
    #[validate(required, max_length = 255)]
    name: String,
}

impl ValidatesRequest for UpdateTeam {
    async fn authorize(request: &Request) -> laravel::Result<bool> {
        let user: Option<User> = request.user().await?;

        Ok(user.is_some_and(|user| user.is_admin))
    }

    async fn rules(request: &Request, rules: Rules) -> laravel::Result<Rules> {
        let user: Option<User> = request.user().await?;
        let limit = if user.is_some_and(|user| user.is_premium) { 255 } else { 50 };

        Ok(rules.field("name", [Rule::max_length(limit)]))
    }
}

pub async fn update(Valid(team): Valid<UpdateTeam>) -> laravel::Result<Redirect> {
    // Only admins get here, with a name that fits their plan.
}
```

If you leave out `authorize`, the impl doesn't compile. If you leave out `rules`, validation uses the declared rules.

`authorize` and `rules` run only for the type that the handler validates. Nested and list types use their declared rules, so they don't need `ValidatesRequest`.

<a name="authorizing-the-request"></a>
### Authorizing the request

`authorize` runs before validation. If it returns `false`, the request fails with a `403` and the message "This action is unauthorized." Laravel Omega doesn't validate the input of a request that `authorize` rejects.

`authorize` can load the user, read the route, or resolve services. It returns `laravel::Result<bool>`, so `?` works inside it. An error from `authorize`, such as a database outage, stops the request as an operational error.

To tell the user why you rejected the request, abort with your own message instead of returning `false`:

```rust
async fn authorize(request: &Request) -> laravel::Result<bool> {
    let user: Option<User> = request.user().await?;
    if !user.is_some_and(|user| user.is_admin) {
        laravel::abort!(403, "Only team admins can rename a team.");
    }

    Ok(true)
}
```

The client receives a `403` with that message, as with any [HTTP error](errors.md#http-errors). Other statuses work too, such as a `404` that hides a record.

For a form that anyone may submit, such as a login or contact form, add `#[validate(public)]` instead of writing `authorize`, as `NewUser` does [above](#typed-input). A public type that also needs a [`rules` function](#adding-rules-from-the-request) implements `ValidatesRequest` itself, with an `authorize` that returns `Ok(true)`.

<a name="authorizing-with-a-policy"></a>
#### Authorizing with a policy

When a [policy](authorization.md) decides who may submit a form, name the policy method instead of writing `authorize`. Give each record that the method takes as `route("...")`, the route parameter that names it:

```rust
#[derive(Deserialize, Validate)]
#[validate(authorize(PostPolicy::update, route("post")))]
pub struct UpdatePost {
    #[validate(required, max_length = 255)]
    title: String,
}
```

The derived `authorize` finds the post with [`request.model("post")`](routing.md#records-in-route-parameters) and checks the method for the current user. A denial gets the policy's response, such as a `403` with its message. The handler can take `Bound<Post>` for the same post without another query. For a method without a record, leave out the arguments, as in `authorize(PostPolicy::create)`. [Authorizing a form](authorization.md#authorizing-a-form) has more.

A type with `#[validate(authorize(..))]` can't have a `rules` function, because the derive implements `ValidatesRequest`. When it needs one, implement the trait yourself and call `request.authorize(..)` in `authorize`.

<a name="adding-rules-from-the-request"></a>
### Adding rules from the request

`rules` receives the request and the type's declared rules, and returns `laravel::Result<Rules>` with the rules to validate with. An error stops validation as an operational error.

`field` appends to a field's declared rules, so in `UpdateTeam`, `required` and `max_length = 255` run before the plan's limit. Build on the `rules` argument rather than on `Rules::new()`, which would drop the declared rules.

To skip the record in the route for a [`unique`](#database-records) rule, the attribute's `ignore = route("team")` is shorter. When you need the ID in `rules`, read it as the key column's type with [`route_as`](requests.md#request-path-host-and-method). A parameter that doesn't parse, such as `/teams/omega`, returns a `404`:

```rust
let team: i64 = request.route_as("team")?;

Ok(rules.field("name", [Rule::unique::<String>("teams", "name").ignore(team)]))
```

<a name="reading-the-request-with-the-input"></a>
### Reading the request with the input

`Valid<T>` and `Request` both read the body, so a handler can't take both. When a handler needs the request too, take `ValidRequest<T>` as the last argument instead. It validates `T` the same way, derefs to `T`, and returns the request from `request()`:

```rust
use laravel::validation::ValidRequest;

pub async fn login(auth: Auth<User>, login: ValidRequest<Login>) -> laravel::Result<Redirect> {
    let key = login.throttle_key(login.request());

    // ...
}

impl Login {
    fn throttle_key(&self, request: &Request) -> String {
        let ip = request.ip().map(|ip| ip.to_string()).unwrap_or_default();

        format!("{}|{ip}", self.email.to_lowercase())
    }
}
```

[Rate limiting](rate-limiting.md#counting-only-some-attempts) completes this login with a limit on failed attempts.

Because `ValidRequest<Login>` only derefs to `Login`, you can read its fields but not move them out. To take ownership of the input, split it with `into_parts()`, which returns the input and the request by value:

```rust
pub async fn store(tickets: Inject<Tickets>, input: ValidRequest<StoreTicket>) -> laravel::Result<Redirect> {
    let (input, request) = input.into_parts();
    let ticket = tickets.open(input.subject, input.body, request.ip()).await?;

    Ok(Redirect::route(show, [("ticket", ticket.id)]))
}
```

<a name="validating-in-a-handler"></a>
## Validating in a handler

To handle failures yourself, call `request.validate::<T>().await` instead of using `Valid<T>`. With `?`, you get the same responses as `Valid<T>`:

```rust
let user: NewUser = request.validate().await?;
```

To render a custom form response, such as returning a form fragment with `422`, match on the error:

```rust
use laravel::validation::ValidationError;

let user = match request.validate::<NewUser>().await {
    Ok(user) => user,
    Err(ValidationError::Invalid(errors)) => {
        return Ok(view("users.create", data! { name => request.string("name") })
            .with_errors(errors)
            .fragment("form")
            .into_response()
            .with_status(StatusCode::UNPROCESSABLE_ENTITY));
    }
    Err(ValidationError::Failed(error)) => return Err(error),
};

// Store the user...
```

The template can then use the submitted `name` and `errors.name[0]`.

`ValidationError::Invalid` holds the field errors. `ValidationError::Failed` holds an operational error, such as a database outage inside an [async rule](#async-rules). Returned with `?`, field errors produce the normal JSON or redirect response, and operational errors reach the exception handler unchanged. To handle one particular operational failure, match `Failed(error)` with an `error.is::<YourError>()` guard.

<a name="adding-rules-in-the-handler"></a>
### Adding rules in the handler

When a rule needs a value that only the handler has, such as the ID of a record that the handler loaded, use `request.validate_with`. It runs the type's rules plus the rules you add. `Valid<T>` validates before the handler runs, so it can't use the handler's values. When the value comes from the request, such as a route parameter, a [`rules` function](#adding-rules-from-the-request) on the type is simpler.

```rust
use laravel::http::Request;
use laravel::routing::Params;
use laravel::validation::{Rule, Validate};

#[derive(Deserialize, Validate)]
struct RenameTeam {
    #[validate(required, max_length = 255)]
    name: String,
}

async fn rename(Params(team): Params<i64>, request: Request) -> laravel::Result<String> {
    let form: RenameTeam = request
        .validate_with(|rules| {
            rules.field("name", [Rule::unique::<String>("teams", "name").ignore(team)])
        })
        .await?;

    Ok(form.name)
}
```

The closure receives the type's rules, after its `rules` function if it has one, and returns them. `field` appends to the field's rules, so `required` and `max_length` run first. If `required` fails, the added rule doesn't run. `validate_with` runs `authorize` and responds to failures as `validate` does.

`Rule::unique` returns a `Unique` builder, so you can chain `ignore`. An array holds one type, so to list the builder with other rules, use a tuple instead:

```rust
rules.field("name", (Rule::max_length(100), Rule::unique::<String>("teams", "name").ignore(team)))
```

`field` takes an array, a `Vec`, an iterator, or a tuple of up to 12 rules.

<a name="writing-rules-by-hand"></a>
### Writing rules by hand

When rules need to be dynamic, or the derive can't handle your type, implement `Validate` yourself instead of deriving it:

```rust
use laravel::validation::{Rule, Rules, Validate};

impl Validate for NewUser {
    fn declared_rules() -> Rules {
        Rules::new()
            .field("name", [Rule::required(), Rule::string(), Rule::max_length(100)])
            .field("nickname", [Rule::string(), Rule::max_length(100)])
            .nullable("nickname")
    }
}
```

Field paths use dot notation, such as `address.city` and `items.0.name`. To validate a request with the type, implement `ValidatesRequest` too. To check a normalized JSON object directly, call `Rules::validate(input).await`. It returns the same `ValidationError` as `request.validate()`, but doesn't decode a type or capture input for a form redirect.

<a name="rules"></a>
## Rules

Every rule has a derive attribute and a `Rule` constructor for manual `Rules`. The constructor has the attribute's name. `Rule::url` and `Rule::uuid` always take their argument, so bare `url` is `Rule::url(["http", "https"])`, and bare `uuid` is `Rule::uuid(None)`. Unless a rule says otherwise, it's an ordinary rule. Ordinary rules skip missing fields and blank strings, and they skip null on nullable fields. Add `required` when an empty value should fail. All rules support labels, `each(...)`, `bail`, and custom messages, with the rule's name as the message key.

| Attribute | Builder rule | Behavior |
| --- | --- | --- |
| `bail` | `Rule::bail()` | Stop this field after its first rule failure. Other fields continue. |
| `required` | `Rule::required()` | Present and nonempty. Missing, null, blank strings, and empty collections fail, and `0` and `false` pass |
| `string` | `Rule::string()` | A string, without converting numbers or booleans to text |
| `max_length = 100` | `Rule::max_length(100)` | A string of at most 100 Unicode scalar values |
| `min_items = 1` | `Rule::min_items(1)` | At least this many array or object entries |
| `max_items = 10` | `Rule::max_items(10)` | At most this many array or object entries |
| `list` | `Rule::list()` | Consecutive keys starting at zero, in submitted order |
| `allowed_keys("theme", "locale")` | `Rule::allowed_keys(["theme", "locale"])` | Only the configured literal keys may appear |
| `required_keys("theme")` | `Rule::required_keys(["theme"])` | Every configured literal key exists, regardless of its value |
| `contains("editor", "reviewer")` | `Rule::contains(["editor", "reviewer"])` | Every configured value appears in the collection |
| `doesnt_contain("admin", "root")` | `Rule::doesnt_contain(["admin", "root"])` | None of the configured values appear in the collection |
| `distinct` | `Rule::distinct()` | Strictly distinct submitted values throughout a collection |
| `required_if("delivery", "ship")` | `Rule::required_if("delivery", "ship")` | A nonempty value when another field matches |
| `required_with("phone", "contact_name")` | `Rule::required_with(["phone", "contact_name"])` | A nonempty value when any named field is nonempty |
| `prohibited_if("delivery", "pickup")` | `Rule::prohibited_if("delivery", "pickup")` | An empty or absent value when another field matches |
| `confirmed` | `Rule::confirmed()` | The same submitted value in `<name>_confirmation` |

String lengths count Unicode scalar values (`chars().count()`), not bytes, so combining characters and multi-code-point emoji may count as several. Limits are inclusive. `min_length` and `max_length` measure only strings. They report a string error for other types instead of measuring numbers, collections, or files.

<a name="text-and-choices"></a>
### Text and choices

| Attribute | Builder rule | Behavior |
| --- | --- | --- |
| `min_length = 3` | `Rule::min_length(3)` | A string of at least 3 Unicode scalar values |
| `ascii` | `Rule::ascii()` | ASCII characters, including control characters |
| `alpha` | `Rule::alpha()` | Unicode letters and combining marks |
| `alpha_num` | `Rule::alpha_num()` | Unicode letters, marks, and numbers |
| `alpha_dash` | `Rule::alpha_dash()` | Letters, marks, numbers, dashes, and underscores |
| `lowercase` | `Rule::lowercase()` | Unchanged by Unicode lowercasing |
| `uppercase` | `Rule::uppercase()` | Unchanged by Unicode uppercasing |
| `starts_with("pre", "alt")` | `Rule::starts_with(["pre", "alt"])` | At least one configured prefix |
| `ends_with(".jpg", ".png")` | `Rule::ends_with([".jpg", ".png"])` | At least one configured suffix |
| `doesnt_start_with("_")` | `Rule::doesnt_start_with(["_"])` | None of the configured prefixes |
| `doesnt_end_with(".exe")` | `Rule::doesnt_end_with([".exe"])` | None of the configured suffixes |
| `one_of("draft", "published")` | `Rule::one_of(["draft", "published"])` | One of the configured choices |
| `not_one_of("admin", "root")` | `Rule::not_one_of(["admin", "root"])` | None of the configured choices |
| `same("password")` | `Rule::same("password")` | Strictly equal to the referenced submitted value |
| `different("username")` | `Rule::different("username")` | Different from the referenced submitted value. A missing reference passes |
| `digits = 3` | `Rule::digits(3)` | Exactly 3 ASCII digits |
| `digits_between(2, 4)` | `Rule::digits_between(2, 4)` | Between 2 and 4 ASCII digits, inclusively |
| `min_digits = 3` | `Rule::min_digits(3)` | At least 3 ASCII digits |
| `max_digits = 6` | `Rule::max_digits(6)` | At most 6 ASCII digits |

Keep these details in mind:

- `alpha`, `alpha_num`, and `alpha_dash` accept Unicode. Add `ascii` when an identifier should be ASCII only.
- `lowercase` and `uppercase` check casing, not letters, so punctuation and digits alone pass both.
- `one_of` and `not_one_of` compare their choices as strings against a scalar's text, so `one_of("1")` accepts `"1"` and `1`. A `String` field still rejects numbers, though. Use `each(one_of(...))` for a list.
- Empty prefix and suffix parameters never match.
- Digit rules count ASCII digits and reject signs, decimal points, and whitespace. `String` fields keep leading zeroes.
- `same` and `different` never coerce values, so strings differ from numbers, and integers differ from floats. Object comparisons include key order.

<a name="numeric-bounds"></a>
### Numeric bounds

| Attribute | Builder rule | Behavior |
| --- | --- | --- |
| `min_value = 1` | `Rule::min_value(1)` | Numeric value greater than or equal to the bound |
| `max_value = 100` | `Rule::max_value(100)` | Numeric value less than or equal to the bound |
| `between(-0.5, 5.0)` | `Rule::between(-0.5, 5.0)` | Numeric value within the inclusive interval |

```rust
use laravel::validation::Validate;
use serde::Deserialize;

#[derive(Deserialize, Validate)]
struct Order {
    #[validate(required, min_value = 1, max_value = 100)]
    quantity: u32,
    #[validate(between(0.0, 5.0))]
    rating: Option<f64>,
    #[validate(max_value = 18446744073709551615)]
    serial: u64,
}
```

These rules measure numbers, not string length or collection size, so you don't need a separate `numeric` rule with them. They accept JSON numbers and finite numeric strings, including signs, fractions, and scientific notation. Booleans, collections, and other non-numeric values fail with the `numeric` message. Comparisons use exact decimal arithmetic, without floating-point rounding.

The Rust type still controls decoding, so a `u32` quantity rejects negative or fractional input even inside the bounds. Use a `String` field when you need to keep decimal text exactly.

Attributes accept integer and finite float literals, including negatives and explicit suffixes. Unsuffixed integers keep full `i128` and `u128` precision. Builders accept any Rust numeric primitive through `validation::Number`, such as `Rule::min_value(1_u8)`. Reversed intervals and nonfinite builder bounds fail validation instead of panicking.

<a name="decimal-places-and-multiples"></a>
### Decimal places and multiples

| Attribute | Builder rule | Behavior |
| --- | --- | --- |
| `decimal(2)` | `Rule::decimal(2)` | A numeric value with exactly two written decimal places |
| `decimal(2, 4)` | `Rule::decimal_between(2, 4)` | A numeric value with between two and four written decimal places, inclusively |
| `multiple_of = 0.01` | `Rule::multiple_of(0.01)` | An exact numeric multiple of the configured divisor |

```rust
use laravel::validation::Validate;
use serde::Deserialize;

#[derive(Deserialize, Validate)]
struct NewProduct {
    #[validate(required, decimal(2))]
    price: String,
    #[validate(required, multiple_of = 12)]
    quantity: u32,
    #[validate(decimal(2, 4))]
    measurement: Option<String>,
}
```

`decimal` counts the written digits after the decimal point. With `decimal(2)`, `"12.00"` and `"12.50"` pass, while `"12"`, `"12.5"`, and `"12.500"` fail. Signs, leading zeroes, and an omitted integer part (`"-.50"`) pass, but scientific notation fails. `decimal(0)` allows integers and a trailing point such as `"12."`. Add `min_value = 0` if negatives should fail too.

JSON numbers keep their written digits, so both `{"price": "12.00"}` and `{"price": 12.00}` pass `decimal(2)`. A number serialized from a float has only the digits its serializer writes, so prefer decimal strings when the scale matters. Keep the field a `String` if the handler needs the submitted spelling. An `f64` field receives an approximate value.

For exact amounts, use `laravel::numeric::Decimal` (a `BigDecimal`) directly in the validated struct. The request decoder preserves form strings and quoted or numeric JSON decimals, including in `Option<Decimal>`, collections, and nested structs. A `Decimal` serializes to a JSON string. See [database decimal storage](database.md#dates-timestamps-and-decimals) for precision limits and why SQLite needs a TEXT column.

> [!WARNING]
> Serde's `untagged` and `flatten` buffering, and direct `serde_json` deserialization, may convert numeric input through floating point before `Decimal` sees it. Send quoted decimal strings on those paths.

`multiple_of` uses exact decimal arithmetic, so `0.9` is a multiple of `0.3`. With `multiple_of = 0.01`, `"12"`, `"12.5"`, and `"12.500"` pass while `"12.345"` fails. It accepts the same numeric input as the bounds rules. Negative divisors are allowed, and zero input passes for any valid divisor. Zero or nonfinite divisors fail validation without panicking.

Default messages read like "The price field must have 2 decimal places." and "The quantity field must be a multiple of 12." In custom messages, `:decimal` is the count or range (`2-4`) and `:value` is the divisor. Nonnumeric input keeps the `decimal` and `multiple_of` message keys.

<a name="comparing-numeric-fields"></a>
### Comparing numeric fields

| Attribute | Builder rule | Behavior |
| --- | --- | --- |
| `gt("minimum")` | `Rule::gt("minimum")` | Greater than the referenced number |
| `gte("minimum")` | `Rule::gte("minimum")` | Greater than or equal to the referenced number |
| `lt("price")` | `Rule::lt("price")` | Less than the referenced number |
| `lte("price")` | `Rule::lte("price")` | Less than or equal to the referenced number |

```rust
use laravel::validation::Validate;
use serde::Deserialize;

#[derive(Deserialize, Validate)]
struct PriceRange {
    #[validate(required, min_value = 0, label = "minimum price")]
    minimum: u64,
    #[validate(required, gte("minimum"), label = "maximum price")]
    maximum: u64,
    #[validate(lte("maximum"))]
    discount: Option<f64>,
}
```

Both values must be numbers or numeric strings, and the rules compare them with the same exact arithmetic as the bounds rules. A nonnumeric value on the field fails with `numeric`. A missing, null, blank, or nonnumeric reference fails the comparison, even when the referenced field is nullable, so add `required` to the reference if clients must send it.

The parameter always names a field, using the [same relative paths as conditional rules](#conditional-rules). Even `"10"` is a field name. Use `min_value`, `max_value`, or `between` for literal limits. In scalar `each(...)` rules, references resolve from the list's enclosing object.

Messages read like "The maximum price field must be greater than or equal to 10." `:value` holds the referenced number, or its label when the reference is invalid, and `:other` holds its label.

<a name="calendar-dates"></a>
### Calendar dates

| Attribute | Builder rule | Behavior |
| --- | --- | --- |
| `date` | `Rule::date()` | A real calendar date in `YYYY-MM-DD`, with a year from `0001` through `9999` |
| `date_equals("starts_on")` | `Rule::date_equals("starts_on")` | A calendar date equal to the referenced date, or a timestamp representing the same instant |
| `after("starts_on")` | `Rule::after("starts_on")` | A calendar date strictly after the referenced date |
| `after_or_equal("starts_on")` | `Rule::after_or_equal("starts_on")` | A calendar date on or after the referenced date |
| `before("ends_on")` | `Rule::before("ends_on")` | A calendar date strictly before the referenced date |
| `before_or_equal("ends_on")` | `Rule::before_or_equal("ends_on")` | A calendar date on or before the referenced date |

```rust
use laravel::time::civil::Date;
use laravel::validation::{Valid, Validate};
use serde::Deserialize;

#[derive(Deserialize, Validate)]
struct Booking {
    #[validate(required, date, label = "arrival date")]
    starts_on: Date,
    #[validate(required, date, after_or_equal("starts_on"), label = "departure date")]
    ends_on: Date,
}

async fn store(Valid(booking): Valid<Booking>) -> String {
    format!("Booking starts in {}", booking.starts_on.year())
}
```

An HTML `<input type="date">` submits text like `2024-02-29`. The rules check that text, then Serde builds a Jiff `Date`. Laravel Omega re-exports Jiff as `laravel::time`. Use `String` if the handler wants the submitted text, or `Option<Date>` for nullable dates.

`date` requires a real Gregorian date with ASCII digits and a four-digit year, so `2023-02-29` and `2024-04-31` fail. Relative dates, other formats, timestamps, and time zones fail too. Use [`datetime`](#date-times) for timestamps or [`date_format`](#date-formats) for other formats.

The comparison rules compare two calendar dates or two [timestamps](#date-times). Comparing a date with a timestamp fails. The parameter always names a field, never a literal date or an expression like `"tomorrow"`. References resolve [like other field comparisons](#conditional-rules), and a missing, null, or malformed reference fails.

Messages read like "The departure date field must be a date after or equal to arrival date." `:date` and `:other` hold the referenced field's label, or its path in words, so `arrival_date` and `arrivalDate` both read "arrival date". An invalid date uses the `date` message key, even on comparison rules. When several rules on one field produce the same date error, Laravel Omega reports it once.

<a name="date-times"></a>
### Date-times

`datetime`, or `Rule::datetime()`, requires an RFC 3339 timestamp with seconds and an explicit UTC offset. Pair it with [`laravel::time::Timestamp`](time.md) to receive a typed instant:

```rust
use laravel::time::Timestamp;
use laravel::validation::{Valid, Validate};
use serde::Deserialize;

#[derive(Deserialize, Validate)]
struct Appointment {
    #[validate(required, datetime, label = "start time")]
    starts_at: Timestamp,
    #[validate(bail, required, datetime, after_or_equal("starts_at"), label = "end time")]
    ends_at: Timestamp,
}

async fn store(Valid(appointment): Valid<Appointment>) -> String {
    format!("Appointment starts at {}", appointment.starts_at)
}
```

Valid input looks like `2024-02-29T09:30:00Z` or `2024-02-29T09:30:00.123456789-05:00`, with up to nine fractional digits. Offsets are `Z` or `±HH:MM`. Lowercase `t` and `z` pass, and so does `-00:00`. Local times without an offset, a space instead of `T`, named zones, Unix numbers, leap seconds, and other formats fail.

> [!NOTE]
> An HTML `<input type="datetime-local">` submits no offset, so it can't satisfy `datetime` on its own. Validation never picks a time zone for you.

A `Timestamp` field serializes in UTC with `Z`, and a `String` field keeps the submitted text. Comparison rules compare timestamps as instants, so `2024-02-29T09:30:00-05:00` equals `2024-02-29T14:30:00Z`.

The default message is "The start time field must be a valid date." under the `datetime` key. Malformed values on a comparison rule use `date`. Add `bail`, as above, to show only the first failure.

<a name="date-formats"></a>
### Date formats

`date_format(...)` checks text against one or more Jiff strftime formats, such as `%Y` for the year, `%m` for the month, and `%d` for the day:

```rust
use laravel::time::civil::Date;
use laravel::validation::Validate;
use serde::Deserialize;

#[derive(Deserialize, Validate)]
struct Profile {
    #[validate(required, date_format("%d/%m/%Y", "%Y-%m-%d"))]
    birthday: String,
    #[validate(date_format("%H:%M"))]
    reminder: Option<String>,
    #[validate(date_format("%Y-%m-%dT%H:%M"))]
    local_meeting: Option<String>,
}

// After validation, parse an alternate format explicitly:
let birthday = Date::strptime("%d/%m/%Y", "29/02/2024")?;
```

Input must be a real date or time and must format back to exactly the same text, so `%d/%m/%Y` rejects both `29/02/2023` and `1/02/2024`. See [Jiff's strftime reference](https://docs.rs/jiff/latest/jiff/fmt/strtime/index.html) for directives.

The derive checks formats at compile time. Builders use the fallible `Rule::date_format(["%d/%m/%Y", "%Y-%m-%d"])?`. Both reject incomplete dates like `%Y-%m`, literal-only formats, and directives like `%Z`. Use numeric offsets in formatted timestamps and the `timezone` rule for named zones.

This rule validates text only and doesn't change how Serde decodes the field. Keep these fields as `String` and parse them afterward, as shown above. Date comparison rules still expect canonical dates or RFC 3339 timestamps, so use `date_format` instead of `date` or `datetime`, not alongside them.

The default message is "The birthday field must match the format %d/%m/%Y, %Y-%m-%d.", with `:format` listing every accepted format.

<a name="timezones"></a>
### Timezones

`timezone`, or `Rule::timezone()`, requires a name from the IANA timezone database, such as `America/Chicago`, `Europe/Paris`, or `UTC`. The rule accepts aliases like `US/Central` and names in any letter case, but rejects numeric offsets and POSIX expressions. The rule doesn't rewrite the submitted name.

```rust
#[derive(serde::Deserialize, laravel::validation::Validate)]
struct Preferences {
    #[validate(required, timezone)]
    timezone: String,
}
```

Pass the name to `laravel::time::tz::TimeZone::get(&preferences.timezone)` when you need the time zone itself.

<a name="formats"></a>
### Formats

| Attribute | Builder rule | Behavior |
| --- | --- | --- |
| `email` | `Rule::email()` | A single email address, including international local parts and domains |
| `url` | `Rule::url(["http", "https"])` | An absolute HTTP or HTTPS URL with an explicit scheme and host |
| `url("https")` | `Rule::url(["https"])` | An absolute URL using one of the configured schemes, with a host |
| `hex_color` | `Rule::hex_color()` | A `#` followed by 3, 4, 6, or 8 hexadecimal digits |
| `ip` | `Rule::ip()` | An IPv4 or IPv6 address |
| `ipv4` | `Rule::ipv4()` | An IPv4 address |
| `ipv6` | `Rule::ipv6()` | An IPv6 address |
| `mac_address` | `Rule::mac_address()` | Six hexadecimal pairs separated by colons or hyphens, or three dotted groups |
| `json` | `Rule::json()` | Valid JSON text, including scalar JSON such as `null` or `12` |
| `uuid` | `Rule::uuid(None)` | A canonical hexadecimal UUID. Nil and max UUIDs also pass |
| `uuid = 7` | `Rule::uuid(7)` | A canonical UUID of the specified version, from 1 through 8. Version 0 requires the nil UUID |
| `ulid` | `Rule::ulid()` | A canonical ULID, case-insensitively |
| `base64` | `Rule::base64()` | Canonical padded Base64, without whitespace or URL-safe substitutions |

Format rules check the submitted text and never rewrite it. `json` validates a string's contents but leaves it a string.

You may decode identifiers and addresses into typed fields after validation. IP fields can use `std::net::IpAddr`, `Ipv4Addr`, or `Ipv6Addr`. For UUIDs and ULIDs, add `uuid = { version = "1", features = ["serde"] }` or `ulid = { version = "1", features = ["serde"] }` to your dependencies:

```rust
use laravel::validation::Validate;
use serde::Deserialize;

#[derive(Deserialize, Validate)]
struct CreateEndpoint {
    #[validate(required, uuid = 7)]
    account_id: uuid::Uuid,
    #[validate(required, ulid)]
    request_id: ulid::Ulid,
    #[validate(required, ip)]
    address: std::net::IpAddr,
    #[validate(ipv4)]
    fallback: Option<std::net::Ipv4Addr>,
}
```

UUIDs must use the 36-character hyphenated form, without braces or a `urn:` prefix. Bare `uuid` doesn't check the version. `uuid = 1` through `uuid = 8` also require the RFC variant, and `uuid = 0` accepts only the nil UUID. Every form uses the `uuid` message key. Parsed UUIDs serialize in lowercase and ULIDs in uppercase, so use `String` if you need the submitted spelling.

`email` checks mailbox syntax and validates the domain through IDNA. Plus addressing, quoted local parts, Unicode, and single-label domains like `localhost` pass. Display names (`Taylor <taylor@example.com>`), comments, IP domain literals, trailing domain dots, and control characters fail. The local part may be up to 64 bytes and the whole address up to 254.

`url` allows HTTP and HTTPS by default, and `url("https", "wss")` replaces them with your own case-insensitive list. URLs need `scheme://` and a host, so relative paths and `mailto:` fail. Ports, localhost, IP hosts, credentials, international domains, and `%20` pass. The rule rejects whitespace, backslashes, bad percent escapes, and the wrong number of slashes instead of repairing them.

Neither rule performs DNS, mailbox, or HTTP checks. Use an [async custom rule](#async-rules) for those.

```rust
use laravel::validation::Validate;
use serde::Deserialize;

#[derive(Deserialize, Validate)]
struct Contact {
    #[validate(required, email)]
    email: String,
    #[validate(url)]
    website: Option<String>,
    #[validate(url("https"), messages(url = "Please enter an HTTPS callback URL."))]
    callback: String,
}
```

<a name="regular-expressions"></a>
### Regular expressions

| Attribute | Builder rule | Behavior |
| --- | --- | --- |
| `regex = r"\A[A-Z]+\z"` | `Rule::regex(r"\A[A-Z]+\z")?` | Submitted string or numeric text matches the pattern |
| `not_regex = r"(?i)admin|root"` | `Rule::not_regex(r"(?i)admin|root")?` | Submitted string or numeric text does not match the pattern |

The builders return an error for a pattern that doesn't compile. `declared_rules` can't return an error, so use `Rule::regex(r"\A[A-Z]+\z").expect("a valid pattern")` there, and a test that validates the type catches a broken pattern.

```rust
use laravel::validation::Validate;
use serde::Deserialize;

#[derive(Deserialize, Validate)]
struct Product {
    #[validate(required, regex = r"\A[A-Z]{3}-[0-9]{4}\z")]
    code: String,
    #[validate(not_regex = r"(?i)admin|root")]
    username: Option<String>,
    #[validate(each(required, regex = r"\A\p{L}+\z", messages(regex = "Tag :position needs letters.")))]
    tags: Vec<String>,
}
```

Patterns use [Rust regex syntax](https://docs.rs/regex/latest/regex/#syntax) without `/.../` delimiters. They match anywhere in the text, so anchor with `\A` and `\z` to match the whole value. Inline flags like `(?i)` and Unicode classes work, but look-around and backreferences don't. Rust's `$` doesn't allow a trailing newline outside multiline mode. Booleans and collections fail both rules.

The derive compiles patterns at build time. Builders return `Result<Rule, regex::Error>`, so a bad pattern is a configuration error, not a validation failure. For a pattern you compiled yourself, such as with `RegexBuilder`, `Rule::from(pattern)` builds a `regex` rule. `laravel::validation::regex` re-exports the [regex](https://docs.rs/regex) crate. Import `Regex` from there so its types match the framework's version.

<a name="presence-and-acceptance"></a>
### Presence and acceptance

| Attribute | Builder rule | Behavior |
| --- | --- | --- |
| `filled` | `Rule::filled()` | Nonempty if submitted. Absence passes |
| `present` | `Rule::present()` | Submitted, even if null or empty |
| `missing` | `Rule::missing()` | Absent. Even a submitted null fails |
| `prohibited` | `Rule::prohibited()` | Absent or empty |
| `accepted` | `Rule::accepted()` | `"yes"`, `"on"`, `"1"`, `1`, `true`, or `"true"` |
| `declined` | `Rule::declined()` | `"no"`, `"off"`, `"0"`, `0`, `false`, or `"false"` |
| `accepted_if("delivery", "ship")` | `Rule::accepted_if("delivery", "ship")` | Accepted when the reference matches |
| `declined_if("delivery", "ship")` | `Rule::declined_if("delivery", "ship")` | Declined when the reference matches |
| `required_unless("delivery", "pickup")` | `Rule::required_unless("delivery", "pickup")` | Nonempty unless the reference matches |
| `required_with_all("phone", "email")` | `Rule::required_with_all(["phone", "email"])` | Nonempty when all references are nonempty |
| `required_without("phone", "email")` | `Rule::required_without(["phone", "email"])` | Nonempty when any reference is empty or absent |
| `required_without_all("phone", "email")` | `Rule::required_without_all(["phone", "email"])` | Nonempty when all references are empty or absent |
| `required_if_accepted("terms")` | `Rule::required_if_accepted("terms")` | Nonempty when the reference is accepted |
| `required_if_declined("terms")` | `Rule::required_if_declined("terms")` | Nonempty when the reference is declined |
| `present_if("delivery", "ship")` | `Rule::present_if("delivery", "ship")` | Submitted when the reference matches |
| `present_unless("delivery", "pickup")` | `Rule::present_unless("delivery", "pickup")` | Submitted unless the reference matches |
| `present_with("phone", "email")` | `Rule::present_with(["phone", "email"])` | Submitted when any reference is submitted |
| `present_with_all("phone", "email")` | `Rule::present_with_all(["phone", "email"])` | Submitted when all references are submitted |
| `missing_if("delivery", "pickup")` | `Rule::missing_if("delivery", "pickup")` | Absent when the reference matches |
| `missing_unless("delivery", "ship")` | `Rule::missing_unless("delivery", "ship")` | Absent unless the reference matches |
| `missing_with("phone", "email")` | `Rule::missing_with(["phone", "email"])` | Absent when any reference is submitted |
| `missing_with_all("phone", "email")` | `Rule::missing_with_all(["phone", "email"])` | Absent when all references are submitted |
| `prohibited_unless("delivery", "ship")` | `Rule::prohibited_unless("delivery", "ship")` | Empty unless the reference matches |
| `prohibited_if_accepted("terms")` | `Rule::prohibited_if_accepted("terms")` | Empty when the reference is accepted |
| `prohibited_if_declined("terms")` | `Rule::prohibited_if_declined("terms")` | Empty when the reference is declined |
| `prohibits("phone", "email")` | `Rule::prohibits(["phone", "email"])` | References must be empty when this field is nonempty |

Presence rules look at the submitted input, before serde defaults. A submitted null counts as present, though `required` and `filled` reject it. Use `Option<T>` when `present` should accept null. The `present_with` and `missing_with` rules ask whether references exist at all, while the `required_with` family asks whether they're nonempty. `prohibited` permits empty values, but `missing` requires complete absence.

Unlike ordinary rules, presence and acceptance rules run on missing and null values. Checkboxes can use a `bool` field. JSON `true` or form `"on"` satisfies `accepted`, and `false` or `"off"` satisfies `declined`.

A browser doesn't submit an unchecked checkbox at all, so give a checkbox's `bool` field `#[serde(default)]`. Without it, an unchecked box fails with "The remember field is required.":

```rust
#[derive(Deserialize, Validate)]
struct Login {
    #[validate(required, email)]
    email: String,
    #[validate(required)]
    password: Password,
    #[serde(default)]
    remember: bool,
}
```

Rules still see the submitted input, so `accepted` on a defaulted field fails when the box is unchecked.

Rules run in their declared order. When a built-in presence or acceptance rule (`required*`, `present*`, `missing*`, `filled`, `accepted*`, or `declined*`) fails, Laravel Omega skips the rest of that field's rules and its children. It still checks other fields.

<a name="database-records"></a>
### Database records

`unique` checks that no row of a table already has the submitted value, and `exists` checks that one does:

```rust
use laravel::validation::Validate;
use serde::Deserialize;

#[derive(Deserialize, Validate)]
struct NewPost {
    #[validate(required, max_length = 255, unique("posts"))]
    slug: String,
    #[validate(required, exists("categories", "id"))]
    category_id: i64,
    #[validate(each(exists("tags", "id")))]
    tag_ids: Vec<i64>,
}
```

The first argument names the table, and the second names the column. Without a column, the rule uses the field's Rust name, so `slug` above checks the `posts.slug` column. A serde rename changes only the input name, so a `camelCase` API's `emailAddress` field still checks the `email_address` column. You can qualify a name with a schema, as in `"app.posts"`. The derive checks the names at compile time.

Each rule checks one value. For a list, such as `tag_ids` above, check each item with `each(exists(..))`. The derive rejects `exists` or `unique` directly on a `Vec` field.

`each(exists(..))` and `each(unique(..))` run one query per item, so limit the list with `max_items`, and add `bail` so that a list over the limit stops before its items are looked up:

```rust
#[validate(bail, max_items = 100, each(exists("tags", "id")))]
tag_ids: Vec<i64>,
```

| Attribute | Builder rule | Behavior |
| --- | --- | --- |
| `unique("users", "email")` | `Rule::unique::<String>("users", "email")` | No row has the value in the column |
| `unique("users", ignore = user)` | `Rule::unique::<String>(..).ignore_user()` | No row except the logged-in user's has the value |
| `unique("users", ignore = route("user"))` | `Rule::unique::<String>(..).ignore_route("user")` | No row except the one that the route parameter names has the value |
| `unique("users", ignore = user("uuid"))` | `Rule::unique::<String>(..).ignore_user().ignore_column("uuid")` | The rule finds the skipped row by the `uuid` column instead of `id` |
| No attribute | `Rule::unique::<String>(..).ignore(team.id)` | No row except the one with this ID has the value. Add the rule in a [`rules` function](#adding-rules-from-the-request) or with [`validate_with`](#adding-rules-in-the-handler) |
| `exists("categories", "id")` | `Rule::exists::<i64>("categories", "id")` | A row has the value in the column |
| `exists("categories", "id", filter = col("active"))` | `Rule::exists::<i64>(..).filter(col("active"))` | A row that meets the [condition](#filtering-rows) has the value. `unique` also takes `filter` |

The rules query the default [database connection](database.md). They bind the submitted value as the field's Rust type, so a form's `category_id=3` binds as the integer `3` for an `i64` field. A `String` field binds text. Types such as `uuid::Uuid` and `db::Enum` enums bind as they do in [queries](database.md#driver-neutral-connections).

If the value doesn't decode as the field's type, such as `"two"` for an `i64` field, the rule skips the query. The field then reports only its type error, such as "The category id field must be an integer." Builders name the type, as in `Rule::exists::<i64>`. A value that the database can't store matches no row, so `exists` fails and `unique` passes without a query. Examples are a `u64` above `i64::MAX` on PostgreSQL or SQLite, and text with a NUL character on PostgreSQL.

The comparison follows the column's collation. A MySQL column with a case-insensitive collation matches `Taylor@example.com` to `taylor@example.com`, while PostgreSQL compares text exactly.

<a name="ignoring-a-row"></a>
#### Ignoring a row

When users update their profile, their own email address doesn't count as taken. `ignore = user` skips the row whose `id` column holds the logged-in user's ID:

```rust
#[derive(Deserialize, Validate)]
struct UpdateProfile {
    #[validate(required, email, unique("users", ignore = user))]
    email: String,
}
```

For a guest, the rule skips no row. The rule reads the user from the session, so on a route with neither a session nor a request guard, such as one in the `api` group, it fails with a `500` that names the fix.

On a page that edits another record, such as `/users/{user}`, `ignore = route("user")` skips the row whose `id` holds the route parameter. Both forms read the ID from the request, never from the submitted input, so a client can't choose the skipped row. They compare the ID with the column as text, so integer, UUID, and text keys all work.

To find the skipped row by another column, pass the column's name. `ignore = user("uuid")` compares the user's ID with the `uuid` column. `ignore = route("team", "slug")` compares the route parameter with the `slug` column:

```rust
#[derive(Deserialize, Validate)]
struct UpdateTeam {
    // PUT /teams/{team}, where {team} is the team's slug.
    #[validate(required, unique("teams", "name", ignore = route("team", "slug")))]
    name: String,
}
```

If the ID comes from somewhere else, build the rule with `Rule::unique(..).ignore(id)`. Add it in the type's [`rules` function](#adding-rules-from-the-request), or with [`validate_with`](#adding-rules-in-the-handler) for a record that the handler loaded. `ignore` binds the ID as its own Rust type. A null ID, such as `None::<i64>`, skips no row.

<a name="filtering-rows"></a>
#### Filtering rows

`filter` limits a `unique` or `exists` rule to the rows that meet a [query builder condition](queries.md#conditions). This `exists` rule accepts only categories that aren't archived:

```rust
use laravel::db::col;

#[derive(Deserialize, Validate)]
struct NewPost {
    #[validate(required, exists("categories", "id", filter = col("archived_at").is_null()))]
    category_id: i64,
}
```

The rule's query requires both the value and the condition, as in `where "id" = $1 and "archived_at" is null`. To combine conditions, use `&`, `|`, and `!`, as in `filter = col("active") & !col("banned")`.

If a condition needs a value from the request, such as another field or the logged-in user, add the rule in the type's [`rules` function](#adding-rules-from-the-request). Here, an invitation's email must be unique within the submitted team, not across all teams:

```rust
use laravel::db::col;

impl ValidatesRequest for Invitation {
    async fn authorize(request: &Request) -> laravel::Result<bool> {
        let user: Option<User> = request.user().await?;

        Ok(user.is_some())
    }

    async fn rules(request: &Request, rules: Rules) -> laravel::Result<Rules> {
        let team_id = request.integer("team_id");

        Ok(rules.field("email", [Rule::unique::<String>("members", "email").filter(col("team_id").eq(team_id))]))
    }
}
```

`rules` runs before validation, so `team_id` is unchecked input. If `team_id` isn't an integer, `request.integer` returns `None`, and `col("team_id").eq(None)` matches the rows that have no team. Give `team_id` its own rules, such as `required` and `exists("teams", "id")`, so that the request fails on that field.

Each `filter` call adds a condition that must also hold. A `None` condition adds nothing. A `unique` rule applies both `filter` and `ignore`, so `ignore = user` still skips the user's own row.

The default messages are "The email has already been taken." for `unique` and "The selected category id is invalid." for `exists`. If the database returns an error, validation stops with a server error that points at the rule's attribute or `Rule::unique` call, as in other [asynchronous rules](#async-rules). The rules need a database driver feature, such as `database-postgres`.

`ignore = user` and `ignore = route(..)` read the request. Validate them with `Valid<T>`, `request.validate()`, or `request.validate_with()`. With `Rules::validate`, they fail with a server error.

<a name="current-password"></a>
### Current password

`current_password` checks that the field matches the logged-in user's password. Use it on forms that change a user's password or email address:

```rust
use laravel::hash::Password;
use laravel::validation::Validate;
use serde::Deserialize;

#[derive(Deserialize, Validate)]
struct UpdatePassword {
    #[validate(required, current_password)]
    current_password: Password,
    #[validate(required, min_length = 8, confirmed)]
    password: Password,
}
```

The rule checks the user of the application's [session guard](authentication.md#registering-a-guard). That includes a user of the same type that a request guard or `acting_as` authenticated. The rule fails with "The password is incorrect." for a wrong password, a guest, and a user without a password. On a route with neither a session nor a request guard, such as one in the `api` group, the rule fails with a `500` that names the fix.

The rule reads the request, as `ignore = user` does. Validate it with `Valid<T>`, `request.validate()`, or `request.validate_with()`.

The derive counts the `current_password` rule as a use of the field, so Rust doesn't warn when your handler never reads it.

<a name="files"></a>
### Files

Declare an [uploaded file](requests.md#files) as an `UploadedFile` field, with the file's rules on it. The validated struct holds the file, so the handler can store it:

```rust
use laravel::http::{Redirect, UploadedFile};
use laravel::validation::{Valid, Validate};
use serde::Deserialize;

#[derive(Deserialize, Validate)]
struct UpdateProfile {
    #[validate(required, max_length = 255)]
    name: String,
    #[validate(required, image, max_kilobytes = 2048)]
    avatar: UploadedFile,
    #[validate(mimes("pdf"), max_kilobytes = 10240)]
    resume: Option<UploadedFile>,
}

pub async fn update(Valid(profile): Valid<UpdateProfile>) -> laravel::Result<Redirect> {
    let path = profile.avatar.store("avatars").disk("public").await?;
    // ...
}
```

An uploaded file counts as a value for `required` and the other presence rules, such as `required_without` and `prohibited`, so `required` fails when the file input is left empty. Use `Option<UploadedFile>` for an optional file. For a `multiple` input named `photos[]`, use `Vec<UploadedFile>`, and the file rules check every file in the list.

| Attribute | Builder rule | Behavior |
| --- | --- | --- |
| `file` | `Rule::file()` | An uploaded file |
| `image` | `Rule::image()` | A JPEG, PNG, GIF, BMP, or WebP image, judged by the file's contents. SVG fails, since it can carry scripts |
| `mimes("pdf", "zip")` | `Rule::mimes(["pdf", "zip"])` | A file whose contents are one of these formats, named by extension |
| `mime_types("video/*")` | `Rule::mime_types(["video/*"])` | A file whose contents are one of these MIME types. `type/*` accepts any subtype |
| `extensions("csv")` | `Rule::extensions(["csv"])` | A file whose name on the user's computer has one of these extensions, ignoring case |
| `min_kilobytes = 10` | `Rule::min_kilobytes(10)` | A file of at least 10 kilobytes, of 1,024 bytes each |
| `max_kilobytes = 2048` | `Rule::max_kilobytes(2048)` | A file of at most 2,048 kilobytes |

`image`, `mimes`, and `mime_types` read the file's bytes, not the name the user gave it, so a renamed text file fails `image`. Formats without a signature, such as plain text and CSV, have no detected type and fail them. Check those with `extensions`, which trusts the user's file name, and treat their contents as untrusted.

The [`LimitUploads`](middleware.md#body-size) middleware rejects an oversized form before validation reads it, so set it above your largest `max_kilobytes`.

File rules read the request. `Valid<T>`, `ValidRequest<T>`, `request.validate()`, and `request.validate_with()` decode `UploadedFile` fields. `Rules::validate` checks plain input, and a file rule there fails with a `500`.

<a name="conditional-rules"></a>
## Conditional rules

Conditional fields are usually `Option<T>`, so they can be absent when their condition doesn't apply:

```rust
use laravel::validation::Validate;
use serde::Deserialize;

#[derive(Deserialize, Validate)]
struct Shipment {
    delivery: String,
    #[validate(required_if("delivery", "ship"))]
    address: Option<Address>,
    #[validate(prohibited_if("delivery", "pickup"))]
    instructions: Option<String>,
}

#[derive(Deserialize, Validate)]
struct Address {
    #[validate(required)]
    city: String,
    country: String,
    #[validate(required_if("country", "US"))]
    postal_code: Option<String>,
}
```

References are submitted field names relative to the struct that declares the rule. In `Address`, `"country"` means that address's country, and in a list of shipments it stays within the same entry. Dotted paths like `"address.country"` reach into children, but wildcards don't expand. Use the primary serde name. Aliases of fields in the current struct also resolve, and the primary name wins. Custom rules can read the [complete input](#custom-rules) when a dependency lives elsewhere.

String comparisons are exact. Boolean and numeric expectations use the request decoder's conversions, so `required_if("enabled", true)` understands a checkbox's `"on"` and `required_if("count", 2)` understands `"2"`. Invalid values don't turn into `false` or zero, and the rules never compare values loosely.

Conditional rules have a few behaviors worth knowing:

- `required_if` does nothing when the referenced field is missing. Other value conditions treat a missing reference as null, so `required_unless("other", serde_json::Value::Null)` passes when `other` is absent.
- `required_with` activates for any nonempty reference, including `0` and `false`.
- Conditional requirements behave like `required`. They run on missing, blank, and null input, and a failure stops the field's later rules.
- A prohibited field can be missing or empty, but its Rust type and other rules still apply.
- `*_unless` messages show the configured value, and `*_if` messages show the submitted one.

`confirmed` strictly compares the field with `<name>_confirmation` in the same object, so `password` is compared with `password_confirmation`. A missing confirmation counts as null. Declare the confirmation field on your struct only if the handler needs it.

> [!NOTE]
> Value conditions accept one comparison value, and `confirmed` doesn't support a custom field name yet. Conditional rules validate data but don't remove fields, so a non-optional Rust field must still decode when its condition is inactive.

<a name="custom-messages-and-labels"></a>
## Custom messages and labels

Every built-in rule has a default English message with the field name filled in. Use `label` for a friendlier name and `messages(...)` to override individual messages:

```rust
#[derive(Deserialize, Validate)]
struct NewUser {
    #[validate(
        required,
        max_length = 100,
        label = "email address",
        messages(
            required = "Please enter your :attribute.",
            max_length = "Your :attribute must be :max characters or fewer."
        )
    )]
    email: String,
}
```

Labels change the message text only. Error keys keep the submitted field names, including serde aliases and original list indices. Conditional and comparison rules use the referenced fields' labels too.

Collection messages and entry messages have separate scopes. Put collection settings on the field and entry settings inside `each(...)`:

```rust
#[derive(Deserialize, Validate)]
struct Article {
    #[validate(
        max_items = 10,
        label = "tags",
        messages(max_items = "Choose at most :max :attribute."),
        each(
            required,
            max_length = 20,
            label = "tag",
            messages(
                required = "Tag #:position cannot be blank.",
                max_length = "Your :attribute #:position allows :max characters."
            )
        )
    )]
    tags: Vec<String>,
}
```

A collection error uses the `tags` key and an entry error uses a key like `tags.7`, so a blank eighth tag reads "Tag #8 cannot be blank." For lists of structs and nested objects, declare labels and messages on the child struct's own fields.

Messages may use these placeholders:

| Placeholder | Value |
| --- | --- |
| `:attribute` | Explicit label, or the submitted path. Indexed paths keep their spelling, such as `members.0.firstName`. Other paths read as words: `last_name` and `lastName` both read "last name" |
| `:Attribute`, `:ATTRIBUTE` | Label with its first letter capitalized, or all letters uppercase |
| `:min`, `:max`, `:digits` | The rule's limits or digit count, or an integer type's bounds |
| `:other`, `:value` | Referenced field's label and conditional comparison value. `same` and `different` use `:other`. Numeric field comparisons use `:value` for the referenced number, or its label for an invalid or absent reference |
| `:date` | Referenced field's label for date and timestamp comparisons. `:other` holds the same label |
| `:format` | Accepted `date_format` formats joined with `, ` |
| `:values` | Referenced labels joined with ` / ` for presence groups. Configured choices joined with `, ` for prefixes, suffixes, choices, `*_unless`, `doesnt_contain`, and collection keys |
| `:unexpected` | Unexpected keys rejected by `allowed_keys`, in submitted order |
| `:index`, `:position` | First numeric path segment, zero-based or one-based |

`:index` and `:position` use the first numeric segment, so in `orders.7.tags.2` they are `7` and `8`. Sparse lists keep their original keys. Unknown placeholders, and placeholder-like text in labels or submitted values, stay as literal text.

Conditional and membership messages display null as `empty`, collections as `array`, and booleans as `true` or `false`. Strings keep their contents. Numeric values omit trailing fractional zeroes and display floating-point values with fourteen significant digits. These display rules don't change the values used for validation.

<a name="type-errors"></a>
### Type errors

You may also customize errors that come from the field's type. For example, `messages(string = "Send text.")` works without an explicit `string` rule. Decoding failures use these keys:

- `integer`, `numeric`, `boolean`, `character`, and `array` for the matching types, and `between` for integer bounds.
- `finite` when a number overflows `f32`.
- `max_bytes` when a `Password` is longer than the 72 bytes a password hash can use.
- `required` for missing or null input on a non-optional field.
- `selected` for rejected enum choices, `prohibited` for unknown fields rejected by serde, and `invalid` for other deserialization failures.

Explicit rule errors take precedence over decoding errors for the same field. The derive rejects unknown message keys and duplicate labels or keys. These settings apply to `Valid<T>` and `request.validate::<T>()`. `request.parse::<T>()` uses the default decoding messages.

<a name="manual-rules"></a>
### Manual rules

Manual `Rules` take the same rules from `Rule` constructors:

```rust
Rules::new()
    .field("email", [Rule::required(), Rule::string(), Rule::max_length(100)])
    .label("email", "email address")
    .message("email", "required", "Please enter your :attribute.")
    .field("tags", [Rule::max_items(10)])
    .message("tags", "max_items", "Choose at most :max tags.")
    .each_value("tags", [Rule::required(), Rule::string()])
    .item_label("tags", "tag")
    .item_message("tags", "required", "Tag #:position cannot be blank.");
```

Message names match a built-in rule, a decoding key, or a named custom rule. Custom rules use `field.reject(...)` to apply templates and overrides.

<a name="custom-rules"></a>
## Custom rules

When the built-in rules aren't enough, you can write your own. Implement `ValidationRule` and use your rule directly in `#[validate(...)]`:

```rust
use laravel::validation::{Field, RuleError, Validate, ValidationRule};
use serde::Deserialize;

struct Slug;

impl ValidationRule for Slug {
    async fn validate(&self, field: &Field<'_>) -> Result<(), RuleError> {
        match field.value.and_then(|value| value.as_str()) {
            Some(value) if value.chars().all(|c| c.is_ascii_lowercase() || c == '-') => Ok(()),
            _ => Err(field.reject("The :attribute field must be a slug.")),
        }
    }
}

#[derive(Deserialize, Validate)]
struct NewArticle {
    #[validate(required, max_length = 100, Slug)]
    slug: String,
}
```

A custom rule is any Rust expression, such as a unit struct like `Slug`, a path like `my_package::Slug`, or a configured value like `my_package::Slug::new().max_length(50)`. You don't register it anywhere. Manual builders wrap it with `Rule::custom(Slug)`.

To override a custom rule's message, give the rule a name:

```rust
#[derive(Deserialize, Validate)]
struct NewArticle {
	#[validate(
		required,
		slug = Slug,
		label = "article slug",
		messages(slug = "Choose a valid :attribute.")
	)]
	slug: String,
}
```

Custom names cannot use built-in rule names, decoding message keys, or validation settings. Each name must be unique within the field's rules. Messages may appear before or after the named rule, including in separate `#[validate(...)]` attributes. Inside `each(...)`, names and overrides apply only to entries. Manual builders use `Rule::custom_named("slug", Slug)` and `.message("slug", "slug", "Choose a valid :attribute.")`.

A bare lowercase name is never a custom rule. A typo like `requird` fails to compile with a suggestion, and malformed built-in arguments name the expected syntax, such as `max_length = 10`.

The `Field` gives you these values:

- `name`, the full submitted path, such as `items.7.slug`.
- `value`, the submitted value, or `None` if absent.
- `input`, the complete normalized request input.
- `scope`, the current object's path, and `field.get("other")` to read a sibling field.

Return `Ok(())` to accept the field or `Err(field.reject(template))` to reject it. Templates support `:attribute`, `:Attribute`, `:ATTRIBUTE`, `:index`, and `:position`. A named rule uses its message override when present. `RuleError::invalid(message)` returns literal text without substitutions or overrides.

Use `Message` to supply additional placeholders. Read another field with `field.get(...)` and its label with `field.other_label(...)`:

```rust
use laravel::validation::{Field, Message, RuleError, ValidationRule};

struct RequiredWhen {
	other: String,
	value: String,
}

impl RequiredWhen {
	fn new(other: impl Into<String>, value: impl Into<String>) -> Self {
		Self {
			other: other.into(),
			value: value.into(),
		}
	}
}

impl ValidationRule for RequiredWhen {
	async fn validate(&self, field: &Field<'_>) -> Result<(), RuleError> {
		let empty = field.value.is_none_or(|value| {
			value.is_null()
				|| value.as_str().is_some_and(|text| text.trim().is_empty())
				|| value.as_array().is_some_and(|items| items.is_empty())
				|| value.as_object().is_some_and(|items| items.is_empty())
		});
		if empty && field.get(&self.other).and_then(|value| value.as_str()) == Some(self.value.as_str()) {
			return Err(field.reject(
				Message::new("The :attribute field is required when :other is :value.")
					.with("other", field.other_label(&self.other))
					.with("value", &self.value),
			));
		}
		Ok(())
	}

	fn implicit(&self) -> bool {
		true
	}
}

let rule = RequiredWhen::new("account_type", "business");
```

The constructor accepts string literals and owned strings, so a rule can use values loaded from configuration.

Both lookups are relative to the object declaring the rule. Use the referenced field's primary serde name. `field.get(...)` accepts input submitted under that name or its declared aliases, with the primary name taking precedence. Inside a list of objects, references stay in the current entry. `field.input` provides the complete input when a rule needs values outside that scope.

Pass placeholder names without a colon to `.with(...)`. Repeated names use the first value. Field placeholders are reserved and cannot be overridden. Unknown placeholders stay literal, and replacement values are not interpolated again. Custom replacements also apply to field-specific message overrides.

Rules must be `Send + Sync` and own their configuration. Always write `async fn validate`, even for rules that return immediately. Service and I/O errors can use `?` to abort validation through the application's exception handler.

Like ordinary rules, custom rules skip missing fields, blank strings, and null on nullable fields. To see those values, override `fn implicit(&self) -> bool { true }`. `implicit` controls only whether the rule runs. It doesn't make the field required or stop later rules.

Laravel Omega awaits rules one at a time in declaration order, inside the request's application context, so rules can resolve services with `laravel::resolve::<Service>().await?`.

<a name="async-rules"></a>
## Asynchronous checks

Rules are async, so they can query a database or an external service. Here, an application `Users` service checks whether an email is taken:

```rust
use laravel::validation::{Field, RuleError, ValidationRule};

struct UniqueEmail;

impl ValidationRule for UniqueEmail {
    async fn validate(&self, field: &Field<'_>) -> Result<(), RuleError> {
        let Some(email) = field.value.and_then(|value| value.as_str()) else {
            return Ok(()); // The inferred string rule handles invalid types.
        };
        if laravel::resolve::<Users>().await?.email_exists(email).await? {
            return Err(field.reject("The :attribute has already been taken."));
        }
        Ok(())
    }
}

#[derive(Deserialize, Validate)]
struct NewUser {
    #[validate(bail, required, max_length = 255, UniqueEmail)]
    email: String,
}
```

Register the service through your providers or `with_services`. For a lookup in one table, use the built-in [`unique` and `exists`](#database-records) rules instead.

Use `RuleError::invalid` only when the input itself fails. Service, database, and I/O errors returned with `?` become `RuleError::Failed`, which stops validation immediately as an operational error. A `laravel::Result` failure keeps its status, headers, and location. `request.validate()` returns it as `ValidationError::Failed`, which you can [handle yourself](#validating-in-a-handler).

<a name="bail"></a>
## Stopping on a field's first failure

Add `bail` to stop a field's remaining rules after its first failure, wherever it appears in the list. Other fields keep validating. Put cheap rules first so malformed input never reaches a service check, as `UniqueEmail` does [above](#async-rules).

Inside `each(...)`, `bail` applies to each entry separately. On a nested object or collection, a failing parent rule with `bail` also skips the children. Without `bail`, Laravel Omega still collects child errors after a collection rule like `max_items` fails. Failed presence and acceptance rules always stop their field. Stopping the whole validator on the first failure isn't available yet.

<a name="nested-objects"></a>
## Nested objects

A field whose type implements `Validate` is validated with that type's own rules. You don't need an attribute for it:

```rust
#[derive(Deserialize, Validate)]
struct Profile {
    address: Address,
    #[validate(required)]
    shipping: Option<Address>,
}
```

With the `Address` type above, errors use paths like `address.city` and `shipping.postal_code`. The field's own rules, such as `required` on `shipping`, run before the child's rules.

`Option<Address>` allows a missing or null address unless `required` or a conditional requirement says otherwise. A missing or malformed object reports one error on the parent instead of running child rules. An empty object still runs its child rules.

Nested objects can contain lists, and lists can contain nested objects. Recursive types using `Option<Box<T>>` work too. Manual builders use `.nested::<Address>("address")`.

The derive decides at compile time whether a field's type implements `Validate`. A generic type parameter, as in `struct Page<T> { item: T }`, gets its rules only when the struct requires `T: Validate`. Add a bare `#[validate]` to the field to add that requirement to the derived impl.

<a name="validating-lists"></a>
## Validating lists

A `Vec<T>` field validates every entry with `T`'s rules when `T` implements `Validate`. Use `each(...)` for lists of scalar values:

```rust
use laravel::validation::Validate;
use serde::Deserialize;

#[derive(Deserialize, Validate)]
struct NewOrder {
    #[validate(min_items = 1, max_items = 10)]
    items: Vec<OrderItem>,
    #[validate(distinct, each(required, max_length = 50))]
    tags: Vec<String>,
}

#[derive(Deserialize, Validate)]
struct OrderItem {
    #[validate(required, max_length = 100)]
    name: String,
    quantity: u32,
}
```

Rules outside `each(...)` apply to the list itself, so `required` rejects an empty list and `min_items` and `max_items` count its entries. Custom rules work inside `each(...)` too, as in `each(required, my_package::Slug)`. `each(...)` replaces the entry type's own rules.

Errors use paths like `items.2.name` and `tags.3`. Lists accept JSON arrays, objects with numeric keys, and bracket form fields. `items[7][name]` keeps its key as `items.7.name` even though it decodes into a `Vec`, and the `Vec` holds the entries in index order, whatever order the form sent them in. Named object keys fail the list's shape check.

`Option<Vec<T>>` accepts a missing or null list. `Vec<Option<T>>` accepts null entries, though `each(required, ...)` still rejects them. Manual builders use `.each::<OrderItem>("items")`, `.each_value("tags", [Rule::required(), Rule::string()])`, `.nullable("items")`, and `.nullable_items("items")`. For one field, the last of `.nested`, `.each`, and `.each_value` wins. Validation fails with an error when a field has `.nullable_items`, `.item_label`, or `.item_message` but no `.each` or `.each_value`.

> [!NOTE]
> `each` traverses only `Vec` fields, which the derive recognizes by their written type. Type aliases need a manual implementation, and typed maps support collection rules like `max_items` but not per-entry rules.

<a name="contains-and-distinct"></a>
### Contains and distinct

Use `contains(...)` to require values and `doesnt_contain(...)` to forbid them:

```rust
use laravel::validation::Validate;
use serde::Deserialize;

#[derive(Deserialize, Validate)]
struct UpdateRoles {
    #[validate(
        required,
        min_items = 2,
        max_items = 5,
        contains("editor", "reviewer"),
        doesnt_contain("admin", "root"),
        distinct,
        each(required)
    )]
    roles: Vec<String>,
}
```

These rules, and `distinct`, compare whole submitted JSON values strictly. Strings are case-sensitive, and `1`, `"1"`, and `1.0` are all different. Form values are always strings, so use `contains("1")` for a form field. For objects, the rules check the values, not the keys. Object key order doesn't matter, but array order does.

Parameters can be any value that converts into `serde_json::Value`, such as `contains(serde_json::json!({"id": 7}))`. Builders accept iterators, like `Rule::contains([1, 2])`. An empty builder list accepts any collection.

`distinct` reports on the collection field, such as `tags`, and treats repeated nulls as duplicates. On a list of objects it compares whole objects, not a single property. `distinct` doesn't support `ignore_case`.

<a name="requiring-a-sequential-list"></a>
### Requiring a sequential list

Add `list` when the submitted keys must be `0`, `1`, `2`, and so on, in order:

```rust
#[validate(list, each(required))]
tags: Vec<String>,
```

JSON arrays, `tags[]=first&tags[]=second`, and correctly numbered objects or form fields pass. Sparse, reversed, and noncanonical keys like `"00"` fail. The rule checks the original keys and never renumbers them. Empty lists pass, so add `required` or `min_items` to reject them.

<a name="collection-keys"></a>
## Collection keys

Use `allowed_keys(...)` to reject unexpected keys and `required_keys(...)` to require specific entries:

```rust
use std::collections::BTreeMap;
use laravel::validation::Validate;
use serde::Deserialize;

#[derive(Deserialize, Validate)]
struct UpdatePreferences {
    #[validate(
        required,
        allowed_keys("theme", "locale"),
        required_keys("theme")
    )]
    preferences: BTreeMap<String, String>,
}
```

`{"preferences":{"theme":"dark"}}` passes. Adding an `admin` key fails `allowed_keys`, and sending only `locale` fails `required_keys`. A required key only has to exist, so a null or blank value satisfies it. The value type and other rules still check the value. Both rules see the original submitted keys, even on typed objects where serde would ignore unknown fields.

Keys are literal strings, so `"a.b"` and `"*"` have no path or wildcard meaning. Arrays use indices like `"0"`. Aliases are separate spellings, so list each one you accept. An empty builder allowlist accepts only empty collections.

> [!NOTE]
> Despite its name, `required_keys` doesn't require the field itself. Add `required` for that.

<a name="errors-and-old-input"></a>
## Errors and old input

Laravel Omega stores errors in `InvalidInput`, a map of each field's messages. When a handler rejects input after its rules pass, return one with `invalid!`. Like a failed validation, it redirects a browser form back with the errors and old input, and gives JSON clients a `422`:

```rust
use laravel::validation::invalid;

if teams.name_taken(&team.name).await? {
    invalid!(name => "This name is already in use.");
}
```

`invalid!` returns from the handler, as `return Err(..)` does. Quote a nested field's path, and give a field several messages with a list:

```rust
invalid!(
    password => ["The password is too common.", "The password appeared in a data breach."],
    "items.0.quantity" => "Only 3 are left in stock.",
);
```

To collect errors before deciding, build an `InvalidInput` with `add` and return it when it isn't empty.

To redirect somewhere else, flash them yourself: `Redirect::to("/teams").with_errors(errors).with_input(request.all())`.

Views receive flashed errors as `errors`, though a view's own `with_errors` takes precedence. Inertia receives the first message per field, following its conventions.

MiniJinja templates read old input with `old`, optionally with a default:

```html
<input name="name" value="{{ old('name', '') }}">
{% if error('name') %}<p>{{ error('name') }}</p>{% endif %}
```

`error` returns a field's first message, or nothing. [Forms and CSRF](templates.md#forms-and-csrf) in the templates docs shows more.

In Rust, `request.old("name")` returns `Option<serde_json::Value>` and understands dotted paths. Other view engines can read it through `template.session()` and `session.old("name")`. Both return `None` when the field was absent or there's no session, and reading doesn't consume the value. Old input and errors are available for the next request.

Old input never includes the top-level `password`, `password_confirmation`, and `current_password` fields, and uploaded files aren't part of it. When a failed validation or `invalid!` redirects back, Laravel Omega also leaves out every [`Password`](hashing.md#password-length) field of the type the request was validated with, at any depth and under any name, together with its `_confirmation` field. `Redirect::with_input` doesn't know the validated type, so it leaves out only the named fields. To keep other fields out, such as a `new_password` that you flash yourself, list them with [`dont_flash`](errors.md#keeping-input-out-of-old-input).

<a name="pages-with-several-forms"></a>
### Pages with several forms

When a page has several forms with the same field, such as a login form and a registration form that both have an `email` field, name the form on its input type to keep its errors apart:

```rust
#[derive(Deserialize, Validate)]
#[validate(form = "login")]
struct Login {
    #[validate(required, email)]
    email: String,
    #[validate(required)]
    password: String,
}
```

For errors you build yourself, name the form with `for_form`: `Redirect::back().with_errors(errors.for_form("login"))`. A form can also name itself by submitting a `_form` field, as in `<input type="hidden" name="_form" value="login">`. The submitted name takes precedence when validation redirects back, so `invalid!` works on these pages too.

Templates read a form's messages by passing its name to `error(..)`, and `errors` holds only the default form's errors:

```html
{% if error("email", form="login") %}<p>{{ error("email", form="login") }}</p>{% endif %}
```

Every named form's errors are also in `form_errors`, by name, as in `{% for message in form_errors.login.email %}`. Flashing errors for one form keeps other forms' errors in the same redirect, and flashing the same form twice keeps the later errors. JSON responses don't name the form. Inertia pages receive a named form's errors under its name, as in `errors.login.email`.

<a name="testing"></a>
## Testing

The application's [test client](testing.md) has assertions for validation errors:

```rust
app.post("/users")
    .json(json!({ "name": "" }))
    .await
    .assert_status(422)
    .assert_invalid(&["name"])
    .assert_invalid_messages(&[("name", "required")])
    .assert_valid(&["nickname"]);
```

`assert_invalid(&[])` checks that at least one field failed, and `assert_valid(&[])` checks that there were no errors at all. Session errors are read from the default form. To check a named form, use `assert_session_has_errors_in("login", &["email"])`. `assert_invalid_messages` checks what the errors say. Each field needs an error that contains the given text. These assertions read JSON and session errors, while `assert_session_has_errors(&["name"])` checks only the session. Field names are literal dotted paths.

> [!NOTE]
> Wildcard paths, per-entry rules for maps, conditional exclusion, translations, and application-wide message overrides aren't available yet. Inertia's `validator` and `garde` error conversions remain available if you validate Rust values with those crates.
