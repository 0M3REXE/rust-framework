# Feature flags

- [Introduction](#introduction)
- [Defining features](#defining-features)
    - [Stored names](#stored-names)
    - [Asynchronous features](#asynchronous-features)
    - [Services and config](#services-and-config)
- [Checking features](#checking-features)
    - [Users](#users)
    - [Teams and other scopes](#teams-and-other-scopes)
    - [Guests](#guests)
    - [Application-wide features](#application-wide-features)
- [Rich values](#rich-values)
- [Before hooks](#before-hooks)
- [Updating values](#updating-values)
    - [Every scope at once](#every-scope-at-once)
    - [Purging features](#purging-features)
- [Flags by name](#flags-by-name)
- [Eager loading](#eager-loading)
- [Sharing features with pages](#sharing-features-with-pages)
- [Middleware](#middleware)
- [Storage](#storage)
    - [The features table](#the-features-table)
    - [Custom stores](#custom-stores)
    - [Flags a store defines](#flags-a-store-defines)
- [Testing](#testing)

<a name="introduction"></a>
## Introduction

Feature flags let you ship code before everyone sees it. You can turn a new API on for staff first, then for one customer in a hundred, then for everyone, without a deploy at each step.

A feature in Laravel Omega is a function. The function decides the feature's first value for a user, a team, or the whole application. Laravel Omega stores that value, so the user keeps the same answer on every later request until you change it:

```rust
use laravel::feature::flag;
use laravel::lottery::Lottery;

#[flag]
pub fn new_api(user: &User) -> bool {
    user.is_staff || Lottery::odds(1, 100).draw()
}
```

```rust
if user.features().active(new_api).await? {
    // ...
}
```

<a name="defining-features"></a>
## Defining features

Mark a function with `#[flag]`. Put your features where you like, such as `src/features.rs`. Laravel Omega finds every feature in your application without registration.

The function takes the scope it decides for, usually your user type, and returns whether the feature is active:

```rust
// src/features.rs
use laravel::feature::flag;
use laravel::lottery::Lottery;

/// Staff get the new API, then one customer in a hundred.
#[flag]
pub fn new_api(user: &User) -> bool {
    user.is_staff || Lottery::odds(1, 100).draw()
}
```

`#[flag]` turns the function into a unit struct of the same name. You pass that struct when you check the feature, so a misspelled feature doesn't compile. You can't call the function yourself.

Wherever you import a feature, its struct takes the name, so a local variable can't use it. `let new_checkout = user.features().active(new_checkout).await?` fails with E0308, because Rust reads `new_checkout` after `let` as the unit struct, not a new variable. To keep the names free, import the module and name features through it:

```rust
use crate::features;

let new_checkout = user.features().active(features::new_checkout).await?;
```

The function runs once for each user, on that user's first check. Later checks read the stored value. [`Lottery::odds(wins, out_of).draw()`](lottery.md) returns `true` with odds of `wins` in `out_of`, so a lottery rollout gives each user one draw and remembers the result.

<a name="stored-names"></a>
### Stored names

The store keeps each value under the feature's name, which is the function's name, such as `new_api`. To choose another name, pass `name`:

```rust
#[flag(name = "purchase-button")]
pub fn purchase_button(_user: &User) -> Option<ButtonColor> {
    Some(ButtonColor::SeafoamGreen)
}
```

A feature's stored values belong to its name, so renaming the function orphans them. Pass the old name with `name` when you rename a function. Two features with the same name stop the application from booting.

<a name="asynchronous-features"></a>
### Asynchronous features

A feature can be async and return a `laravel::Result`. When the function fails, the check fails with its error, and nothing is stored. The next check runs the function again.

<a name="services-and-config"></a>
### Services and config

After the scope, the function can take `Inject<T>` [services](container.md#in-handlers) and `Section<T>` [config sections](configuration.md#your-own-config-sections), in any order:

```rust
use laravel::container::Inject;

#[flag]
pub async fn billing_v2(team: &Team, plans: Inject<Plans>) -> laravel::Result<bool> {
    plans.is_enterprise(team).await
}
```

Laravel Omega resolves them only when the function runs, on a scope's first check. A check that reads a stored value doesn't resolve them, so a stored value stays the same when the config changes. When Laravel Omega can't resolve a service, the check fails with an error that names the feature.

An [application-wide feature](#application-wide-features) has no scope, so it takes only services and config sections. Its function runs once for the whole application, so config suits a value that should stay fixed after that first decision, such as the search engine the application starts with:

```rust
use laravel::config::Section;

#[flag]
pub fn search_engine(search: Section<Search>) -> Option<SearchEngine> {
    Some(search.default_engine)
}
```

The first check stores the configured engine, as a [rich value](#rich-values). A later change to `default_engine` doesn't change the stored value, so the application stays on one engine until you change the feature, for example with `feature::activate_with`. To follow the config on every check instead, read it in a [before hook](#before-hooks).

<a name="checking-features"></a>
## Checking features

A scope is what a feature is checked for, such as a user or a team. The type that the function borrows is the feature's scope type. You check a feature on a value of that type, through its `features` method, which returns a `Features<'_, S>` for the scope type `S`. The prelude imports `HasFeatures`, which provides `features`.

<a name="users"></a>
### Users

Your user type has features with no setup, because every [`Authenticatable`](authentication.md#your-user-type) type implements `HasFeatures`. To check a feature in a handler, take the logged-in user as an `Authenticated<User>` argument:

```rust
use laravel::auth::Authenticated;

pub async fn index(user: Authenticated<User>) -> laravel::Result<Response> {
    if user.features().active(new_api).await? {
        return servers::v2::index().await;
    }

    servers::v1::index().await
}
```

On a page that guests can also see, take `Auth<User>` and call `user`, which returns `None` for a guest. [Guests](#guests) shows how to check features then.

`value` returns the feature's value, which is the `bool` or the [rich value](#rich-values) the function returns:

```rust
let color: Option<ButtonColor> = user.features().value(purchase_button).await?;
```

Each feature checks one scope type. `team.features().active(new_api)` doesn't compile when `new_api` takes a `&User`.

The store files a user's values under the type's name and the user's ID, as `User|42`. Renaming your user type changes the key and orphans every stored value of the type.

Within one request, every check of a feature for one user sees the same stored value. The first check reads the store, and later checks reuse what it read. A command, a job, and each [`Application::scope`](context.md#working-outside-a-request) work the same way. The next request reads the store again, so it sees changes made by other requests.

<a name="teams-and-other-scopes"></a>
### Teams and other scopes

To check features for another type, such as a team, implement `HasFeatures` for it. `feature_key` returns the key that the store files the scope's values under:

```rust
use laravel::feature::{HasFeatures, ScopeKey};

impl HasFeatures for Team {
    fn feature_key(&self) -> ScopeKey {
        ScopeKey::new("Team", self.id)
    }
}
```

`ScopeKey::new("Team", 42)` is `Team|42`. Use a short kind that never changes, because a new key orphans every stored value of the type.

Then check team features on a team:

```rust
if team.features().active(billing_v2).await? {
    // ...
}
```

To check a feature for the logged-in user's team, find the team in your handler, then call `features` on it.

<a name="guests"></a>
### Guests

A feature whose function takes `&User` is inactive for guests. The function doesn't run, and nothing is stored.

To decide for guests too, take `Option<&User>`. The function then runs with `None` for a guest:

```rust
#[flag]
pub fn holiday_banner(user: Option<&User>) -> bool {
    user.is_none_or(|user| !user.is_staff)
}
```

Every guest shares one stored value. To check a feature when there's no user, call `feature::guest::<User>()`, which checks and changes features for guests:

```rust
use laravel::auth::Auth;
use laravel::feature;

pub async fn home(auth: Auth<User>) -> laravel::Result<Response> {
    let user = auth.user().await?;
    let features = match &user {
        Some(user) => user.features(),
        None => feature::guest::<User>(),
    };

    if features.active(holiday_banner).await? {
        // ...
    }
    // ...
}
```

<a name="application-wide-features"></a>
### Application-wide features

A function without a scope parameter decides one value for the whole application. Its scope type is `()`:

```rust
#[flag]
pub fn maintenance_banner() -> bool {
    false
}
```

Check and change application-wide features with the functions in `laravel::feature`:

```rust
if feature::active(maintenance_banner).await? {
    // ...
}
```

These functions take only application-wide features. `feature::active(new_api)` doesn't compile when `new_api` takes a `&User`, and the compiler tells you to call `user.features().active(new_api)`.

The scope of an application-wide feature is `()`, so `().features()` returns its `Features` too. `().features().active(maintenance_banner)` does the same as `feature::active(maintenance_banner)`.

<a name="rich-values"></a>
## Rich values

A feature can carry a value, such as which button color a user sees. Return `Option<T>`, where `Some` is active with a value and `None` is inactive:

```rust
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ButtonColor {
    BlueSapphire,
    SeafoamGreen,
    TartOrange,
}

#[flag(name = "purchase-button")]
pub fn purchase_button(_user: &User) -> Option<ButtonColor> {
    Some(ButtonColor::SeafoamGreen)
}
```

```rust
match user.features().value(purchase_button).await? {
    Some(color) => { /* ... */ }
    None => { /* ... */ }
}
```

The store keeps values as JSON. `T` implements `Serialize`, `Deserialize`, and `Clone`, and `None` is stored as `false`. When a stored value no longer fits the type, for example because you removed an enum variant, Laravel Omega runs the function again, replaces the stored value, and logs a warning.

<a name="before-hooks"></a>
## Before hooks

A before hook runs on every check, before Laravel Omega reads the stored value. Use it to override stored values without changing them, for example to pause a rollout. Name the hook with `before`:

```rust
#[flag(before = new_checkout_paused)]
pub fn new_checkout(_user: &User) -> bool {
    Lottery::odds(1, 10).draw()
}

fn new_checkout_paused(user: &User) -> Option<bool> {
    laravel::config().section::<Flags>().checkout_paused.then_some(user.is_staff)
}
```

The hook takes the feature's scope parameter, such as `&User` or `Option<&User>`, and returns an `Option` of the feature's value. It can't take services or config sections, so it reads config with `laravel::config()`. `Some` is the value for this check, and the store keeps what it had. `None` lets the stored value decide. In the example, while `checkout_paused` is set, only staff see the new checkout. When it's unset, every user gets their stored value back.

The hook is a plain function, not async, because it runs on every check. It doesn't run for guests when the feature takes `&User`.

The hook of an [application-wide feature](#application-wide-features) takes no parameters. Because it runs on every check, it lets the feature follow the config. This feature is active while `read_only` is set, and the stored value decides when it isn't:

```rust
#[flag(before = read_only_from_config)]
pub fn read_only_mode() -> bool {
    false
}

fn read_only_from_config() -> Option<bool> {
    laravel::config().section::<Flags>().read_only.then_some(true)
}
```

<a name="updating-values"></a>
## Updating values

These methods change a scope's stored value:

```rust
user.features().activate(new_api).await?;
user.features().activate_with(purchase_button, ButtonColor::TartOrange).await?;
user.features().deactivate(new_api).await?;
user.features().forget(purchase_button).await?;
```

- `activate` stores `true`. It works only for features that return `bool`.
- `activate_with` stores `Some(value)`. It works only for features that return `Option<T>`.
- `deactivate` stores `false` or `None`.
- `forget` deletes the stored value, so the next check runs the function again.

The rest of the request sees the new value. For application-wide features, call the functions of the same names, as in `feature::deactivate(maintenance_banner).await?`. On `feature::guest::<User>()`, these methods change the value that every guest shares. They return an error when the feature doesn't run for guests.

<a name="every-scope-at-once"></a>
### Every scope at once

`feature::everyone()` changes every stored value of a feature:

```rust
feature::everyone().activate(new_api).await?;
feature::everyone().activate_with(purchase_button, ButtonColor::BlueSapphire).await?;
feature::everyone().deactivate(new_api).await?;
feature::everyone().forget(new_api).await?;
```

`activate`, `activate_with`, and `deactivate` change only the values already stored. A user who hasn't been checked yet still gets the function's value on their first check. When a rollout is final, change the function too, or `forget` the feature after you change it.

`forget` deletes every stored value of the feature, so every scope runs the function again on its next check.

<a name="purging-features"></a>
### Purging features

The `feature:purge` command deletes stored values by name, for example after you remove a feature from your code:

```shell
cargo run -- feature:purge new_api purchase-button
```

A name that your application doesn't define and that has no stored values, such as a typo, gets a warning, and the command purges the other names. When a defined name differs from it only by `-` or `_`, such as `purchase-button` for `purchase_button`, the warning suggests the defined name.

Without names, it purges every stored feature. `--except` keeps a feature, and you can repeat it. `--except-defined` keeps every feature your application still defines, so it purges only the features you removed:

```shell
cargo run -- feature:purge
cargo run -- feature:purge --except new_api --except purchase-button
cargo run -- feature:purge --except-defined
```

<a name="flags-by-name"></a>
## Flags by name

An admin page or API receives a flag's name as text, so it can't pass the `#[flag]` struct. `feature::find` returns the flag with that stored name as an `AnyFlag`, or `None` when your application doesn't define one. Every method that takes a feature also takes an `AnyFlag`:

```rust
use laravel::OrAbort;
use laravel::feature;
use laravel::http::NoContent;
use laravel::routing::Bound;
use laravel::validation::Valid;

pub async fn update(Bound(user): Bound<User>, Valid(input): Valid<UpdateFlag>) -> laravel::Result<NoContent> {
    let flag = feature::find(&input.name).or_abort(404)?;

    match input.value {
        Some(value) => user.features().activate_with(flag, value).await?,
        None => user.features().deactivate(flag).await?,
    }

    Ok(NoContent)
}
```

With an `AnyFlag`, values are JSON. `value` returns the flag's value as a `serde_json::Value`, which is `false` when the flag is inactive. `activate_with` takes a `serde_json::Value` and decodes it into the flag's value type before it stores anything. For the same flag, the `#[flag]` struct takes the typed value, and the `AnyFlag` takes JSON:

```rust
user.features().activate_with(purchase_button, ButtonColor::SeafoamGreen).await?;

let flag = feature::find("purchase-button").or_abort(404)?;
user.features().activate_with(flag, json!("seafoam-green")).await?;
```

The JSON must be what the value type serializes to. `ButtonColor` uses `#[serde(rename_all = "kebab-case")]`, so `"seafoam-green"` fits, and `"purple"` fails with serde's ``unknown variant `purple` `` message.

`find` can't return the `#[flag]` struct itself. Each flag is its own type, and the name arrives only when the application runs. When a page edits a known set of flags, deserialize the input into an enum of your own instead. Each arm then passes the struct with a typed value. A bad name or value fails the request when the extractor reads the input:

```rust
#[derive(Deserialize)]
#[serde(tag = "name", content = "value", rename_all = "kebab-case")]
enum FlagUpdate {
    NewApi(bool),
    PurchaseButton(Option<ButtonColor>),
}

match input {
    FlagUpdate::NewApi(true) => user.features().activate(new_api).await?,
    FlagUpdate::NewApi(false) => user.features().deactivate(new_api).await?,
    FlagUpdate::PurchaseButton(Some(color)) => user.features().activate_with(purchase_button, color).await?,
    FlagUpdate::PurchaseButton(None) => user.features().deactivate(purchase_button).await?,
}
```

`feature::defined()` lists every flag your application defines, sorted by stored name. `name` returns the stored name, `is_rich` returns whether the flag has a rich value, and `is_for::<User>()` returns whether the flag is checked for users:

```rust
let user_flags: Vec<&str> = feature::defined()
    .filter(|flag| flag.is_for::<User>())
    .map(|flag| flag.name())
    .collect();
```

Generic code can take a `Features<'_, S>` for any scope type. This helper applies an admin's action to whichever scope a form chose:

```rust
use laravel::feature::{self, AnyFlag, Features, HasFeatures};
use serde_json::Value;

async fn apply<S: HasFeatures>(
    features: Features<'_, S>,
    flag: AnyFlag,
    action: FlagAction,
    value: Value,
) -> laravel::Result<()> {
    match action {
        FlagAction::Activate => features.activate(flag).await,
        FlagAction::ActivateWith => features.activate_with(flag, value).await,
        FlagAction::Deactivate => features.deactivate(flag).await,
        FlagAction::Forget => features.forget(flag).await,
    }
}

match target {
    Target::Application => apply(().features(), flag, action, value).await?,
    Target::Guests => apply(feature::guest::<User>(), flag, action, value).await?,
    Target::User(user) => apply(user.features(), flag, action, value).await?,
}
```

`feature::everyone()` returns an `Everyone`, not a `Features`, so call its methods directly.

The compiler can't check an `AnyFlag`, so these mistakes fail when the method runs, and nothing is stored:

| Mistake | Error |
| --- | --- |
| The value doesn't fit the flag's value type, or is `false` for `activate_with` | `422`, naming the flag |
| The flag has another scope type, such as a team flag on `user.features()`, or a user flag in `feature::activate` | `500`, naming the flag and both scope types |
| `activate` on a rich flag, or `activate_with` on a `bool` flag | `500`, naming the flag and the method to call |

<a name="eager-loading"></a>
## Eager loading

A page that lists many teams and checks a feature for each would query the store once per team. `feature::load` reads every team's value in one query, and runs the function for teams without one:

```rust
feature::load(billing_v2, &teams).await?;

for team in &teams {
    let billing = team.features().active(billing_v2).await?;
    // ...
}
```

Later checks in the request use the loaded values. `load` skips scopes the request has already checked, so it never changes an answer the request has seen.

<a name="sharing-features-with-pages"></a>
## Sharing features with pages

`all` returns the value of every feature of the scope's type, as a JSON object keyed by stored name. Inactive features are `false`, and rich values are their JSON:

```json
{ "new_api": true, "purchase-button": "seafoam-green", "holiday_banner": false }
```

With [Inertia](inertia.md), share it from your middleware's [`share`](inertia.md#shared-data), so every page receives it. Find the user with [`request.user()`](authentication.md#retrieving-the-logged-in-user), and use `feature::guest` for a guest:

```rust
use laravel::feature;

async fn share(&self, request: &Request) -> laravel::Result<Props> {
    let user: Option<User> = request.user().await?;
    let features = match &user {
        Some(user) => user.features().all().await?,
        None => feature::guest::<User>().all().await?,
    };

    Ok(props! {
        features => features,
    })
}
```

For [templates](templates.md), add the `ShareFeatures` middleware to the `web` group:

```rust
// src/app.rs
use laravel::feature::ShareFeatures;

.with_middleware(|middleware, _| {
    middleware.web(|web| {
        web.append(ShareFeatures::<User>::new());
    });
})
```

Templates then check features with `feature(name)`, which takes the stored name and returns the value that `all` lists:

```jinja
{% if feature("new_api") %}
    <a href="/api/docs">Try the new API</a>
{% endif %}

{% if feature("purchase-button") == "tart-orange" %}
    <button class="bg-orange-500">Buy now</button>
{% endif %}
```

`ShareFeatures` finds the user with `request.user()` and loads every feature whose scope is `User`, plus every application-wide feature. For a guest, a feature that takes `Option<&User>` has its guest value, and a feature that takes `&User` is `false`. Every request through the middleware loads all of these features with one store query, whether or not its view checks them.

An Inertia `share` that calls both `user.features().all()` and `feature::all()` makes one store read for each. When you append `ShareFeatures` to the `web` group before the Inertia middleware, those calls reuse the values it loaded.

A name your application doesn't define fails the render. So does `feature(..)` in a view whose request didn't pass through `ShareFeatures`. When an unknown name differs from a defined one only by `-` or `_`, such as `holiday-banner` for `holiday_banner`, the error suggests the defined name.

`feature::all()` returns the application-wide features. A hidden link doesn't protect anything, so the handler behind it still checks the feature, or its route uses [`EnsureFeatureIsActive`](#middleware).

<a name="middleware"></a>
## Middleware

`EnsureFeatureIsActive` is route middleware that responds `400 Bad Request` unless a feature is active:

```rust
use laravel::feature::EnsureFeatureIsActive;

route.get("/api/servers", servers::index).middleware(EnsureFeatureIsActive::new(new_api));
```

For a user feature, the middleware checks the request's user. A feature that takes `&User` is inactive for guests, so guests get the `400`. A feature that takes `Option<&User>` runs for guests with `None`. An application-wide feature needs no user.

Add the middleware once for each feature a route needs. In debug mode, the response names the inactive feature.

To respond some other way, pass a handler to `otherwise`. It runs instead of the route's handler when the feature is inactive. Like a route handler, it can take `Request`, `Inject<T>` services, and other extractors:

```rust
use laravel::container::Inject;
use laravel::feature::EnsureFeatureIsActive;
use laravel::http::{Redirect, Request};

route
    .get("/servers", servers::index)
    .middleware(EnsureFeatureIsActive::new(new_api).otherwise(async || Redirect::to("/upgrade")));

route
    .get("/billing", billing::index)
    .middleware(EnsureFeatureIsActive::new(billing_v2_preview).otherwise(upgrade));

async fn upgrade(plans: Inject<Plans>, request: Request) -> Redirect {
    Redirect::to(plans.upgrade_url(request.path()))
}
```

Each route picks its own response, so an API route can keep the `400` while a page redirects.

`EnsureFeatureIsActive` can't find a team or another scope in the request, so features of those types don't compile with it. For them, write your own [middleware](middleware.md) that finds the scope and calls `scope.features().active(..)`.

<a name="storage"></a>
## Storage

These environment variables choose where values are stored:

| Variable | Default | Meaning |
| --- | --- | --- |
| `FEATURE_STORE` | `database` | `database`, `memory`, or the name of a [custom store](#custom-stores) |
| `DB_FEATURE_CONNECTION` | the default connection | The `database` store's connection |
| `DB_FEATURE_TABLE` | `features` | The `database` store's table |

The `database` store keeps values in a table, so every server shares one value per user and values survive deploys. Without a database driver feature, the default is `memory`.

The `memory` store keeps values in the application's memory. Each process has its own values, and a restart loses them, so use it for tests and local work.

When two requests check a feature for the same user for the first time at once, both run the function, but only the first value is stored. Both requests return the stored value.

<a name="the-features-table"></a>
### The features table

The `database` store needs a table, and Laravel Omega doesn't create it for you. Create it in a [migration](migrations.md). If you changed `DB_FEATURE_TABLE`, use your table name:

```rust
// database/migrations/2026_01_01_000000_create_features_table.rs
use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("features", |table| {
            table.id();
            table.string("name");
            table.string("scope");
            table.text("value");
            table.timestamps();
            table.unique(["name", "scope"]);
        })
        .await
}
```

Each row holds one feature's value for one scope. The unique index on `name` and `scope` is what makes concurrent first checks agree on one value.

The application boots without the table. The first feature check fails with the database's error, which names the table.

<a name="custom-stores"></a>
### Custom stores

To keep values somewhere else, such as Redis, implement the `laravel::feature::FeatureStore` trait. Each value is a feature's JSON, as text, for one scope. Laravel Omega encodes and decodes the values, so your store keeps the text and returns it unchanged.

| Method | Contract |
| --- | --- |
| `get_many(features, scopes)` | Return the stored value of each feature for each scope, in one read. Leave out the pairs without a value. A single check reads one pair. `Features::all` reads every feature of one scope, `ShareFeatures` reads the user's features and the application-wide ones together, and `feature::load` reads one feature for many scopes. Each makes one read. |
| `add(feature, scope, value)` | Store the value only if the scope has none, atomically, and return the value the scope already had, or `None` if this value was stored. When two requests check a feature for a user for the first time at once, both call `add`, and both use the value the first one stored. Insert and read in one operation, so another request's value can't arrive between the two. |
| `set(feature, scope, value)` | Store the value, replacing any value the scope had. |
| `update_all(feature, value)` | Replace the value of every scope that has one. Leave scopes without a value as they are. |
| `forget(feature, scope)` | Delete the scope's value, if it has one. |
| `purge(features)` | Delete every value of these features. The list is never empty. |
| `stored_names()` | Return the names of the features with a stored value, in any order. |

Every method is asynchronous and returns a `laravel::Result`. Stores must be `Send + Sync + 'static`.

This store keeps each feature's values in a Redis hash, with the [Redis](redis.md) connection. Lua scripts make `add` and `forget` atomic:

```rust
use laravel::feature::{FeatureStore, ScopeKey, StoredValues};
use laravel::redis::{self, Commands};

/// Each feature's values in a Redis hash, `features:{name}`, keyed by scope. The `features` set
/// holds the names of the features with values.
pub struct RedisFeatureStore;

fn hash(feature: &str) -> String {
    format!("features:{feature}")
}

impl FeatureStore for RedisFeatureStore {
    async fn get_many(&self, features: &[&str], scopes: &[ScopeKey]) -> laravel::Result<StoredValues> {
        let pairs: Vec<(&str, &ScopeKey)> = features
            .iter()
            .flat_map(|feature| scopes.iter().map(move |scope| (*feature, scope)))
            .collect();
        let values: Vec<Option<String>> = redis::default_connection()?
            .pipeline(|pipe| {
                for (feature, scope) in &pairs {
                    pipe.hget(hash(feature), scope.as_str());
                }
            })
            .await?;

        Ok(pairs
            .into_iter()
            .zip(values)
            .filter_map(|((feature, scope), value)| Some(((feature.to_owned(), scope.clone()), value?)))
            .collect())
    }

    async fn add(&self, feature: &str, scope: &ScopeKey, value: &str) -> laravel::Result<Option<String>> {
        let earlier = redis::default_connection()?
            .eval(r#"
                if redis.call("hsetnx", KEYS[1], ARGV[1], ARGV[2]) == 1 then
                    redis.call("sadd", KEYS[2], ARGV[3])
                    return false
                end

                return redis.call("hget", KEYS[1], ARGV[1])
            "#)
            .key(hash(feature))
            .key("features")
            .arg(scope.as_str())
            .arg(value)
            .arg(feature)
            .await?;

        Ok(earlier)
    }

    async fn set(&self, feature: &str, scope: &ScopeKey, value: &str) -> laravel::Result<()> {
        let () = redis::default_connection()?
            .transaction(|tx| {
                tx.hset(hash(feature), scope.as_str(), value).ignore();
                tx.sadd("features", feature).ignore();
            })
            .await?;

        Ok(())
    }

    async fn update_all(&self, feature: &str, value: &str) -> laravel::Result<()> {
        let () = redis::default_connection()?
            .eval(r#"
                for _, scope in ipairs(redis.call("hkeys", KEYS[1])) do
                    redis.call("hset", KEYS[1], scope, ARGV[1])
                end
            "#)
            .key(hash(feature))
            .arg(value)
            .await?;

        Ok(())
    }

    async fn forget(&self, feature: &str, scope: &ScopeKey) -> laravel::Result<()> {
        let () = redis::default_connection()?
            .eval(r#"
                redis.call("hdel", KEYS[1], ARGV[1])

                if redis.call("hlen", KEYS[1]) == 0 then
                    redis.call("srem", KEYS[2], ARGV[2])
                end
            "#)
            .key(hash(feature))
            .key("features")
            .arg(scope.as_str())
            .arg(feature)
            .await?;

        Ok(())
    }

    async fn purge(&self, features: &[&str]) -> laravel::Result<()> {
        let () = redis::default_connection()?
            .transaction(|tx| {
                for feature in features {
                    tx.del(hash(feature)).ignore();
                    tx.srem("features", *feature).ignore();
                }
            })
            .await?;

        Ok(())
    }

    async fn stored_names(&self) -> laravel::Result<Vec<String>> {
        Ok(redis::default_connection()?.smembers("features").await?.into_iter().collect())
    }
}
```

Register the store under a driver name with `with_features`, then select it with `FEATURE_STORE=redis`:

```rust
laravel::Application::configure()
    .with_features(|features, _| {
        features.extend("redis", |_app| async { Ok(RedisFeatureStore) });
    })
```

The factory receives the container, so it can resolve services and read config. It runs once, when the application boots, and an error stops the application from booting. Packages register stores the same way, with `app.features().extend(..)` in a service provider's `register`. A registration replaces an earlier one with the same name, including the built-in `memory` and `database` stores.

When `FEATURE_STORE` names a store that no one registered, the application doesn't start, and the error names the store.

<a name="flags-a-store-defines"></a>
### Flags a store defines

A store that wraps a feature flag service can define flags that your code doesn't. Implement `defined_for`, which returns the names of the flags the service defines for a scope:

```rust
impl FeatureStore for FlagServiceStore {
    async fn defined_for(&self, scope: &ScopeKey) -> laravel::Result<Vec<String>> {
        self.client.flag_names(scope.as_str()).await
    }

    // get_many, add, set, and the other methods...
}
```

These flags have no function, so you find them by name. `user.features().find(name)` returns an [`AnyFlag`](#flags-by-name) for a flag your code defines or for one the store defines for that user. `is_external()` returns `true` for a store-defined flag:

```rust
if let Some(flag) = user.features().find("new-onboarding").await? {
    let variant = user.features().value(flag).await?;
}
```

A store-defined flag's value is the JSON that `get_many` returns for it, and `false` when it returns none. Your application never decides a value for one, so the framework never calls `add` for it. `activate`, `activate_with`, `deactivate`, `forget`, and `everyone()` write to the store as usual.

`Features::all`, `feature::all`, and [`ShareFeatures`](#sharing-features-with-pages) list store-defined flags too, so templates read them with `feature("new-onboarding")`. When your code and the store define the same name, the name means your code's flag. `defined_for` returns an empty list by default, and the built-in stores don't override it.

<a name="testing"></a>
## Testing

Tests use the `memory` store, and each test gets a fresh application, so every test starts with no stored values and needs no features table.

`feature::fake` pins a feature's value for every scope, for the rest of the test:

```rust
use laravel::Application;
use laravel::feature;
use laravel::testing::MakesHttpRequests;

#[laravel::test]
async fn the_new_api_lists_servers(app: Application) {
    feature::fake(new_api, true);
    feature::fake(purchase_button, Some(ButtonColor::TartOrange));

    app.get("/api/servers").await.assert_ok();
}
```

`feature::fake_using` decides the value with a closure instead, so each user can get a different value. The closure takes what the feature's function takes, such as `&User`, and returns the feature's value:

```rust
feature::fake_using(new_api, |user| user.id == 1);
feature::fake_using(purchase_button, |user| user.is_staff.then_some(ButtonColor::BlueSapphire));
```

The closure runs on every check, and the framework stores nothing. Like the function, it doesn't run for guests when the feature takes `&User`, so the feature is inactive for them.

A feature that draws from a [`Lottery`](lottery.md#testing) resolves the same way in every test after `Lottery::always_win()` or `Lottery::always_lose()`.

`Lottery::fix` gives its results to every draw in the application, in the order the draws happen, not to one feature. `ShareFeatures` checks every user and application-wide feature on each request, so in an HTTP test, other features without a stored value can take the fixed results before the feature you test. When one feature's value matters, pin it with `feature::fake`.
