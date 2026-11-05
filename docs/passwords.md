# Resetting passwords

- [Introduction](#introduction)
- [Routing](#routing)
- [Sending reset links](#sending-reset-links)
- [Resetting the password](#resetting-the-password)
- [Checking a link before showing the form](#checking-a-link)
- [Customizing the reset email](#customizing-the-reset-email)

<a name="introduction"></a>
## Introduction

Users forget their passwords. Laravel Rust takes care of the reset tokens and the reset email, so your application only shows the forms. `Passwords<User>` makes and checks the tokens, emails the link, and saves the new password. Before you start, set up [authentication](authentication.md), so users can log in.

<a name="routing"></a>
## Routing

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
## Sending reset links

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
## Resetting the password

The link opens the handler that you [mark](authentication.md#marking-pages) with `#[auth::page(reset_password)]`, with the token in its `{token}` parameter and the email in its query string, as in `https://acme.test/reset-password/4Fq…?email=taylor%40laravel.com`. The page shows a form with the email, a new password, and the token in a hidden field. Its submission goes to `reset`:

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

`reset` checks the token, stores the new password, and returns the user. A token works once, for 60 minutes. When the token is wrong or has expired, `reset` fails as a validation error does, with "This password reset token is invalid." on the `email` field. Like [changing a password](authentication.md#changing-a-password), a reset logs the user out everywhere.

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
## Checking a link before showing the form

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
## Customizing the reset email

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
