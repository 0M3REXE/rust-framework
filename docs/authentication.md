# Authentication

- [Introduction](#introduction)
- [Setting up](#setting-up)
    - [Your user type](#your-user-type)
    - [Your user provider](#your-user-provider)
    - [Registering the session guard](#registering-a-guard)
- [Logging users in](#logging-users-in)
    - [Attempting a login](#attempting-a-login)
    - [Handling a failed login yourself](#handling-a-failed-login-yourself)
    - [Logging in a user you already have](#logging-in-a-user-you-already-have)
    - [Remembering users](#remembering-users)
- [Retrieving the logged-in user](#retrieving-the-logged-in-user)
- [Protecting routes](#protecting-routes)
    - [Redirecting guests](#redirecting-guests)
    - [Pages for guests only](#pages-for-guests-only)
- [Authorization](#authorization)
    - [Sharing a check between handlers](#sharing-a-check-between-handlers)
- [Logging out](#logging-out)
    - [Logging out other devices](#logging-out-other-devices)
- [Authenticating requests without a session](#request-guards)
- [Passwords](#passwords)
    - [Password fields](#password-fields)
    - [Changing a password](#changing-a-password)
    - [Users without passwords](#users-without-passwords)
- [Resetting passwords](#resetting-passwords)
    - [Sending reset links](#sending-reset-links)
    - [Resetting the password](#resetting-the-password)
    - [Logging the user in after a reset](#logging-in-after-a-reset)
    - [Checking a link before showing the form](#checking-a-link)
    - [Where tokens are stored](#where-tokens-are-stored)
- [Testing](#testing)

<a name="introduction"></a>
## Introduction

Laravel Omega logs users in with the [session](session.md). Once a user logs in, the session remembers them, and every later request knows who they are. A remember cookie can keep them logged in after the session ends.

You decide where users live, and you implement two traits that tell Laravel Omega how to find them. The `Auth` extractor then logs users in and out, and the `Authenticate` middleware protects routes:

```rust
use laravel::auth::Auth;
use laravel::prelude::*;
use laravel::validation::Valid;

pub async fn login(auth: Auth<User>, Valid(form): Valid<Login>) -> laravel::Result<Redirect> {
    auth.attempt(&form.email, &form.password).remember(form.remember).await?;

    Ok(Redirect::intended(dashboard::show, ()))
}
```

Authentication needs a session, so it works on routes in the `web` group.

<a name="setting-up"></a>
## Setting up

<a name="your-user-type"></a>
### Your user type

Implement `Authenticatable` for your user type. It gives the user's ID, their password hash, and their remember token:

```rust
use laravel::auth::Authenticatable;
use laravel::db;
use laravel::hash::PasswordHash;

#[derive(Clone, db::FromRow)]
pub struct User {
    pub id: i64,
    pub name: String,
    pub email: String,
    pub password: Option<PasswordHash>,
    pub remember_token: Option<String>,
}

impl Authenticatable for User {
    type Id = i64;

    fn auth_id(&self) -> i64 {
        self.id
    }

    fn auth_password(&self) -> Option<&PasswordHash> {
        self.password.as_ref()
    }

    fn remember_token(&self) -> Option<&str> {
        self.remember_token.as_deref()
    }
}
```

The session and the remember cookie store the ID, so the ID type must implement `Serialize` and `Deserialize`, as numbers and strings do. [`PasswordHash`](hashing.md#storing-hashes) doesn't implement `Serialize`, so a JSON response can't include the hash by accident.

Your `users` table needs a nullable `password` column for the hash and a nullable `remember_token` column of at least 60 characters. Laravel Omega doesn't create the table. On PostgreSQL, a table for the `User` above looks like this:

```sql
CREATE TABLE users (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    name VARCHAR(255) NOT NULL,
    email VARCHAR(255) NOT NULL UNIQUE,
    password VARCHAR(255) NULL,
    remember_token VARCHAR(100) NULL
);
```

On SQLite, declare `id` as `INTEGER PRIMARY KEY AUTOINCREMENT`. On MySQL, declare it as `BIGINT AUTO_INCREMENT PRIMARY KEY`.

<a name="your-user-provider"></a>
### Your user provider

Next, implement `UserProvider` for a [service](container.md) that finds and updates your users, such as a `Users` repository:

```rust
use laravel::auth::UserProvider;
use laravel::db;
use laravel::hash::PasswordHash;

pub struct Users;

impl UserProvider for Users {
    type User = User;

    async fn find(&self, id: &i64) -> laravel::Result<Option<User>> {
        db::query!("SELECT * FROM users WHERE id = {id}").select_one_as().await
    }

    async fn find_for_login(&self, email: &str) -> laravel::Result<Option<User>> {
        db::query!("SELECT * FROM users WHERE email = {email}").select_one_as().await
    }

    async fn update_password(&self, user: &User, password: &PasswordHash) -> laravel::Result<()> {
        let id = user.id;
        db::query!("UPDATE users SET password = {password} WHERE id = {id}").update().await?;
        Ok(())
    }

    async fn update_remember_token(&self, user: &User, token: &str) -> laravel::Result<()> {
        let id = user.id;
        db::query!("UPDATE users SET remember_token = {token} WHERE id = {id}").update().await?;
        Ok(())
    }
}
```

`find_for_login` finds the user for a login form. `find` finds the logged-in user again on every later request, from the ID in the session or the remember cookie.

To keep some users from logging in, such as another tenant's users, leave them out of `find_for_login`'s query. To also log out users who are already logged in, such as when you suspend an account, leave them out of `find` too. A session or remember cookie whose user `find` doesn't return logs nobody in, and Laravel Omega removes it. With a nullable `suspended_at` column, both queries leave suspended users out:

```rust
async fn find(&self, id: &i64) -> laravel::Result<Option<User>> {
    db::query!("SELECT * FROM users WHERE id = {id} AND suspended_at IS NULL").select_one_as().await
}

async fn find_for_login(&self, email: &str) -> laravel::Result<Option<User>> {
    db::query!("SELECT * FROM users WHERE email = {email} AND suspended_at IS NULL").select_one_as().await
}
```

The provider is an ordinary service, so register it as you would any other, such as with a [service function](container.md#service-functions) or by deriving `Service`.

<a name="registering-a-guard"></a>
### Registering the session guard

The session guard ties your provider to the session. Register it in `src/app.rs`:

```rust
Application::configure()
    .with_auth(|auth, _| {
        auth.session::<Users>()
            .redirect_guests_to(auth::show_login)
            .redirect_users_to(dashboard::show);
    })
```

`redirect_guests_to` names the login page that [`Authenticate`](#protecting-routes) sends guests to. `redirect_users_to` names the page that [`RedirectIfAuthenticated`](#pages-for-guests-only) sends logged-in users to.

An application has one session guard, for one user type. `Auth<User>`, `Authenticated<User>`, `Authenticate`, and `RedirectIfAuthenticated` all use it. Its remember cookie is `remember_web`.

To give some users more access, such as administrators, store a role on your `User` and check it in your handlers or middleware, as [Authorization](#authorization) shows. A [request guard](#request-guards) can authenticate another kind of user without a session, such as an API client.

<a name="logging-users-in"></a>
## Logging users in

<a name="attempting-a-login"></a>
### Attempting a login

`attempt` finds the user with your provider's `find_for_login`, checks their password, and logs them in:

```rust
use laravel::auth::Auth;
use laravel::hash::Password;
use laravel::prelude::*;
use laravel::validation::{Valid, Validate};
use serde::Deserialize;

#[derive(Deserialize, Validate)]
#[validate(public)]
pub struct Login {
    #[validate(required, email)]
    email: String,
    #[validate(required)]
    password: Password,
    #[serde(default)]
    remember: bool,
}

pub async fn login(auth: Auth<User>, Valid(form): Valid<Login>) -> laravel::Result<Redirect> {
    auth.attempt(&form.email, &form.password).remember(form.remember).await?;

    Ok(Redirect::intended(dashboard::show, ()))
}
```

When the user isn't found, has no password, or the password doesn't match, `attempt` fails as a [validation](validation.md) error does. The browser goes back to the form with "These credentials do not match our records." on the `email` field, and a JSON client gets a `422`. A failure takes as long whether or not the account exists, so the form doesn't reveal who has one.

On success, `attempt` gives the session a new ID to prevent session fixation, stores the user in the session, and returns the user. When the user's password hash [needs rehashing](hashing.md#determining-if-a-password-needs-to-be-rehashed), such as after you raise `BCRYPT_ROUNDS`, `attempt` stores a new hash first. As any new hash does, the new hash [logs the user out](#changing-a-password) of their other devices.

`Redirect::intended` sends the user to the page they tried to visit before [`Authenticate`](#redirecting-guests) sent them to log in, or else to the route you give it.

<a name="handling-a-failed-login-yourself"></a>
### Handling a failed login yourself

`attempt` calls `validate`, then `login`. To decide what a failed login does, call the two yourself. `validate` returns the user whose credentials match, without logging them in:

```rust
use laravel::auth::Auth;
use laravel::prelude::*;
use laravel::validation::{Valid, invalid};

pub async fn login(auth: Auth<User>, Valid(form): Valid<Login>) -> laravel::Result<Redirect> {
    let Some(user) = auth.validate(&form.email, &form.password).await? else {
        tracing::info!(email = form.email, "failed login");

        invalid!(email => "These credentials do not match our records.");
    };

    if user.suspended {
        invalid!(email => "This account has been suspended.");
    }

    auth.login(&user).remember(form.remember).await?;

    Ok(Redirect::intended(dashboard::show, ()))
}
```

Here, `find_for_login` returns suspended users, so the handler can tell them why they can't log in. Leave them out of `find`, so suspending a user also logs them out.

Like `attempt`, `validate` takes as long to fail whether or not the account exists, and it replaces outdated hashes.

<a name="logging-in-a-user-you-already-have"></a>
### Logging in a user you already have

To log in a user without checking a password, such as one who just signed up, pass them to `login`:

```rust
use laravel::auth::Auth;
use laravel::hash;
use laravel::prelude::*;
use laravel::validation::Valid;

pub async fn sign_up(auth: Auth<User>, users: Inject<Users>, Valid(form): Valid<SignUp>) -> laravel::Result<Redirect> {
    let password = hash::make(&form.password).await?;
    let user = users.create(&form.name, &form.email, password).await?;

    auth.login(&user).await?;

    Ok(Redirect::route(dashboard::show, ()))
}
```

<a name="remembering-users"></a>
### Remembering users

`remember(true)` also sets an encrypted remember cookie that lasts 400 days. After the session ends, the cookie logs the user in on their next visit and starts a new session. The cookie holds the user's remember token. Your provider stores the token the first time the user asks to be remembered. [Logging out](#logging-out) gives the user a new token, which logs out their remember cookies everywhere.

<a name="retrieving-the-logged-in-user"></a>
## Retrieving the logged-in user

For a page that only logged-in users see, take an `Authenticated<User>` argument. It derefs to your `User`:

```rust
use laravel::auth::Authenticated;
use laravel::inertia::{self, Response, props};

pub async fn show(user: Authenticated<User>) -> laravel::Result<Response> {
    inertia::render("Dashboard", props! { "name" => &user.name })
}
```

For a guest, `Authenticated<User>` responds as the `Authenticate` middleware does. [Redirecting guests](#redirecting-guests) describes that response.

For a page that guests see too, call `user` on `Auth`. It returns the logged-in user, or `None` for a guest:

```rust
use laravel::auth::Auth;
use laravel::inertia::{self, Response, props};

pub async fn home(auth: Auth<User>) -> laravel::Result<Response> {
    let name = auth.user().await?.map(|user| user.name);

    inertia::render("Home", props! { "name" => name })
}
```

Where you have a `Request` but no extractors, such as in Inertia's [`share`](inertia.md#shared-data), call `request.user()`. Annotate the user type, because nothing else in that code tells Rust which type you want:

```rust
let user: Option<User> = request.user().await?;
```

`Auth`, `Authenticated`, and `request.user()` read the same state. Laravel Omega loads the user once per request, from the session or else from a remember cookie. Each call returns a clone of that user. On `Auth`, `id` returns the user's ID, and `check` returns whether a user is logged in.

`Auth` works wherever extractors do, such as middleware and [broadcast channel](broadcasting.md#authorizing-subscriptions) callbacks.

<a name="protecting-routes"></a>
## Protecting routes

The `Authenticate` middleware lets only logged-in users through:

```rust
use laravel::auth::Authenticate;

route.middleware(Authenticate).group(|route| {
    route.get("/dashboard", dashboard::show);
    route.get("/settings", settings::show);
});
```

<a name="redirecting-guests"></a>
### Redirecting guests

`Authenticate` sends a guest to the guard's `redirect_guests_to` route. If the guest was visiting a page with `GET`, the session remembers it, so `Redirect::intended` can send them there once they log in. A request that expects JSON, or a guard without a `redirect_guests_to` route, gets a `401` instead.

<a name="pages-for-guests-only"></a>
### Pages for guests only

`RedirectIfAuthenticated` sends logged-in users to the guard's `redirect_users_to` route, or else the home page. Use it for pages only guests need:

```rust
use laravel::auth::RedirectIfAuthenticated;

route.middleware(RedirectIfAuthenticated).group(|route| {
    route.get("/login", auth::show_login);
    route.post("/login", auth::login);
});
```

<a name="authorization"></a>
## Authorization

Authentication finds out who the user is. Authorization decides what they may do. Laravel Omega has no gates or policies. Write each rule as a method on your own type, and check it where you load the record.

For a rule about one record, such as "only a post's author can edit it", check the rule in the handler:

```rust
use laravel::auth::Authenticated;
use laravel::inertia::{self, Response, props};
use laravel::prelude::*;

impl Post {
    pub fn is_editable_by(&self, user: &User) -> bool {
        self.user_id == user.id
    }
}

pub async fn edit(user: Authenticated<User>, posts: Inject<Posts>, Params(id): Params<i64>) -> laravel::Result<Response> {
    let post = posts.find(id).await?.or_abort(404)?;
    laravel::abort_unless(post.is_editable_by(&user), 403)?;

    inertia::render("posts/Edit", props! { "post" => post })
}
```

`or_abort(404)` responds with a `404` when the post doesn't exist, and `abort_unless` responds with a `403` when the rule fails. To hide a post from users who may not see it, use `404` instead of `403`.

A rule about the user alone, such as an administrator role, works the same way: `laravel::abort_unless(user.is_admin, 403)?`. For a rule like that, a form type's [`authorize`](validation.md#authorizing-the-request) also works. Don't check a record's owner in `authorize`. It gets only the request, so it would load the post, and the handler would load the post again.

<a name="sharing-a-check-between-handlers"></a>
### Sharing a check between handlers

When several handlers need the same rule, such as `edit` and `update`, write an extractor that loads the record and checks the rule. Build it from `Authenticated<User>`, so a guest gets the login redirect or the `401` that [Redirecting guests](#redirecting-guests) describes:

```rust
use laravel::auth::Authenticated;
use laravel::axum::extract::FromRequestParts;
use laravel::axum::http::request::Parts;
use laravel::prelude::*;

/// The post in the route's `{post}` parameter, if the logged-in user may edit it.
pub struct EditablePost(pub Post);

impl<S: Send + Sync> FromRequestParts<S> for EditablePost {
    type Rejection = laravel::Error;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> laravel::Result<Self> {
        let user = Authenticated::<User>::from_request_parts(parts, state).await?;
        let Params(id) = Params::<i64>::from_request_parts(parts, state).await?;
        let post = laravel::resolve::<Posts>().await?.find(id).await?.or_abort(404)?;
        laravel::abort_unless(post.is_editable_by(&user), 403)?;

        Ok(Self(post))
    }
}
```

Then take the extractor as a handler argument. The handler runs only for the post's author:

```rust
pub async fn edit(EditablePost(post): EditablePost) -> laravel::Result<Response> {
    inertia::render("posts/Edit", props! { "post" => post })
}
```

<a name="logging-out"></a>
## Logging out

`logout` logs the user out on this device, and their remember cookies out everywhere:

```rust
use laravel::auth::Auth;
use laravel::prelude::*;

pub async fn logout(auth: Auth<User>) -> laravel::Result<Redirect> {
    auth.logout().await?;

    Ok(Redirect::to("/"))
}
```

It gives the user a new remember token and deletes the remember cookie. Then it removes the session's data and gives the session a new ID and CSRF token.

After a logout, the browser's back button can still show pages from the user's session, because the browser keeps them in its history. With Inertia, encrypt the history of every page in your [Inertia middleware](inertia.md#the-inertia-middleware):

```rust
fn configure(&self, config: inertia::Config) -> inertia::Config {
    config.encrypt_history(true)
}
```

Then clear the history when the user logs out:

```rust
use laravel::auth::Auth;
use laravel::inertia::Inertia;
use laravel::prelude::*;

pub async fn logout(auth: Auth<User>, inertia: Inertia) -> laravel::Result<Redirect> {
    auth.logout().await?;
    inertia.clear_history();

    Ok(Redirect::to("/"))
}
```

`clear_history` makes the next page delete the encrypted history, so the back button can't restore those pages.

<a name="logging-out-other-devices"></a>
### Logging out other devices

To log the user out on their other devices and keep this one logged in, ask for their password and pass it to [`update_password`](#changing-a-password):

```rust
use laravel::auth::Auth;
use laravel::hash::Password;
use laravel::prelude::*;
use laravel::validation::{Valid, Validate, ValidatesRequest};
use serde::Deserialize;

#[derive(Deserialize, Validate)]
pub struct LogoutOtherDevices {
    #[validate(required, current_password)]
    password: Password,
}

impl ValidatesRequest for LogoutOtherDevices {
    async fn authorize(_: &Request) -> laravel::Result<bool> {
        Ok(true)
    }
}

pub async fn logout_other_devices(auth: Auth<User>, Valid(form): Valid<LogoutOtherDevices>) -> laravel::Result<Redirect> {
    auth.update_password(&form.password).await?;

    Ok(Redirect::back().with("status", "You're logged out on your other devices."))
}
```

Every hash has a new random salt, so the stored hash changes even though the password stays the same. As with a new password, sessions and remember cookies on other devices stop working.

<a name="request-guards"></a>
## Authenticating requests without a session

Some requests carry their own credentials, such as an API key in the `Authorization` header. To authenticate these requests, implement `RequestGuard` for a [service](container.md). Its `user` method returns the user that the request authenticates, or `None`:

```rust
use laravel::auth::RequestGuard;
use laravel::container::{Inject, Service};
use laravel::http::Request;

#[derive(Service)]
pub struct ApiKeys {
    users: Inject<Users>,
}

impl RequestGuard for ApiKeys {
    type User = User;

    async fn user(&self, request: &Request) -> laravel::Result<Option<User>> {
        let Some(key) = request.bearer_token() else {
            return Ok(None);
        };

        self.users.find_by_api_key(key).await
    }
}
```

`find_by_api_key` is a method you write. Store a hash of each API key instead of the key, and find the user by that hash.

To protect routes with the guard, use `Authenticate::via`. It resolves the guard from the container and runs it for each request:

```rust
use laravel::auth::Authenticate;

route.middleware(Authenticate::via::<ApiKeys>()).group(|route| {
    route.get("/orders", orders::index);
});
```

If the guard returns `None`, the request gets a `401`. Otherwise, `Authenticated<User>`, `Auth<User>`, and `request.user()` return the guard's user in your handlers and in later middleware:

```rust
use laravel::auth::Authenticated;
use laravel::prelude::*;

pub async fn index(user: Authenticated<User>, orders: Inject<Orders>) -> laravel::Result<Json<Vec<Order>>> {
    Ok(Json(orders.for_user(user.id).await?))
}
```

A request guard needs no `with_auth` call, no `UserProvider`, and no session, so it works on routes in the `api` group. If the guard derives `Service`, Laravel Omega registers it for you. The guard's user type must still implement `Authenticatable`.

`login`, `attempt`, `validate`, `logout`, and `update_password` need a session. They also work only for the session guard's user type. Routes in the `api` group have no session, so these methods return a server error there.

One user type can use a different guard on each route, such as `Authenticate::via::<ApiKeys>()` for your API and `Authenticate` for your pages.

In tests, [`acting_as`](#testing) works on routes that a request guard protects. The guard doesn't run for those requests.

<a name="passwords"></a>
## Passwords

<a name="password-fields"></a>
### Password fields

Use `laravel::hash::Password` for password fields in forms. Its debug output is `Password([redacted])`, and it doesn't serialize, so a form struct can't write the password to a log line or a response. `hash::make` and `hash::check` take it directly.

In a struct that derives `Validate`, a `Password` field must be a string of at most 72 bytes, because bcrypt uses no more. A longer password fails validation with a message on its field. Other rules, such as `min_length` and `confirmed`, work as they do on a `String`.

<a name="changing-a-password"></a>
### Changing a password

The session and the remember cookie keep a fingerprint of the user's password hash. When the hash changes, sessions and remember cookies made before the change no longer log the user in. Changing a password logs the user out on every device, including any an attacker is using.

To change the logged-in user's password, use `update_password`. It hashes the password, stores the hash with your provider's `update_password`, and keeps the current device logged in with a new session ID:

```rust
use laravel::auth::Auth;
use laravel::hash::Password;
use laravel::prelude::*;
use laravel::validation::{Valid, Validate, ValidatesRequest};
use serde::Deserialize;

#[derive(Deserialize, Validate)]
pub struct UpdatePassword {
    #[validate(required, current_password)]
    current_password: Password,
    #[validate(required, min_length = 8, confirmed)]
    password: Password,
}

impl ValidatesRequest for UpdatePassword {
    async fn authorize(_: &Request) -> laravel::Result<bool> {
        Ok(true)
    }
}

pub async fn update(auth: Auth<User>, Valid(form): Valid<UpdatePassword>) -> laravel::Result<Redirect> {
    auth.update_password(&form.password).await?;

    Ok(Redirect::back().with("status", "Password updated."))
}
```

The [`current_password`](validation.md#current-password) rule rejects the form when its field doesn't match the logged-in user's password. To check a password yourself, call `auth.check_password(&password)`. It returns whether the password matches, and `false` for a guest.

With the `database` and `memory` session drivers, `update_password` also deletes the user's other sessions. With the `file`, `redis`, and `cookie` drivers, those sessions last until they expire, but their old fingerprint stops them from logging the user in.

If you store a new hash another way, such as from a console command, the user's existing sessions and remember cookies also stop working.

<a name="users-without-passwords"></a>
### Users without passwords

A user whose `auth_password` is `None`, such as one who signs in through another service, can't log in with a password. `validate` and `attempt` treat them as not found. Log them in with `login` instead. To let them set a first password, skip the `check_password` step and call `update_password`.

<a name="resetting-passwords"></a>
## Resetting passwords

A user who forgot their password asks for a reset link. The link holds a token, and the page it opens lets the user choose a new password. `Passwords<User>` makes and checks the tokens, and saves the new password. Your application sends the email.

A reset needs the four routes below. Put them in the `web` group, behind `RedirectIfAuthenticated`, because only guests need them:

```rust
use laravel::auth::RedirectIfAuthenticated;

route.middleware(RedirectIfAuthenticated).group(|route| {
    route.get("/forgot-password", passwords::show_forgot_password);
    route.post("/forgot-password", passwords::send_reset_link);
    route.get("/reset-password/{token}", passwords::show_reset_password);
    route.post("/reset-password", passwords::reset_password);
});
```

<a name="sending-reset-links"></a>
### Sending reset links

`send_reset_link` finds the user with your provider's `find_for_login`, makes a token, and passes the user and the token to your closure. The closure builds the link and emails it:

```rust
use laravel::auth::Passwords;
use laravel::mail;
use laravel::prelude::*;
use laravel::validation::{Valid, Validate};
use serde::Deserialize;

#[derive(Deserialize, Validate)]
#[validate(public)]
pub struct ForgotPassword {
    #[validate(required, email)]
    email: String,
}

pub async fn send_reset_link(
    passwords: Passwords<User>,
    Valid(form): Valid<ForgotPassword>,
) -> laravel::Result<Redirect> {
    passwords
        .send_reset_link(&form.email, async |user, token| {
            let url = laravel::url::route(show_reset_password, [("token", &token), ("email", &form.email)])?;

            mail::to(&user).queue(ResetPassword { url }).await?;

            Ok(())
        })
        .await?;

    Ok(Redirect::back().with("status", "If that email has an account, we've sent it a reset link."))
}
```

`ResetPassword` is a [mailable](mail.md#writing-mailables) that puts the link in its view. `mail::to(&user)` needs `From<&User> for Address`, as [Recipients](mail.md#recipients) shows.

Put the email in the link exactly as you passed it to `send_reset_link`. The token works only with that email, so a link stops working once the user changes their email.

The closure runs only when `find_for_login` finds the user and the user didn't get a link in the last 60 seconds. Otherwise, `send_reset_link` does nothing. The response is the same either way, so its content doesn't reveal who has an account. Its timing can: for an account, `send_reset_link` stores a token and runs your closure, so the response takes longer. The closure [queues](mail.md#queueing-mail) the email, so the response doesn't wait for the mail provider. The queue holds queued email encrypted, so the token in the link stays secret.

A new link replaces the user's previous one, so only the newest link works. If the closure returns an error, `send_reset_link` deletes the token and returns the error, so the user can ask again right away.

<a name="resetting-the-password"></a>
### Resetting the password

The link opens your reset page, with the token in its path and the email in its query string. The page shows a form with the email, a new password, and the token in a hidden field:

```rust
use laravel::auth::Passwords;
use laravel::hash::Password;
use laravel::inertia::{self, Response, props};
use laravel::prelude::*;
use laravel::validation::{Valid, Validate};
use serde::Deserialize;

#[derive(Deserialize, Validate)]
#[validate(public)]
pub struct ResetPassword {
    #[validate(required)]
    token: String,
    #[validate(required, email)]
    email: String,
    #[validate(required, min_length = 8, confirmed)]
    password: Password,
}

pub async fn show_reset_password(Params(token): Params<String>, request: Request) -> laravel::Result<Response> {
    let email = request.query("email").unwrap_or_default();

    inertia::render("auth/ResetPassword", props! { "token" => token, "email" => email })
}

pub async fn reset_password(passwords: Passwords<User>, Valid(form): Valid<ResetPassword>) -> laravel::Result<Redirect> {
    passwords.reset(&form.email, &form.token, &form.password).await?;

    Ok(Redirect::route(auth::show_login, ()).with("status", "Your password has been reset."))
}
```

Make the email field read-only, with `autocomplete="username"`. A password manager then saves the new password for that account.

`reset` checks that the token is the live token of the user that `find_for_login` finds for the email, and that the token was sent for that email. Then it hashes the password, deletes the token, and stores the hash with your provider's `update_password`. A token works once, for 60 minutes.

When the token doesn't check out, `reset` fails as a [validation](validation.md) error does. The browser goes back to the form with "This password reset token is invalid." on the `email` field, and a JSON client gets a `422`. A failed check leaves the token in place, so a wrong guess doesn't cancel the user's link.

The new hash logs the user out of every session and remember cookie, as [changing a password](#changing-a-password) does. With the `database` and `memory` session drivers, `reset` also deletes the user's stored sessions.

The reset also works for a [user without a password](#users-without-passwords). It gives them their first one.

<a name="logging-in-after-a-reset"></a>
### Logging the user in after a reset

`reset` returns the user, so you can log them in instead of sending them to the login page:

```rust
pub async fn reset_password(
    passwords: Passwords<User>,
    auth: Auth<User>,
    Valid(form): Valid<ResetPassword>,
) -> laravel::Result<Redirect> {
    let user = passwords.reset(&form.email, &form.token, &form.password).await?;
    auth.login(&user).await?;

    Ok(Redirect::route(dashboard::show, ()))
}
```

`login` gives the session a new ID, so the session that asked for the reset doesn't carry over.

<a name="checking-a-link"></a>
### Checking a link before showing the form

`validate` returns the user whose live token it is, or `None`, without using the token up. Use it to show an expired link's page before the user types a new password:

```rust
pub async fn show_reset_password(
    passwords: Passwords<User>,
    Params(token): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let email = request.query("email").unwrap_or_default();

    if passwords.validate(&email, &token).await?.is_none() {
        return inertia::render("auth/ResetLinkExpired", props! {});
    }

    inertia::render("auth/ResetPassword", props! { "token" => token, "email" => email })
}
```

<a name="where-tokens-are-stored"></a>
### Where tokens are stored

The [cache](cache.md)'s default store, which `CACHE_STORE` names, keeps each user's token for 60 minutes. It stores an HMAC of the token and the email it was sent for, keyed with your `APP_KEY`, not the token itself. Tokens made before you rotate the key keep working while the old key is in `APP_PREVIOUS_KEYS`.

Every server that handles requests must share the store. A link made on one server must work on the next. Behind a load balancer, use a shared store such as `database` or `redis`, not `memory`. The `discard` store keeps nothing, so no link works with it. Running `cache:clear` deletes every outstanding token, and users with those links ask for new ones.

The request log records each request's path. For the reset page, the path includes the token, which works until the user resets their password or 60 minutes pass.

<a name="testing"></a>
## Testing

To send a test request as a logged-in user, use `acting_as`:

```rust
use laravel::hash;
use laravel::testing::prelude::*;

#[laravel::test]
async fn the_dashboard_greets_the_user(app: Application) -> laravel::Result<()> {
    let password = hash::make("password").await?;
    let user = Users.create("Taylor", "taylor@example.com", password).await?;

    app.get("/dashboard")
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_see("Hello, Taylor");

    Ok(())
}
```

The request acts as the user for the guard that authenticates the user's type, without the session. To test logging in itself, post to your login route, then send the response's cookies with `with_cookies_from` on the next request.
