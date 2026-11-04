# Authentication

- [Introduction](#introduction)
- [Setting up](#setting-up)
    - [Your user type](#your-user-type)
    - [Registering the session guard](#registering-a-guard)
    - [Marking pages](#marking-pages)
- [Logging users in](#logging-users-in)
    - [Attempting a login](#attempting-a-login)
    - [Remembering users](#remembering-users)
    - [Logging in a user you already have](#logging-in-a-user-you-already-have)
    - [Handling a failed login yourself](#handling-a-failed-login-yourself)
- [Retrieving the logged-in user](#retrieving-the-logged-in-user)
- [Protecting routes](#protecting-routes)
    - [Redirecting guests](#redirecting-guests)
    - [Pages for guests only](#pages-for-guests-only)
- [Logging out](#logging-out)
    - [Logging out other devices](#logging-out-other-devices)
- [Changing a password](#changing-a-password)
- [Resetting passwords](#resetting-passwords)
    - [Sending reset links](#sending-reset-links)
    - [Resetting the password](#resetting-the-password)
    - [Checking a link before showing the form](#checking-a-link)
    - [Customizing the reset email](#customizing-the-reset-email)
- [Verifying email addresses](#verifying-email-addresses)
    - [Setting up verification](#setting-up-verification)
    - [Sending verification links](#sending-verification-links)
    - [Verifying the email](#verifying-the-email)
    - [Requiring a verified email](#requiring-a-verified-email)
    - [Changing a user's email](#changing-the-email)
    - [Customizing the verification email](#customizing-the-verification-email)
- [Choosing who can log in](#writing-your-own-provider)
- [Authenticating requests without a session](#request-guards)
- [Testing](#testing)

<a name="introduction"></a>
## Introduction

Most web applications let users log in. Laravel Rust handles the hard parts for you: checking passwords, keeping users logged in with the [session](session.md) and a "remember me" cookie, resetting forgotten passwords, and verifying email addresses. Your application provides the pages and forms.

Authentication needs a session, so it works on routes in the `web` group. To authenticate API clients that send a token instead, see [Authenticating requests without a session](#request-guards).

Once you know who the user is, [authorization](authorization.md) decides what they may do.

<a name="setting-up"></a>
## Setting up

The skeleton is already set up for authentication: it has a `User` model, a migration for the `users` table, and the session guard. This section shows what each one does, for when you change them.

<a name="your-user-type"></a>
### Your user type

Your user is a [model](models.md) that derives `Authenticatable`. The derive reads the user's ID, password hash, and remember token from the `id`, `password`, and `remember_token` fields. The skeleton's `User`, in `src/models/user.rs`, looks like this:

```rust
use laravel::auth::Authenticatable;
use laravel::hash::PasswordHash;
use laravel::model::model;
use laravel::time::Timestamp;

#[model]
#[derive(Clone, Debug, Serialize, Authenticatable)]
pub struct User {
    pub id: i64,
    pub name: String,
    pub email: String,
    pub email_verified_at: Option<Timestamp>,
    #[serde(skip)]
    pub password: PasswordHash,
    #[serde(skip)]
    pub remember_token: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
```

Users log in with their email address. To log them in by another column, such as a username, mark its field with `#[auth(username)]`.

The `users` table needs a `password` column and a nullable `remember_token` column. The skeleton's migration creates them:

```rust
tx.schema()
    .create("users", |table| {
        table.id();
        table.string("name");
        table.string("email").unique();
        table.timestamp("email_verified_at").nullable();
        table.string("password");
        table.remember_token();
        table.timestamps();
    })
    .await
```

<a name="registering-a-guard"></a>
<a name="your-user-provider"></a>
### Registering the session guard

The session guard logs users in with the session. Register it in `src/app.rs`, with `model::Users`, which finds your users with the model's queries:

```rust
use laravel::model;

use crate::models::User;

Application::configure()
    .with_auth(|auth, _| {
        auth.session::<model::Users<User>>();
    })
```

`model::Users` finds the user who logs in by their email, and stores new passwords as [`update!`](models.md#updating-models) does. To keep some users from logging in, such as suspended accounts, use a [provider of your own](#writing-your-own-provider) instead.

An application has one session guard, for one user type. For roles, such as administrators, store the role on your `User` and check it in a [policy](authorization.md).

<a name="marking-pages"></a>
### Marking pages

Authentication sends users to some of your pages, such as the login page. Mark the handler of each page with `#[auth::page(..)]`:

```rust
use laravel::auth;
use laravel::inertia::{self, props};

#[auth::page(login)]
pub async fn show_login() -> laravel::Result<inertia::Response> {
    inertia::render("auth/Login", props! {})
}
```

The attribute doesn't change the handler, so route it and link to it as usual. Mark the pages that your application has:

| Attribute | Page | Who sends users there |
| --- | --- | --- |
| `#[auth::page(login)]` | The login page | [`Authenticate`](#redirecting-guests), for guests |
| `#[auth::page(home)]` | The logged-in user's home, such as a dashboard | [`RedirectIfAuthenticated`](#pages-for-guests-only), for logged-in users |
| `#[auth::page(reset_password)]` | The form that sets a new password | The link in [password reset emails](#sending-reset-links) |
| `#[auth::page(verification_notice)]` | The page that asks the user to verify their email | [`EnsureEmailIsVerified`](#requiring-a-verified-email), for users who haven't |
| `#[auth::page(verify_email)]` | The handler that verifies the email | The link in [verification emails](#sending-verification-links) |

If a marked handler has no route, or its route lacks a parameter that its links need, the application refuses to serve requests, with an error that names the attribute. Console commands such as `migrate` still run.

<a name="logging-users-in"></a>
## Logging users in

<a name="attempting-a-login"></a>
### Attempting a login

To log a user in from your login form, take `Auth<User>` as a handler argument and call `attempt` with their email and password. It finds the user, checks the password, and logs them in:

```rust
use laravel::auth::Auth;
use laravel::hash::Password;
use laravel::prelude::*;
use laravel::validation::{Valid, Validate};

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

When the email or password is wrong, `attempt` fails as a [validation](validation.md) error does. The browser goes back to the form with "These credentials do not match our records." on the `email` field, and a JSON client gets a `422`. A failure takes as long whether or not the account exists, so an attacker can't use the timing to find out who has one.

On success, `attempt` gives the session a new ID, stores the user in it, and returns the user. `Redirect::intended` sends the user to the page they tried to visit before [`Authenticate`](#redirecting-guests) sent them to log in, or else to the route you give it.

> [!NOTE]
> Throttle your login route, so an attacker can't guess passwords quickly. [Rate limiting](rate-limiting.md#counting-only-some-attempts) shows a login handler that allows 5 failed attempts a minute.

<a name="remembering-users"></a>
### Remembering users

Many applications show a "remember me" checkbox on their login form. Pass its value to `remember`, as the handler above does. A remembered user gets an encrypted cookie that lasts 400 days. After their session ends, the cookie logs them in again on their next visit.

<a name="logging-in-a-user-you-already-have"></a>
### Logging in a user you already have

To log in a user without checking a password, such as one who just signed up, pass them to `login`:

```rust
use laravel::auth::Auth;
use laravel::hash::{self, Password};
use laravel::model::create;
use laravel::prelude::*;
use laravel::validation::{Valid, Validate};

#[derive(Deserialize, Validate)]
#[validate(public)]
pub struct SignUp {
    #[validate(required, max_length = 255)]
    name: String,
    #[validate(required, email)]
    email: String,
    #[validate(required, min_length = 8, confirmed)]
    password: Password,
}

pub async fn sign_up(auth: Auth<User>, Valid(form): Valid<SignUp>) -> laravel::Result<Redirect> {
    let password = hash::make(&form.password).await?;

    let user = create!(User { name: &form.name, email: &form.email, password }).await?;

    auth.login(&user).await?;

    Ok(Redirect::route(dashboard::show, ()))
}
```

`login` also takes `.remember(true)`.

<a name="handling-a-failed-login-yourself"></a>
### Handling a failed login yourself

`attempt` calls `validate`, then `login`. To decide what a failed login does, call them yourself. `validate` returns the user whose email and password match, without logging them in, or `None`.

Say your `users` table has a nullable `suspended_at` column. This handler, for the `Login` form [above](#attempting-a-login), logs failed attempts, and tells suspended users why they can't log in:

```rust
use laravel::auth::Auth;
use laravel::prelude::*;
use laravel::validation::{Valid, invalid};

pub async fn login(auth: Auth<User>, Valid(form): Valid<Login>) -> laravel::Result<Redirect> {
    let Some(user) = auth.validate(&form.email, &form.password).await? else {
        tracing::info!(email = form.email, "failed login");

        invalid!(email => "These credentials do not match our records.");
    };

    if user.suspended_at.is_some() {
        invalid!(email => "This account has been suspended.");
    }

    auth.login(&user).remember(form.remember).await?;

    Ok(Redirect::intended(dashboard::show, ()))
}
```

Like `attempt`, `validate` takes as long to fail whether or not the account exists.

<a name="retrieving-the-logged-in-user"></a>
## Retrieving the logged-in user

For a page that only logged-in users see, take an `Authenticated<User>` argument. It derefs to your `User`:

```rust
use laravel::auth::Authenticated;
use laravel::inertia::{self, props};

pub async fn show(user: Authenticated<User>) -> laravel::Result<inertia::Response> {
    inertia::render("Dashboard", props! { "name" => &user.name })
}
```

A guest gets what the [`Authenticate`](#redirecting-guests) middleware gives them, so the handler doesn't run.

For a page that guests see too, call `user` on `Auth<User>`. It returns the logged-in user, or `None` for a guest:

```rust
use laravel::auth::Auth;
use laravel::inertia::{self, props};

pub async fn home(auth: Auth<User>) -> laravel::Result<inertia::Response> {
    let name = auth.user().await?.map(|user| user.name);

    inertia::render("Home", props! { "name" => name })
}
```

`Auth` also has `check`, which returns whether a user is logged in, and `id`, which returns the user's ID. It works wherever extractors do, such as in [middleware](middleware.md).

Where you have a `Request` but no extractors, such as in your Inertia middleware's [`share`](inertia.md#shared-data), call `request.user()` and name the user type:

```rust
async fn share(&self, request: &Request) -> laravel::Result<Props> {
    let user: Option<User> = request.user().await?;

    Ok(props! { user => user })
}
```

Laravel Rust loads the user once per request, so `Auth`, `Authenticated`, and `request.user()` all return the same user.

<a name="protecting-routes"></a>
## Protecting routes

The `Authenticate` middleware lets only logged-in users through. Attach it to a group of routes in your route file:

```rust
use laravel::auth::Authenticate;
use laravel::prelude::*;

pub fn routes(route: &mut Router) {
    route.middleware(Authenticate).group(|route| {
        route.get("/dashboard", dashboard::show);
        route.get("/settings", settings::show);
    });
}
```

<a name="redirecting-guests"></a>
### Redirecting guests

`Authenticate` sends a guest to the [login page](#marking-pages). If the guest was visiting a page with `GET`, the session remembers it, so `Redirect::intended` can send them there once they log in. A request that expects JSON, or an application without a login page, gets a `401` instead.

<a name="pages-for-guests-only"></a>
### Pages for guests only

The `RedirectIfAuthenticated` middleware sends logged-in users to the [home page](#marking-pages), or else to `/`. Use it for pages that only guests need, such as the login page:

```rust
use laravel::auth::RedirectIfAuthenticated;

route.middleware(RedirectIfAuthenticated).group(|route| {
    route.get("/login", auth::show_login);
    route.post("/login", auth::login);
});
```

<a name="logging-out"></a>
## Logging out

To log the user out, call `logout`. It logs them out on this device, and logs out their "remember me" cookies on every device:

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

`logout` also removes the session's data, and gives the session a new ID and CSRF token.

After a logout, the browser's back button can still show pages the user saw while logged in. With [Inertia](inertia.md), turn on history encryption in your Inertia middleware, and call `clear_history` when the user logs out, as above. The back button then can't restore those pages:

```rust
impl inertia::Middleware for HandleInertiaRequests {
    // ...

    fn configure(&self, config: inertia::Config) -> inertia::Config {
        config.encrypt_history(true)
    }
}
```

Without Inertia, leave out the `Inertia` argument and the `clear_history` call.

<a name="logging-out-other-devices"></a>
### Logging out other devices

To log the user out on their other devices, and keep this one logged in, ask for their password and pass it to `update_password`. Hashing the same password again gives a new hash, and a new hash logs out every other session, as [Changing a password](#changing-a-password) describes:

```rust
use laravel::auth::Auth;
use laravel::hash::Password;
use laravel::prelude::*;
use laravel::validation::{Valid, Validate};

#[derive(Deserialize, Validate)]
#[validate(public)]
pub struct LogoutOtherDevices {
    #[validate(required, current_password)]
    password: Password,
}

pub async fn logout_other_devices(auth: Auth<User>, Valid(form): Valid<LogoutOtherDevices>) -> laravel::Result<Redirect> {
    auth.update_password(&form.password).await?;

    Ok(Redirect::back().with("status", "You're logged out on your other devices."))
}
```

The [`current_password`](validation.md#current-password) rule rejects the form when the field doesn't match the logged-in user's password.

<a name="passwords"></a>
<a name="changing-a-password"></a>
## Changing a password

To change the logged-in user's password, call `update_password`. It hashes the password, stores the hash, and keeps the current device logged in. Ask for the current password too, so someone who finds the user's laptop unlocked can't take over the account:

```rust
use laravel::auth::Auth;
use laravel::hash::Password;
use laravel::prelude::*;
use laravel::validation::{Valid, Validate};

#[derive(Deserialize, Validate)]
#[validate(public)]
pub struct UpdatePassword {
    #[validate(required, current_password)]
    current_password: Password,
    #[validate(required, min_length = 8, confirmed)]
    password: Password,
}

pub async fn update(auth: Auth<User>, Valid(form): Valid<UpdatePassword>) -> laravel::Result<Redirect> {
    auth.update_password(&form.password).await?;

    Ok(Redirect::back().with("status", "Password updated."))
}
```

Changing a password logs the user out of every other session and "remember me" cookie, including any an attacker is using. This happens whenever the stored hash changes, even when you store it another way, such as from a console command.

Declare password fields as `laravel::hash::Password`, not `String`, as [Hashing](hashing.md#password-length) describes.

<a name="resetting-passwords"></a>
## Resetting passwords

Users forget their passwords. Laravel Rust takes care of the reset tokens and the reset email, so your application only shows the forms. `Passwords<User>` makes and checks the tokens, emails the link, and saves the new password.

A reset needs four routes. Put them in the `web` group, behind `RedirectIfAuthenticated`:

```rust
use laravel::auth::RedirectIfAuthenticated;

route.middleware(RedirectIfAuthenticated).group(|route| {
    route.get("/forgot-password", passwords::show_forgot_password);
    route.post("/forgot-password", passwords::send_reset_link);
    route.get("/reset-password/{token}", passwords::show_reset_password);
    route.post("/reset-password", passwords::reset_password);
});
```

Laravel Rust keeps reset tokens in your default [cache](cache.md) store. When you run more than one server, use a store that every server shares, such as `database` or `redis`, not `memory`.

<a name="sending-reset-links"></a>
### Sending reset links

The forgot password form asks for the user's email. Pass it to `send_reset_link`, which [queues](mail.md#queueing-mail) an email with a link to your reset page:

```rust
use laravel::auth::Passwords;
use laravel::prelude::*;
use laravel::validation::{Valid, Validate};

#[derive(Deserialize, Validate)]
#[validate(public)]
pub struct ForgotPassword {
    #[validate(required, email)]
    email: String,
}

pub async fn send_reset_link(passwords: Passwords<User>, Valid(form): Valid<ForgotPassword>) -> laravel::Result<Redirect> {
    passwords.send_reset_link(&form.email).await?;

    Ok(Redirect::back().with("status", "If that email has an account, we've sent it a reset link."))
}
```

`send_reset_link` does nothing when no user has the email, and the response is the same either way, so it doesn't reveal who has an account. It also does nothing when it sent the user a link in the last 60 seconds. A new link replaces the user's previous one.

The email goes to `mail::to(&user)`, so your `User` needs `From<&User> for Address`, as [Recipients](mail.md#recipients) shows. A [queue worker](queues.md#running-the-worker) sends it, so the response doesn't wait for your mail provider.

<a name="resetting-the-password"></a>
### Resetting the password

The link opens the handler marked `#[auth::page(reset_password)]`, with the token in its `{token}` parameter and the email in its query string, as in `https://acme.test/reset-password/4Fq…?email=taylor%40laravel.com`. The page shows a form with the email, a new password, and the token in a hidden field. Its submission goes to `reset`:

```rust
use laravel::auth::{self, Passwords};
use laravel::hash::Password;
use laravel::inertia::{self, props};
use laravel::prelude::*;
use laravel::validation::{Valid, Validate};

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

#[auth::page(reset_password)]
pub async fn show_reset_password(Params(token): Params<String>, request: Request) -> laravel::Result<inertia::Response> {
    let email = request.query("email").unwrap_or_default();

    inertia::render("auth/ResetPassword", props! { "token" => token, "email" => email })
}

pub async fn reset_password(passwords: Passwords<User>, Valid(form): Valid<ResetPassword>) -> laravel::Result<Redirect> {
    passwords.reset(&form.email, &form.token, &form.password).await?;

    Ok(Redirect::route(auth::show_login, ()).with("status", "Your password has been reset."))
}
```

Make the email field read-only, with `autocomplete="username"`, so a password manager saves the new password for that account.

`reset` checks the token, stores the new password, and returns the user. A token works once, for 60 minutes. When the token is wrong or has expired, `reset` fails as a validation error does, with "This password reset token is invalid." on the `email` field. Like [changing a password](#changing-a-password), a reset logs the user out everywhere.

<a name="logging-in-after-a-reset"></a>
To log the user in instead of sending them to the login page, pass the user that `reset` returns to `login`:

```rust
use laravel::auth::{Auth, Passwords};
use laravel::prelude::*;
use laravel::validation::Valid;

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

<a name="checking-a-link"></a>
### Checking a link before showing the form

To tell the user that a link has expired before they type a new password, check it with `validate` on the reset page. It returns the user whose token it is, or `None`, without using the token up:

```rust
use laravel::auth::{self, Passwords};
use laravel::inertia::{self, props};
use laravel::prelude::*;

#[auth::page(reset_password)]
pub async fn show_reset_password(
    passwords: Passwords<User>,
    Params(token): Params<String>,
    request: Request,
) -> laravel::Result<inertia::Response> {
    let email = request.query("email").unwrap_or_default();

    if passwords.validate(&email, &token).await?.is_none() {
        return inertia::render("auth/ResetLinkExpired", props! {});
    }

    inertia::render("auth/ResetPassword", props! { "token" => token, "email" => email })
}
```

<a name="customizing-the-reset-email"></a>
### Customizing the reset email

The reset email is `laravel::auth::ResetPasswordEmail`, with the subject "Reset your password". It's built from the [mail components](mail.md#mail-components). To change its wording or layout, copy the framework's `resources/views/auth/reset-password.html` to `resources/views/vendor/laravel/auth/reset-password.html` in your application, and edit your copy. The view receives `url`, the link, and `minutes`, how long the link works.

To send a [mailable](mail.md#writing-mailables) of your own, use `send_reset_link_with`. It makes the token and passes the user and the token to your closure, which builds the link and queues the email. Put the email in the link exactly as you passed it in:

```rust
use laravel::auth::Passwords;
use laravel::mail;
use laravel::prelude::*;
use laravel::validation::Valid;

pub async fn send_reset_link(passwords: Passwords<User>, Valid(form): Valid<ForgotPassword>) -> laravel::Result<Redirect> {
    passwords
        .send_reset_link_with(&form.email, async |user, token| {
            let url = laravel::url::route(show_reset_password, [("token", &token), ("email", &form.email)])?;

            mail::to(&user).queue(ResetYourPassword { name: user.name.clone(), url }).await
        })
        .await?;

    Ok(Redirect::back().with("status", "If that email has an account, we've sent it a reset link."))
}
```

`ResetYourPassword` is your own mailable. Queue it with `mail::to(..).queue(..)`, which keeps the email encrypted on the queue. Don't put the token in a [job](queues.md) of your own, because the queue doesn't encrypt other jobs.

<a name="verifying-email-addresses"></a>
## Verifying email addresses

Many applications check that users own the email address they signed up with before letting them use the app. Laravel Rust can email users a link that verifies their address, and keep them out of routes until they open it.

<a name="setting-up-verification"></a>
### Setting up verification

To turn on verification, derive `MustVerifyEmail` for your user. The derive reads the user's address from the `email` field, and whether they've verified it from the `email_verified_at` field, which the skeleton's `User` and migration already have:

```rust
use laravel::auth::{Authenticatable, MustVerifyEmail};
use laravel::model::model;
use laravel::time::Timestamp;

#[model]
#[derive(Clone, Debug, Serialize, Authenticatable, MustVerifyEmail)]
pub struct User {
    pub id: i64,
    pub email: String,
    pub email_verified_at: Option<Timestamp>,
    // ...
}
```

Verification needs three routes, for logged-in users: a page that asks the user to check their email, a form that sends a new link, and the link itself. Throttle the last two, and give each its own [bucket](rate-limiting.md#throttling-routes), so asking for links doesn't use up the count for opening them:

```rust
use laravel::auth::Authenticate;
use laravel::http::middleware::Throttle;
use laravel::rate_limit::Limit;

route.middleware(Authenticate).group(|route| {
    route.get("/verify-email", verification::notice);

    route
        .post("/verify-email", verification::resend)
        .middleware(Throttle::new(Limit::per_minute(6)).bucket("verification-resend"));

    route
        .get("/verify-email/{id}/{hash}", verification::verify)
        .middleware(Throttle::new(Limit::per_minute(6)).bucket("verification-verify"));
});
```

Laravel Rust fills the link route's `{id}` and `{hash}` parameters.

<a name="sending-verification-links"></a>
### Sending verification links

Take `EmailVerification<User>` as a handler argument, and pass the user to `send_link`. Send a link when the user signs up, as in this version of the [sign-up handler](#logging-in-a-user-you-already-have):

```rust
use laravel::auth::{Auth, EmailVerification};
use laravel::hash;
use laravel::model::create;
use laravel::prelude::*;
use laravel::validation::Valid;

pub async fn sign_up(auth: Auth<User>, verification: EmailVerification<User>, Valid(form): Valid<SignUp>) -> laravel::Result<Redirect> {
    let password = hash::make(&form.password).await?;

    let user = create!(User { name: &form.name, email: &form.email, password }).await?;

    auth.login(&user).await?;

    verification.send_link(&user).await?;

    Ok(Redirect::route(dashboard::show, ()))
}
```

`send_link` [queues](mail.md#queueing-mail) an email to `mail::to(&user)`, as reset links do. The link works for 60 minutes.

The notice page asks the user to open the link, and its form asks for a new one. Both send a user who has already verified their email on to the page they wanted:

```rust
use laravel::auth::{self, Authenticated, EmailVerification, MustVerifyEmail};
use laravel::inertia::{self, props};
use laravel::prelude::*;

#[auth::page(verification_notice)]
pub async fn notice(user: Authenticated<User>) -> laravel::Result<Response> {
    if user.has_verified_email() {
        return Ok(Redirect::intended(dashboard::show, ()).into_response());
    }

    Ok(inertia::render("auth/VerifyEmail", props! { "email" => &user.email })?.into_response())
}

pub async fn resend(user: Authenticated<User>, verification: EmailVerification<User>) -> laravel::Result<Redirect> {
    if user.has_verified_email() {
        return Ok(Redirect::intended(dashboard::show, ()));
    }

    verification.send_link(&user).await?;

    Ok(Redirect::back().with("status", "We've sent you a new verification link."))
}
```

The notice returns a `Response` because its two branches return different kinds of responses.

<a name="verifying-the-email"></a>
### Verifying the email

The link opens the handler marked `#[auth::page(verify_email)]`. Call `verify` there:

```rust
use laravel::auth::{self, EmailVerification};
use laravel::prelude::*;

#[auth::page(verify_email)]
pub async fn verify(verification: EmailVerification<User>) -> laravel::Result<Redirect> {
    verification.verify().await?;

    Ok(Redirect::intended(dashboard::show, ()).with("status", "Your email is verified."))
}
```

`verify` checks that the link is valid and was sent to the logged-in user, then sets the user's `email_verified_at` to now. Opening a link twice works.

When the link doesn't check out, `verify` fails:

- A guest goes to the login page. Once they log in, `Redirect::intended` brings them back to the link.
- An expired or changed link gets a `403` with an [`InvalidSignature`](urls.md#responding-to-invalid-signed-routes) error.
- A link for another user, or for an address the user no longer has, gets a `403` with an `InvalidVerificationLink` error.

You may [render](errors.md) either error as a page that offers a new link.

<a name="requiring-a-verified-email"></a>
### Requiring a verified email

The `EnsureEmailIsVerified` middleware lets only users who have verified their email through. Put it after `Authenticate`:

```rust
use laravel::auth::{Authenticate, EnsureEmailIsVerified};

route.middleware(Authenticate).middleware(EnsureEmailIsVerified).group(|route| {
    route.get("/billing", billing::show);
});
```

It sends a user who hasn't verified their email to the page marked `#[auth::page(verification_notice)]`, and `Redirect::intended` in your `verify` handler sends them back. A request that expects JSON gets a `403` instead.

To check a user yourself, call `user.has_verified_email()`.

<a name="changing-the-email"></a>
### Changing a user's email

A new address needs verifying too. When a user changes their email, clear `email_verified_at` in the same update, then send a link to the new address:

```rust
use laravel::auth::{Authenticated, EmailVerification};
use laravel::model::update;
use laravel::prelude::*;
use laravel::validation::{Valid, Validate};

#[derive(Deserialize, Validate)]
#[validate(public)]
pub struct UpdateEmail {
    #[validate(required, email)]
    email: String,
}

pub async fn update_email(
    Authenticated(mut user): Authenticated<User>,
    verification: EmailVerification<User>,
    Valid(form): Valid<UpdateEmail>,
) -> laravel::Result<Redirect> {
    update!(user { email: &form.email, email_verified_at: None }).await?;

    verification.send_link(&user).await?;

    Ok(Redirect::back())
}
```

Links sent to the old address stop working.

<a name="customizing-the-verification-email"></a>
### Customizing the verification email

The verification email is `laravel::auth::VerificationEmail`, with the subject "Verify your email address". To change its wording or layout, copy the framework's `resources/views/auth/verify-email.html` to `resources/views/vendor/laravel/auth/verify-email.html` in your application, and edit your copy. The view receives `url` and `minutes`, as the reset email's does.

To send a [mailable](mail.md#writing-mailables) of your own, build the link with `url`, and queue your mailable instead of calling `send_link`. Here, `Welcome` is your own mailable, with `name` and `url` fields:

```rust
use laravel::auth::{Authenticated, EmailVerification, MustVerifyEmail};
use laravel::mail;
use laravel::prelude::*;

pub async fn resend(user: Authenticated<User>, verification: EmailVerification<User>) -> laravel::Result<Redirect> {
    if !user.has_verified_email() {
        let url = verification.url(&user)?;

        mail::to(&user).queue(Welcome { name: user.name.clone(), url }).await?;
    }

    Ok(Redirect::back().with("status", "We've sent you a new verification link."))
}
```

<a name="writing-your-own-provider"></a>
## Choosing who can log in

`model::Users` lets every user in your `users` table log in. To keep some out, such as suspended accounts, implement `UserProvider` for a [service](container.md) of your own, and register the session guard with it.

The provider has two queries. `find_for_login` finds the user who logs in with an email. `find` loads the logged-in user on every later request, from the ID in the session or the "remember me" cookie. Leave a user out of `find_for_login` to keep them from logging in. Leave them out of `find` too, to log them out if they're already logged in.

Say your `users` table has a nullable `suspended_at` column. This provider, in `src/models/users.rs`, leaves suspended users out of both queries:

```rust
use laravel::auth::UserProvider;
use laravel::container::Service;
use laravel::hash::PasswordHash;
use laravel::model::update;

use crate::models::User;

#[derive(Service)]
pub struct Users;

impl UserProvider for Users {
    type User = User;

    async fn find(&self, id: &i64) -> laravel::Result<Option<User>> {
        User::first_where(User::id.eq(id) & User::suspended_at.is_null()).await
    }

    async fn find_for_login(&self, email: &str) -> laravel::Result<Option<User>> {
        User::first_where(User::email.eq(email) & User::suspended_at.is_null()).await
    }

    async fn update_password(&self, user: &User, password: &PasswordHash) -> laravel::Result<()> {
        let mut user = user.clone();

        update!(user { password }).await
    }

    async fn update_remember_token(&self, user: &User, token: &str) -> laravel::Result<()> {
        let mut user = user.clone();

        update!(user { remember_token: token }).quietly().await
    }
}
```

Then register it in `src/app.rs` in place of `model::Users`:

```rust
.with_auth(|auth, _| {
    auth.session::<Users>();
})
```

If your users [verify their email](#setting-up-verification), the provider also implements `mark_email_as_verified`, which sets `email_verified_at`:

```rust
async fn mark_email_as_verified(&self, user: &User) -> laravel::Result<()> {
    let mut user = user.clone();

    update!(user { email_verified_at: laravel::now() }).await
}
```

<a name="request-guards"></a>
## Authenticating requests without a session

An API client, such as a mobile app or another server, sends a token with each request instead of a session cookie. To authenticate those requests, implement `RequestGuard` for a [service](container.md). Its `user` method returns the user that the request's token belongs to, or `None`.

Store a hash of each token, not the token itself, so a leaked database doesn't leak working tokens. Say your `users` table has an `api_token` column that holds the token's SHA-256 hash, which you compute with the [`sha2`](https://docs.rs/sha2) and [`hex`](https://docs.rs/hex) crates. Add them with `cargo add sha2 hex`. This guard, in `src/http/guards.rs`, reads the token from the `Authorization: Bearer` header:

```rust
use laravel::auth::RequestGuard;
use laravel::container::Service;
use laravel::prelude::*;
use sha2::{Digest, Sha256};

use crate::models::User;

#[derive(Service)]
pub struct ApiTokens;

impl RequestGuard for ApiTokens {
    type User = User;

    async fn user(&self, request: &Request) -> laravel::Result<Option<User>> {
        let Some(token) = request.bearer_token() else {
            return Ok(None);
        };

        let hash = hex::encode(Sha256::digest(token));

        User::first_where(User::api_token.eq(hash)).await
    }
}
```

To protect routes with the guard, use `Authenticate::via`, which runs the guard for each request:

```rust
use laravel::auth::Authenticate;

route.middleware(Authenticate::via::<ApiTokens>()).group(|route| {
    route.get("/me", users::me);
});
```

If the guard returns `None`, the request gets what `Authenticate` gives a guest: a `401` for a request that expects JSON, or else a redirect to the login page. Otherwise, `Authenticated<User>`, `Auth<User>`, and `request.user()` return the guard's user in your handlers:

```rust
use laravel::auth::Authenticated;
use laravel::prelude::*;

pub async fn me(Authenticated(user): Authenticated<User>) -> Json<User> {
    Json(user)
}
```

A request guard needs no session, so it works on routes in the `api` group. Because there's no session there, `login`, `attempt`, `logout`, and `update_password` return a server error on those routes.

<a name="testing"></a>
## Testing

To send a test request as a logged-in user, use `acting_as`:

```rust
use laravel::model::create;
use laravel::testing::prelude::*;

#[laravel::test]
async fn the_dashboard_greets_the_user(app: Application) -> laravel::Result<()> {
    let user = create!(User { name: "Taylor", email: "taylor@laravel.com", password: "password" }).await?;

    app.get("/dashboard")
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_see("Hello, Taylor");

    Ok(())
}
```

`acting_as` works on routes that a [request guard](#request-guards) protects too, without running the guard.

To test logging in itself, create a user with a hashed password, and post to your login route:

```rust
use laravel::hash;
use laravel::model::create;
use laravel::testing::prelude::*;

#[laravel::test]
async fn users_can_log_in(app: Application) -> laravel::Result<()> {
    let password = hash::make("password").await?;

    create!(User { name: "Taylor", email: "taylor@laravel.com", password }).await?;

    let response = app
        .post("/login")
        .form([("email", "taylor@laravel.com"), ("password", "password")])
        .await;

    response.assert_redirect_to("/dashboard");

    app.get("/dashboard").with_cookies_from(&response).await.assert_ok();

    Ok(())
}
```

`with_cookies_from` sends the response's cookies, and with them the session, on the next request.

To test email verification, [fake mail](mail.md#testing), take the link from the queued `VerificationEmail`, and open it as the user:

```rust
use laravel::auth::VerificationEmail;
use laravel::mail;
use laravel::model::create;
use laravel::testing::prelude::*;

#[laravel::test]
async fn users_can_verify_their_email(app: Application) -> laravel::Result<()> {
    let mail = mail::fake();
    let user = create!(User { name: "Taylor", email: "taylor@laravel.com", password: "password" }).await?;

    app.post("/verify-email").acting_as(&user).await.assert_redirect();

    let emails = mail.queued::<VerificationEmail>();
    let text = emails[0].text().unwrap();
    let link = text.split_whitespace().find(|word| word.starts_with("http://localhost/verify-email/")).unwrap();

    app.get(link).acting_as(&user).await.assert_redirect_to_route(dashboard::show, ());

    Ok(())
}
```

To test a page for verified users, act as a user whose `email_verified_at` is already set.
