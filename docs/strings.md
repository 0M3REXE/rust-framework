# Strings

- [Introduction](#introduction)
- [Available methods](#available-methods)
    - [Case](#case)
    - [Plurals](#plurals)
    - [Substrings](#substrings)
    - [Replacing](#replacing)
    - [Shortening and wrapping](#shortening-and-wrapping)
    - [Padding, masking, and cleaning](#padding-masking-and-cleaning)
    - [Matching](#matching)
- [Random strings and identifiers](#random-strings-and-identifiers)

<a name="introduction"></a>
## Introduction

Turning a post's title into a URL slug or a field name into a column name should take one call, and with Laravel Rust it does. The string helpers are methods on every `&str` and `String`, provided by the `Str` trait, which the [prelude](README.md#the-prelude) imports for you:

```rust
use laravel::str::Str;

let slug = "Laravel Rust Is Here!".slug();             // laravel-rust-is-here
let column = "createdAt".snake();                       // created_at
let heading = "email_notification_sent".headline();     // Email Notification Sent
let file = "app/Http/Kernel.rs".after_last("/");        // Kernel.rs
```

Lengths, positions, and widths count characters, not bytes, so `"这是一段中文".take(2)` is `这是`. Methods that return part of the string, such as `after` and `take`, borrow it and return a `&str`. The rest return a new `String`.

<a name="available-methods"></a>
## Available methods

The tables below show the methods applications use most. The `Str` trait's Rustdoc describes each one in full.

<a name="case"></a>
### Case

| Method | Result |
| --- | --- |
| `"LaravelRustFramework".snake()` | `laravel_rust_framework` |
| `"LaravelRustFramework".kebab()` | `laravel-rust-framework` |
| `"laravel_rust_framework".studly()` | `LaravelRustFramework` |
| `"laravel_rust_framework".camel()` | `laravelRustFramework` |
| `"a nice title uses the correct case".title()` | `A Nice Title Uses The Correct Case` |
| `"EmailNotificationSent".headline()` | `Email Notification Sent` |
| `"taylor otwell".upper_first()` | `Taylor otwell` |
| `"Taylor".lower_first()` | `taylor` |
| `"laravelRust".split_upper()` | `["laravel", "Rust"]` |
| `"Hello World!".slug()` | `hello-world` |
| `"Hello World!".slug_with("_")` | `hello_world` |
| `"Ünïcödé".ascii()` | `Unicode` |

A slug keeps accented letters, so `"Café".slug()` is `café`. To drop the accents too, call `ascii` first.

<a name="plurals"></a>
### Plurals

| Method | Result |
| --- | --- |
| `"photo".plural()` | `photos` |
| `"category".plural()` | `categories` |
| `"child".plural()` | `children` |
| `"BlogPost".plural()` | `BlogPosts` |
| `"blog_posts".singular()` | `blog_post` |
| `"people".singular()` | `person` |

`plural` and `singular` use English rules. In a name such as `BlogPost`, they change the last word and keep its case.

<a name="substrings"></a>
### Substrings

| Method | Result |
| --- | --- |
| `"app/Http/Kernel".after("/")` | `Http/Kernel` |
| `"app/Http/Kernel".after_last("/")` | `Kernel` |
| `"app/Http/Kernel".before("/")` | `app` |
| `"app/Http/Kernel".before_last("/")` | `app/Http` |
| `"[a] and [b]".between("[", "]")` | `a] and [b` |
| `"[a] and [b]".between_first("[", "]")` | `a` |
| `"https://laravel.com".chop_start("https://")` | `laravel.com` |
| `"Photograph.rs".chop_end(".rs")` | `Photograph` |
| `"Build something amazing!".take(5)` | `Build` |

When the string doesn't contain the search, these return the whole string.

<a name="replacing"></a>
### Replacing

| Method | Result |
| --- | --- |
| `"this/string".start("/")` | `/this/string` |
| `"this/string".finish("/")` | `this/string/` |
| `"the fox the dog".replace_last("the", "a")` | `the fox a dog` |
| `"Hello World".replace_start("Hello", "Laravel")` | `Laravel World` |
| `"Hello World".replace_end("World", "Laravel")` | `Hello Laravel` |
| `"Tacos are great!".swap(&[("Tacos", "Burritos"), ("great", "fantastic")])` | `Burritos are fantastic!` |

To replace only the first match, use the standard library's `replacen(search, replace, 1)`.

<a name="shortening-and-wrapping"></a>
### Shortening and wrapping

| Method | Result |
| --- | --- |
| `"The quick brown fox".limit(9)` | `The quick...` |
| `"The quick brown fox".limit_with(9, " →")` | `The quick →` |
| `"Perfectly balanced, as all things should be.".words(3)` | `Perfectly balanced, as...` |
| `"Perfectly balanced, as all things should be.".words_with(3, " >>>")` | `Perfectly balanced, as >>>` |
| `"This is my name".excerpt("my", 3)` | `Some("...is my na...")` |
| `"The quick brown fox".word_wrap(10)` | `The quick\nbrown fox` |
| `"Hello   world".word_count()` | `2` |

`limit` and `words` add the ending only when they cut the string. `excerpt` returns `None` when the phrase isn't there.

<a name="padding-masking-and-cleaning"></a>
### Padding, masking, and cleaning

| Method | Result |
| --- | --- |
| `"42".pad_start(5, '0')` | `00042` |
| `"James".pad_end(10, '-')` | `James-----` |
| `"James".pad_both(10, '_')` | `__James___` |
| `"taylor@example.com".mask('*', 3..)` | `tay***************` |
| `"4242424242424242".mask('*', ..12)` | `************4242` |
| `"  laravel    framework  ".squish()` | `laravel framework` |
| `"The   Laravel   Framework".deduplicate(' ')` | `The Laravel Framework` |
| `"(555) 123-4567".digits()` | `5551234567` |

<a name="matching"></a>
### Matching

`resembles` checks a string against a pattern in which `*` matches any characters, including none. The match is case-sensitive and covers the whole string:

```rust
"posts/1/edit".resembles("posts/*");   // true
"posts/1/edit".resembles("*/edit");    // true
"posts".resembles("posts/*");          // false
```

For anything more, use the [`regex`](https://docs.rs/regex) crate.

<a name="random-strings-and-identifiers"></a>
## Random strings and identifiers

The `laravel::str` module also has functions for random strings and unique IDs, drawn from the operating system's secure random number generator:

```rust
use laravel::str;

let token = str::random(40);         // 40 letters and digits
let password = str::password(16);    // letters, digits, and symbols
let id = str::uuid();                // a version 4 UUID
let ordered = str::uuid7();          // a version 7 UUID, which sorts by time
let ulid = str::ulid();              // a ULID, such as 01K7XRWX0E4CMFRGZ8F5T0XFJN
```

`uuid7` and `ulid` start with the current time, so they sort by when you created them. That makes them good primary keys, because new rows go at the end of the index. Laravel Rust's database layer and route parameters accept both the `Uuid` and `Ulid` types, which `laravel::str` re-exports.
