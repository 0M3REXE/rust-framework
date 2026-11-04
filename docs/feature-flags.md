# Feature flags

- [Introduction](#introduction)
- [Configuration](#storage)
    - [The features table](#the-features-table)
- [Defining features](#defining-features)
    - [Stored names](#stored-names)
    - [Services and config](#services-and-config)
- [Rich values](#rich-values)
- [Checking features](#checking-features)
    - [Users](#users)
    - [Teams and other scopes](#teams-and-other-scopes)
    - [Guests](#guests)
    - [Application-wide features](#application-wide-features)
    - [Middleware](#middleware)
    - [Sharing features with pages](#sharing-features-with-pages)
    - [Eager loading](#eager-loading)
- [Before hooks](#before-hooks)
- [Updating values](#updating-values)
    - [Every scope at once](#every-scope-at-once)
    - [Purging features](#purging-features)
- [Flags by name](#flags-by-name)
- [Custom stores](#custom-stores)
- [Testing](#testing)

<a name="introduction"></a>
## Introduction

Feature flags let you ship code before everyone sees it. You may turn a new API on for your staff first, then for one customer in a hundred, then for everyone, without a deploy at each step.

A feature in Laravel Rust is a function. The function decides the feature's first value for a user, a team, or the whole application. Laravel Rust stores that value, so the user gets the same answer on every later request until you change it.

<a name="storage"></a>
## Configuration

Laravel Rust stores feature values in your database by default, so every server agrees on each user's value, and values survive deploys. These environment variables choose where values go:

| Variable | Default | Meaning |
| --- | --- | --- |
| `FEATURE_STORE` | `database` | `database`, `memory`, or the name of a [custom store](#custom-stores) |
| `DB_FEATURE_CONNECTION` | the default connection | The `database` store's connection |
| `DB_FEATURE_TABLE` | `features` | The `database` store's table |

The `memory` store keeps values in each process's memory, and loses them on restart. It suits local work and tests, and it's the default when your application has no database driver.

<a name="the-features-table"></a>
### The features table

The `database` store needs a table, and Laravel Rust doesn't create it for you. Create it in a [migration](migrations.md):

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

Keep the unique index on `name` and `scope`. It makes two requests that check a feature at once agree on one value.

<a name="defining-features"></a>
## Defining features

Mark a function with `#[flag]`. You may put your features wherever you like, such as `src/features.rs`, and Laravel Rust finds them without registration. The function takes the scope it decides for, usually your user type, and returns whether the feature is active:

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

The function runs once for each user, on that user's first check, and Laravel Rust stores what it returns. Later checks read the stored value, so a [lottery](lottery.md) rollout gives each user one draw and remembers the result.

`#[flag]` turns the function into a unit struct of the same name. You pass that struct when you check the feature, so a misspelled feature doesn't compile. A function may also be async, and return a `laravel::Result`. When it fails, the check fails with its error, nothing is stored, and the next check runs it again.

> [!NOTE]
> The feature's struct takes its name wherever you import it, so `let new_api = user.features().active(new_api).await?` doesn't compile: Rust reads the `new_api` after `let` as the struct. Import the module instead, and write `features::new_api`.

<a name="stored-names"></a>
### Stored names

The store keeps each value under the feature's name, which is the function's name, such as `new_api`. A feature's stored values belong to that name, so renaming the function loses them. When you rename a function, pass its old name with `name`:

```rust
use laravel::feature::flag;

#[flag(name = "new_api")]
pub fn new_servers_api(user: &User) -> bool {
    user.is_staff
}
```

<a name="services-and-config"></a>
<a name="asynchronous-features"></a>
### Services and config

After the scope, the function may take `Inject<T>` [services](container.md#in-handlers) and `Section<T>` [config sections](configuration.md#your-own-config-sections), in any order. Say your application has a `Plans` service that knows each team's plan:

```rust
use laravel::container::Inject;
use laravel::feature::flag;

#[flag]
pub async fn billing_v2(team: &Team, plans: Inject<Plans>) -> laravel::Result<bool> {
    plans.is_enterprise(team).await
}
```

Laravel Rust resolves them only when the function runs, on a scope's first check. A stored value stays the same when the config changes. To follow the config on every check, read it in a [before hook](#before-hooks).

<a name="rich-values"></a>
## Rich values

A feature may carry a value, such as which button color a user sees in an experiment. Return `Option<T>`, where `Some` is active with a value and `None` is inactive. The value's type implements `Serialize`, `Deserialize`, and `Clone`:

```rust
use laravel::feature::flag;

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

The store keeps values as JSON. When a stored value no longer fits the type, such as after you remove an enum variant, Laravel Rust runs the function again and stores the new value.

<a name="checking-features"></a>
## Checking features

A scope is what a feature is checked for, such as a user or a team. You check a feature on a scope through its `features` method, which the prelude's `HasFeatures` trait provides.

<a name="users"></a>
### Users

Your user type has features with no setup. To check a feature in a handler, take the logged-in user as an `Authenticated<User>` argument, and call `active`:

```rust
use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::features;

pub async fn index(user: Authenticated<User>) -> laravel::Result<Response> {
    if user.features().active(features::new_api).await? {
        return servers::v2::index().await;
    }

    servers::v1::index().await
}
```

`value` returns the feature's value, which is the `bool` or the [rich value](#rich-values) the function returns:

```rust
match user.features().value(features::purchase_button).await? {
    Some(color) => {
        // Show the button in this color...
    }
    None => {
        // Don't show the button...
    }
}
```

Each feature checks one scope type, so checking a user feature on a team doesn't compile. Within one request, every check of a feature for one user sees the same value. The next request reads the store again.

<a name="teams-and-other-scopes"></a>
### Teams and other scopes

To check features for another type, such as a team, implement `HasFeatures` for it. `feature_key` returns the key the store files the scope's values under:

```rust
use laravel::feature::{HasFeatures, ScopeKey};

pub struct Team {
    pub id: i64,
}

impl HasFeatures for Team {
    fn feature_key(&self) -> ScopeKey {
        ScopeKey::new("Team", self.id)
    }
}
```

Use a short kind that never changes, such as `"Team"`, because a new key loses every stored value of the type. Then check team features on a team:

```rust
if team.features().active(features::billing_v2).await? {
    // ...
}
```

<a name="guests"></a>
### Guests

A feature whose function takes `&User` is inactive for guests, and its function doesn't run. To decide for guests too, take `Option<&User>`. The function then runs with `None` for a guest, and every guest shares one stored value:

```rust
use laravel::feature::flag;

#[flag]
pub fn holiday_banner(user: Option<&User>) -> bool {
    user.is_none_or(|user| !user.is_staff)
}
```

On a page that guests may also see, take `Auth<User>`. For a guest, check features with `feature::guest::<User>()`:

```rust
use laravel::auth::Auth;
use laravel::feature;
use laravel::prelude::*;

use crate::features;

pub async fn home(auth: Auth<User>) -> laravel::Result<Response> {
    let user = auth.user().await?;

    let features = match &user {
        Some(user) => user.features(),
        None => feature::guest::<User>(),
    };

    if features.active(features::holiday_banner).await? {
        // Show the banner...
    }

    Ok(view("home", ()).into_response())
}
```

<a name="application-wide-features"></a>
### Application-wide features

A function without a scope decides one value for the whole application:

```rust
use laravel::feature::flag;

#[flag]
pub fn maintenance_banner() -> bool {
    false
}
```

Check and change application-wide features with the functions in `laravel::feature`:

```rust
use laravel::feature;

if feature::active(features::maintenance_banner).await? {
    // ...
}
```

<a name="middleware"></a>
### Middleware

To keep a route away from users without a feature, add the `EnsureFeatureIsActive` middleware in your route file. It responds with `400 Bad Request` when the request's user doesn't have the feature:

```rust
use laravel::feature::EnsureFeatureIsActive;
use laravel::prelude::*;

use crate::features;

pub fn routes(route: &mut Router) {
    route.get("/api/servers", servers::index).middleware(EnsureFeatureIsActive::new(features::new_api));
}
```

To respond some other way, pass a handler to `otherwise`. It runs instead of the route's handler:

```rust
route
    .get("/servers", servers::index)
    .middleware(EnsureFeatureIsActive::new(features::new_api).otherwise(async || Redirect::to("/upgrade")));
```

The middleware checks user features and application-wide features. For a team feature, write your own [middleware](middleware.md) that finds the team and calls `team.features().active(..)`.

<a name="sharing-features-with-pages"></a>
### Sharing features with pages

`all` returns the value of every feature of the scope's type, as a JSON object keyed by stored name. Inactive features are `false`, and rich values are their JSON:

```json
{ "new_api": true, "purchase-button": "seafoam-green", "holiday_banner": false }
```

With [Inertia](inertia.md), share it from your middleware's [`share`](inertia.md#shared-data) method, so every page receives it:

```rust
use laravel::feature;
use laravel::inertia::props;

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

For [templates](templates.md), add the `ShareFeatures` middleware to the `web` group in `src/app.rs`:

```rust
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

`ShareFeatures` loads the user's features and the application-wide features in one store query. A name your application doesn't define fails the render.

> [!WARNING]
> Hiding a link doesn't protect the page behind it. Check the feature in that page's handler too, or give its route [`EnsureFeatureIsActive`](#middleware).

<a name="eager-loading"></a>
### Eager loading

A page that lists many teams and checks a feature for each would query the store once per team. `feature::load` reads every team's value in one query first:

```rust
use laravel::feature;

feature::load(features::billing_v2, &teams).await?;

for team in &teams {
    let billing = team.features().active(features::billing_v2).await?;

    // ...
}
```

<a name="before-hooks"></a>
## Before hooks

A before hook runs on every check, before Laravel Rust reads the stored value. Use it to override stored values without changing them, such as to pause a rollout. Say your application has a `Flags` [config section](configuration.md#your-own-config-sections) with a `checkout_paused` field read from `CHECKOUT_PAUSED`. While it's set, only staff see the new checkout:

```rust
use laravel::feature::flag;
use laravel::lottery::Lottery;

#[flag(before = new_checkout_paused)]
pub fn new_checkout(_user: &User) -> bool {
    Lottery::odds(1, 10).draw()
}

fn new_checkout_paused(user: &User) -> Option<bool> {
    laravel::config().section::<Flags>().checkout_paused.then_some(user.is_staff)
}
```

The hook takes the feature's scope and returns an `Option` of the feature's value. `Some` is the value for this check, and the store keeps what it had. `None` lets the stored value decide, so once `checkout_paused` is unset, every user gets their stored value back. The hook is a plain function, not async, because it runs on every check.

<a name="updating-values"></a>
## Updating values

These methods change a scope's stored value:

```rust
use crate::features;

user.features().activate(features::new_api).await?;
user.features().activate_with(features::purchase_button, ButtonColor::TartOrange).await?;
user.features().deactivate(features::new_api).await?;
user.features().forget(features::purchase_button).await?;
```

`activate` works for features that return `bool`, and `activate_with` for features that return `Option<T>`. `forget` deletes the stored value, so the next check runs the function again. For application-wide features, call the functions of the same names, as in `feature::deactivate(features::maintenance_banner).await?`.

<a name="every-scope-at-once"></a>
### Every scope at once

`feature::everyone()` changes every stored value of a feature:

```rust
use laravel::feature;

feature::everyone().activate(features::new_api).await?;

feature::everyone().forget(features::new_api).await?;
```

`activate`, `activate_with`, and `deactivate` change only the values already stored. A user who hasn't been checked yet still gets the function's value on their first check. When a rollout is final, change the function too.

<a name="purging-features"></a>
### Purging features

When you remove a feature from your code, its values stay in the store. The `feature:purge` command deletes them by name:

```shell
cargo run -- feature:purge new_api purchase-button
```

Without names, it purges every stored feature. `--except-defined` keeps every feature your application still defines, so it purges only the ones you removed:

```shell
cargo run -- feature:purge --except-defined
```

<a name="flags-by-name"></a>
## Flags by name

An admin page or API receives a flag's name as text, so it can't pass the `#[flag]` struct. `feature::find` returns the flag with that stored name as an `AnyFlag`, or `None` when your application doesn't define one. Every method that takes a feature also takes an `AnyFlag`, with values as JSON. This admin handler sets a flag for a user, so put its route behind your admin [authorization](authorization.md):

```rust
use laravel::feature;
use laravel::http::NoContent;
use laravel::prelude::*;
use laravel::routing::Bound;
use laravel::validation::{Valid, Validate};

#[derive(Deserialize, Validate)]
#[validate(public)]
pub struct UpdateFlag {
    #[validate(required)]
    name: String,
    value: Option<serde_json::Value>,
}

pub async fn update(Bound(user): Bound<User>, Valid(input): Valid<UpdateFlag>) -> laravel::Result<NoContent> {
    let flag = feature::find(&input.name).or_abort(404)?;

    match input.value {
        Some(value) => user.features().activate_with(flag, value).await?,
        None => user.features().deactivate(flag).await?,
    }

    Ok(NoContent)
}
```

The JSON must be what the flag's value type serializes to, such as `"seafoam-green"` for `ButtonColor::SeafoamGreen`. A value that doesn't fit responds with a `422` that names the flag, and nothing is stored. `feature::defined()` lists every flag your application defines, for a page that shows them all.

<a name="custom-stores"></a>
<a name="flags-a-store-defines"></a>
## Custom stores

To keep values somewhere else, such as Redis, implement the `laravel::feature::FeatureStore` trait. Each value is a feature's JSON, as text, for one scope, so your store keeps the text and returns it unchanged:

```rust
use laravel::feature::{FeatureStore, ScopeKey, StoredValues};

pub struct RedisFeatureStore;

impl FeatureStore for RedisFeatureStore {
    async fn get_many(&self, features: &[&str], scopes: &[ScopeKey]) -> laravel::Result<StoredValues> {
        // Read every pair's value in one round trip...
    }

    async fn add(&self, feature: &str, scope: &ScopeKey, value: &str) -> laravel::Result<Option<String>> {
        // Store the value unless the scope has one, and return the earlier value...
    }

    async fn set(&self, feature: &str, scope: &ScopeKey, value: &str) -> laravel::Result<()> {
        // ...
    }

    async fn update_all(&self, feature: &str, value: &str) -> laravel::Result<()> {
        // ...
    }

    async fn forget(&self, feature: &str, scope: &ScopeKey) -> laravel::Result<()> {
        // ...
    }

    async fn purge(&self, features: &[&str]) -> laravel::Result<()> {
        // ...
    }

    async fn stored_names(&self) -> laravel::Result<Vec<String>> {
        // ...
    }
}
```

`add` must check and store in one atomic step, such as an insert that ignores a conflict on a unique key, so that two requests checking a feature at once agree on one value. `FeatureStore`'s Rustdoc describes each method. A store that wraps a feature flag service may also implement `defined_for`, to define flags your code doesn't. Find those flags with `user.features().find(name)`.

Register the store under a name with `with_features` in `src/app.rs`, then select it with `FEATURE_STORE=redis`:

```rust
Application::configure()
    .with_features(|features, _| {
        features.extend("redis", |_app| async { Ok(RedisFeatureStore) });
    })
```

A package registers its store the same way, with `app.features().extend(..)` in a [service provider](providers.md)'s `register` method.

<a name="testing"></a>
## Testing

Tests use the `memory` store, and each test gets its own application, so every test starts with no stored values and needs no features table.

`feature::fake` pins a feature's value for every scope, for the rest of the test:

```rust
use laravel::feature;
use laravel::testing::prelude::*;

use crate::features::{self, ButtonColor};

#[laravel::test]
async fn the_new_api_lists_servers(app: Application) {
    feature::fake(features::new_api, true);
    feature::fake(features::purchase_button, Some(ButtonColor::TartOrange));

    app.get("/api/servers").await.assert_ok();
}
```

`feature::fake_using` decides the value with a closure instead, so each user may get a different value. The closure takes what the feature's function takes, such as `&User`:

```rust
feature::fake_using(features::new_api, |user| user.id == 1);
```

To decide the draws in features that use a [lottery](lottery.md#testing), call `Lottery::always_win()` or `Lottery::always_lose()`. When one feature's value matters in an HTTP test, prefer `feature::fake`: `ShareFeatures` checks every feature on each request, so the draws of `Lottery::fix` may go to other features first.
