# Email verification

- [Introduction](#introduction)
- [Setting up verification](#setting-up-verification)
- [Sending verification links](#sending-verification-links)
- [Verifying the email](#verifying-the-email)
- [Requiring a verified email](#requiring-a-verified-email)
- [Changing a user's email](#changing-the-email)
- [Customizing the verification email](#customizing-the-verification-email)
- [Testing](#testing)

<a name="introduction"></a>
## Introduction

Many applications check that users own the email address they signed up with before letting them use the app. Laravel Rust can email users a link that verifies their address, and keep them out of routes until they open it. Before you start, set up [authentication](authentication.md), so users can log in.

<a name="setting-up-verification"></a>
## Setting up verification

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
## Sending verification links

Take `EmailVerification<User>` as a handler argument, and pass the user to `send_link`. Send a link when the user signs up. This version of the [sign-up handler](authentication.md#logging-in-a-user-you-already-have) takes the same `SignUp` form:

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
## Verifying the email

The link opens the handler that you [mark](authentication.md#marking-pages) with `#[auth::page(verify_email)]`. Call `verify` there:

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
## Requiring a verified email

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
## Changing a user's email

A new address needs verifying too. When a user changes their email, clear `email_verified_at` in the same update, then send a link to the new address:

```rust
use laravel::auth::{Authenticated, EmailVerification};
use laravel::model::update;
use laravel::prelude::*;
use laravel::validation::{Valid, Validate};

#[derive(Deserialize, Validate)]
#[validate(authenticated)]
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
## Customizing the verification email

The verification email is `laravel::auth::VerificationEmail`, with the subject "Verify your email address". To change its wording or layout, copy the framework's `resources/views/auth/verify-email.html` to `resources/views/vendor/laravel/auth/verify-email.html` in your application, and edit your copy. The view receives `url` and `minutes`, as the [reset email's](passwords.md#customizing-the-reset-email) does.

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

<a name="testing"></a>
## Testing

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
