# Dates and time

- [Introduction](#introduction)
- [The current time](#the-current-time)
- [Formatting dates](#formatting-dates)
- [Date arithmetic](#date-arithmetic)
    - [Comparing dates](#comparing-dates)
    - [The time between dates](#the-time-between-dates)
    - [Lengths of time](#lengths-of-time)
- [Timezones](#timezones)
- [Parsing dates](#parsing-dates)
- [Storing dates](#storing-and-serializing-dates)
- [Dates in views](#dates-in-views)
- [Testing](#testing)

<a name="introduction"></a>
## Introduction

Whether you're showing when a post was published or checking whether an invitation has expired, Laravel Rust has a date library ready for you. It's [Jiff](https://docs.rs/jiff), re-exported as `laravel::time`, so you don't need a separate dependency. Jiff handles timezones and daylight saving time, and its arithmetic follows the calendar.

You'll mostly use three of its types:

| Type | Use it for |
| --- | --- |
| `Zoned` | A moment in a timezone, for showing and calculating dates. `laravel::now()` returns one. |
| `Timestamp` | A moment without a timezone, for storing and comparing, like a Unix timestamp. |
| `civil::Date` | A date on the calendar, without a time, such as a birthday. |

The `Dates` trait in `laravel::time` adds helpers to all three, such as `is_past`, `plus`, `minus`, `diff_in_days`, and `format`. The [prelude](README.md#the-prelude) imports it.

<a name="the-current-time"></a>
## The current time

`laravel::now()` returns the current time as a `Zoned` in UTC:

```rust
let now = laravel::now();

now.year();          // 2026
now.date();          // 2026-10-05
now.weekday();       // Monday
```

Always read the time with `laravel::now()`, not Jiff's `Zoned::now()` or the standard library's `SystemTime::now()`, so your [tests](#testing) can move the clock. `laravel::time::today()` returns today's date in UTC, as a `civil::Date`.

<a name="formatting-dates"></a>
## Formatting dates

To format a date, call `format` with `strftime`'s `%` directives:

```rust
use laravel::time::Dates;

let now = laravel::now();

now.format("%B %-d, %Y");        // October 5, 2026
now.format("%b %-d, %H:%M");     // Oct 5, 14:30
now.format("%A, %-I:%M %p");     // Monday, 2:30 PM
now.format("%Y-%m-%d");          // 2026-10-05
```

Jiff's documentation lists [every directive](https://docs.rs/jiff/latest/jiff/fmt/strtime/). `format` panics on an invalid format, so test the formats you write. A `Timestamp` formats in UTC.

<a name="date-arithmetic"></a>
## Date arithmetic

Add and subtract time with `plus` and `minus`, which return a new date. With `ToSpan` in scope, which the prelude also imports, you may build spans from integers in any unit:

```rust
use laravel::time::{Dates, ToSpan};

let now = laravel::now();

now.plus(1.week());
now.minus(3.days());
now.plus(2.hours().minutes(30));
now.plus(1.month());                    // January 31 → February 28
```

Calendar units follow the date's timezone, so adding a day across a daylight saving change keeps the same time of day. `plus` and `minus` panic when the result is outside the years -9999 to 9999, so for a span from user input, use Jiff's `checked_add` and `checked_sub`, which return an error instead.

To move to the start or end of a period, use these methods:

```rust
use laravel::time::Unit;

now.start_of_day()?;
now.end_of_day()?;
now.first_of_month()?;
now.last_of_month()?;
now.round(Unit::Minute)?;
```

<a name="comparing-dates"></a>
### Comparing dates

To check whether a date has passed, use `is_past`, or `is_future` for one that hasn't come yet. Both compare with `laravel::now()`. This handler sends users to the billing page once their 30-day trial is over:

```rust
use laravel::auth::Authenticated;

pub async fn show(user: Authenticated<User>) -> laravel::Result<Response> {
    if user.created_at.plus(30.days()).is_past() {
        return Ok(Redirect::to("/billing").into_response());
    }

    Ok(view("dashboard", data! { name => &user.name }).into_response())
}
```

The other checks are `is_today`, `is_tomorrow`, `is_yesterday`, `is_weekend`, and `is_weekday`. They use a `Zoned`'s own timezone, and UTC for a `Timestamp`. To ask about a user's day, convert the date first:

```rust
user.created_at.in_tz("America/Chicago")?.is_today();
```

To compare two dates, use the usual operators, `is_same_day(&other)`, or `is_between(&start, &end)`, which includes both ends.

<a name="the-time-between-dates"></a>
### The time between dates

`diff_in_days`, `diff_in_hours`, `diff_in_minutes`, and `diff_in_seconds` count the whole units from one date to another. The result is negative when the other date is earlier:

```rust
let trial_ends_at = user.created_at.plus(30.days());

let days_left = laravel::now().timestamp().diff_in_days(&trial_ends_at);
```

For a span in several units, use Jiff's `until` and `since`.

`for_humans` describes the time from now in words, as the [`for_humans` filter](#dates-in-views) does in templates:

```rust
user.created_at.for_humans();                   // 3 minutes ago
user.created_at.plus(30.days()).for_humans();   // in 4 weeks
laravel::time::today().for_humans();            // today
```

<a name="lengths-of-time"></a>
### Lengths of time

Anywhere Laravel Rust takes a length of time, such as a cache lifetime or a job's delay, you may pass a span like `10.minutes()`:

```rust
use laravel::cache;
use laravel::time::ToSpan;

let count = User::query().count().await?;

cache::put("users:count", count, 10.minutes()).await?;
```

A job's delay and a temporary URL's expiration also take a time to wait or last until, such as `laravel::now().end_of_day()?`.

Where Laravel Rust holds or reports a length of time, such as in configuration, it uses an `ExactDuration`. It compares with spans, and dereferences to a `std::time::Duration` for libraries that take one. To set one in [configuration](configuration.md), convert a span with `into`:

```rust
Application::configure()
    .with_config(|config, _| {
        config.session.lifetime = 2.hours().into();
    })
```

<a name="timezones"></a>
## Timezones

Laravel Rust has no application-wide timezone setting, and its clock, time travel in tests, and scheduled tasks all use UTC. When you show local times or read a user's calendar input, convert between timezones with `in_tz`. Jiff includes the IANA time zone database, so names such as `America/Chicago` work even on a server without one:

```rust
let tokyo = laravel::now().in_tz("Asia/Tokyo")?;
```

<a name="parsing-dates"></a>
## Parsing dates

To parse a string, call `parse` and name the type you expect:

```rust
use laravel::time::{Timestamp, Zoned, civil};

let timestamp: Timestamp = "2026-10-05T19:30:00Z".parse()?;
let zoned: Zoned = "2026-10-05T14:30:00-05:00[America/Chicago]".parse()?;
let date: civil::Date = "2026-10-05".parse()?;
```

To build a date from its parts, start from `civil::date`:

```rust
let meeting = civil::date(2026, 10, 5).at(14, 30, 0, 0).in_tz("America/Chicago")?;
```

Request [input](requests.md#typed-input-values) deserializes into these types like any other value. For a form, declare the [`date`](validation.md#calendar-dates) rule on a `civil::Date` field, or [`datetime`](validation.md#date-times) on a `Timestamp` field. For other formats, use [`date_format`](validation.md#date-formats) on a `String` field, then parse it with `civil::Date::strptime("%d/%m/%Y", &input)?`.

<a name="storing-and-serializing-dates"></a>
## Storing dates

Store moments, such as a post's `created_at`, as `Timestamp`s, and convert them to `Zoned` values when you show them. A `Timestamp` field reads the columns that the schema builder's [`timestamps()`](schema.md#column-types) and `soft_deletes()` add, and a `civil::Date` field reads a `date` column:

```rust
use laravel::db;
use laravel::time::{Timestamp, civil::Date};

#[derive(db::FromRow)]
pub struct Post {
    pub title: String,
    pub published_on: Option<Date>,
    pub created_at: Timestamp,
}

let recent: Vec<Post> = db::table("posts")
    .filter(db::col("created_at").gt(laravel::now().minus(7.days()).timestamp()))
    .get()
    .await?;
```

Jiff's types support Serde. A `Timestamp` serializes as RFC 3339 text, such as `"2026-10-05T19:30:00Z"`, so it round-trips through JSON and your [Inertia](inertia.md) props. See [Dates, timestamps, and decimals](database.md#dates-timestamps-and-decimals) for how each database stores them.

<a name="dates-in-views"></a>
## Dates in views

In [templates](templates.md), the `date` filter formats a date with `strftime` directives, and `for_humans` describes how long ago or until it is. Dates display in UTC unless you pass a timezone:

```html
<time datetime="{{ post.created_at }}">{{ post.created_at|date }}</time>   {# October 5, 2026 #}
{{ post.created_at|date("%b %-d, %H:%M") }}                               {# Oct 5, 14:30 #}
{{ post.created_at|date(tz="America/Chicago") }}                          {# October 5, 2026 #}
{{ post.created_at|for_humans }}                                           {# 3 minutes ago #}
```

<a name="testing"></a>
## Testing

Instead of waiting in a test, move the application's clock with `travel`, which takes a span, or `travel_to`, which takes a date:

```rust
use laravel::testing::prelude::*;
use laravel::time::civil;

#[laravel::test]
async fn the_trial_ends_after_30_days(app: Application) -> laravel::Result<()> {
    app.travel_to(civil::date(2026, 10, 5).at(9, 0, 0, 0).in_tz("UTC")?);

    // Sign up a user...

    app.travel(31.days());

    // Assert that the dashboard redirects to billing...

    Ok(())
}
```

`freeze_time` stops the clock, and `travel_back` returns it to the real time. See [Time travel](testing.md#time-travel) for more.
