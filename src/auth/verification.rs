use std::fmt;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::FromRequestParts;
use futures_util::future::BoxFuture;
use http::request::Parts;
use sha1::{Digest, Sha1};
use subtle::ConstantTimeEq;

use super::{Auth, Authenticatable, Pages, Provider, Registry, UserProvider};
use crate::container::Services;
use crate::error::{Error, Result};
use crate::http::Request;
use crate::mail::{self, Address, Mailable, Message};
use crate::routing::HandlerId;
use crate::routing::signed::temporary_signed_route_to;
use crate::view::{data, view};

/// How long a verification link works.
const LIFETIME: Duration = Duration::from_secs(60 * 60);

/// The message a verification link for another user or an old email address gets.
const INVALID: &str = "This verification link is invalid.";

/// A user who verifies their email address before using parts of the application.
///
/// Derive it. The derive reads the `email` and `email_verified_at` fields:
///
/// ```
/// use laravel::auth::{Authenticatable, MustVerifyEmail};
/// use laravel::hash::PasswordHash;
/// use laravel::time::Timestamp;
///
/// #[derive(Clone, Authenticatable, MustVerifyEmail)]
/// pub struct User {
///     pub id: i64,
///     pub email: String,
///     pub email_verified_at: Option<Timestamp>,
///     pub password: Option<PasswordHash>,
///     pub remember_token: Option<String>,
/// }
/// ```
///
/// The email field is a `String`. The verification field is an `Option` of a
/// [`Timestamp`](crate::time::Timestamp), a [`civil::DateTime`](crate::time::civil::DateTime), or a
/// [`Zoned`](crate::time::Zoned), or a `bool`. Mark fields with other names with `#[auth(email)]`
/// or `#[auth(email_verified_at)]`.
///
/// A struct without one of the two fields doesn't compile:
///
/// ```compile_fail
/// #[derive(Clone, laravel::auth::MustVerifyEmail)]
/// pub struct User {
///     pub email: String,
/// }
/// ```
///
/// To compute these values another way, implement the trait yourself.
pub trait MustVerifyEmail: Authenticatable {
    /// The address that verification emails go to. A verification link works only while the user
    /// still has this address.
    fn email_for_verification(&self) -> &str;

    /// Whether the user has verified their email address.
    fn has_verified_email(&self) -> bool;
}

/// Marks users' email addresses as verified, for the session guard.
///
/// Implement it for the [`UserProvider`] that the session guard uses, and register the guard with
/// [`verify_emails`](super::SessionGuard::verify_emails):
///
/// ```no_run
/// # #[cfg(feature = "database")] mod example {
/// # use laravel::auth::{Authenticatable, MustVerifyEmail, UserProvider};
/// # use laravel::hash::PasswordHash;
/// # #[derive(Clone)] pub struct User { pub id: i64 }
/// # impl Authenticatable for User {
/// #     type Id = i64;
/// #     fn auth_id(&self) -> i64 { self.id }
/// #     fn auth_password(&self) -> Option<&PasswordHash> { None }
/// #     fn remember_token(&self) -> Option<&str> { None }
/// # }
/// # impl MustVerifyEmail for User {
/// #     fn email_for_verification(&self) -> &str { "" }
/// #     fn has_verified_email(&self) -> bool { false }
/// # }
/// # pub struct Users;
/// # impl UserProvider for Users {
/// #     type User = User;
/// #     async fn find(&self, _: &i64) -> laravel::Result<Option<User>> { Ok(None) }
/// #     async fn find_for_login(&self, _: &str) -> laravel::Result<Option<User>> { Ok(None) }
/// #     async fn update_password(&self, _: &User, _: &PasswordHash) -> laravel::Result<()> { Ok(()) }
/// #     async fn update_remember_token(&self, _: &User, _: &str) -> laravel::Result<()> { Ok(()) }
/// # }
/// use laravel::auth::VerifiesEmails;
/// use laravel::db;
///
/// impl VerifiesEmails for Users {
///     async fn mark_email_as_verified(&self, user: &User) -> laravel::Result<()> {
///         let id = user.id;
///         db::query!("update users set email_verified_at = current_timestamp where id = {id}").update().await?;
///         Ok(())
///     }
/// }
/// # }
/// ```
pub trait VerifiesEmails: UserProvider<User: MustVerifyEmail> {
    /// Store that the user has verified their email address.
    ///
    /// # Errors
    ///
    /// Fails when the change can't be stored.
    fn mark_email_as_verified(&self, user: &Self::User) -> impl Future<Output = Result<()>> + Send;
}

/// A [`VerifiesEmails`] provider, without its type.
pub(crate) trait Verifier<U>: Send + Sync {
    fn mark_email_as_verified<'a>(&'a self, user: &'a U) -> BoxFuture<'a, Result<()>>;
}

impl<P: VerifiesEmails> Verifier<P::User> for P {
    fn mark_email_as_verified<'a>(&'a self, user: &'a P::User) -> BoxFuture<'a, Result<()>> {
        Box::pin(VerifiesEmails::mark_email_as_verified(self, user))
    }
}

/// Resolves the session guard's [`Verifier`] from the container.
type ResolveVerifier<U> = fn(Services) -> BoxFuture<'static, Result<Arc<dyn Verifier<U>>>>;

/// How the session guard verifies its users' emails, which
/// [`verify_emails`](super::SessionGuard::verify_emails) registers.
pub(crate) struct Verification<U> {
    pub(crate) verifier: ResolveVerifier<U>,
    pub(crate) verified: fn(&U) -> bool,
}

impl<U: MustVerifyEmail> Verification<U> {
    pub(crate) fn of<P: VerifiesEmails<User = U>>() -> Self {
        Self {
            verifier: |services| Box::pin(async move { Ok(services.resolve::<P>().await? as Arc<dyn Verifier<U>>) }),
            verified: U::has_verified_email,
        }
    }
}

/// Email verification for users of type `U`: sending verification links, and verifying emails
/// with them.
///
/// Take it as a handler argument, on routes in the `web` group. It needs the session guard for
/// `U`, registered with [`verify_emails`](super::SessionGuard::verify_emails):
///
/// ```no_run
/// # mod app {
/// # use laravel::auth::{Authenticatable, MustVerifyEmail};
/// # use laravel::hash::PasswordHash;
/// # use laravel::mail::Address;
/// # #[derive(Clone)] pub struct User { pub email: String }
/// # impl Authenticatable for User {
/// #     type Id = u64;
/// #     fn auth_id(&self) -> u64 { 1 }
/// #     fn auth_password(&self) -> Option<&PasswordHash> { None }
/// #     fn remember_token(&self) -> Option<&str> { None }
/// # }
/// # impl MustVerifyEmail for User {
/// #     fn email_for_verification(&self) -> &str { &self.email }
/// #     fn has_verified_email(&self) -> bool { false }
/// # }
/// # impl From<&User> for Address { fn from(user: &User) -> Self { Address::new(&user.email) } }
/// # }
/// # mod dashboard { pub async fn show() {} }
/// # use app::*;
/// use laravel::auth::{self, Authenticated, EmailVerification};
/// use laravel::prelude::*;
///
/// async fn resend(user: Authenticated<User>, verification: EmailVerification<User>) -> laravel::Result<Redirect> {
///     verification.send_link(&user).await?;
///
///     Ok(Redirect::back().with("status", "We've sent you a new verification link."))
/// }
///
/// #[auth::page(verify_email)]
/// async fn verify(verification: EmailVerification<User>) -> laravel::Result<Redirect> {
///     verification.verify().await?;
///
///     Ok(Redirect::intended(dashboard::show, ()))
/// }
/// ```
///
/// A link is a temporary signed URL that works for 60 minutes, and only while the user has the
/// email address it was sent to. Links need no storage, so sending a new one leaves earlier ones
/// working.
pub struct EmailVerification<U: MustVerifyEmail> {
    auth: Auth<U>,
    provider: Arc<dyn Provider<U>>,
    verifier: Arc<dyn Verifier<U>>,
    request: Request,
    pages: Pages,
    /// The handler marked `#[auth::page(verify_email)]`, which links open.
    verify_page: HandlerId,
}

impl<U: MustVerifyEmail> fmt::Debug for EmailVerification<U> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EmailVerification").finish_non_exhaustive()
    }
}

impl<U: MustVerifyEmail, S: Send + Sync> FromRequestParts<S> for EmailVerification<U> {
    type Rejection = Error;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self> {
        let services = parts
            .extensions
            .get::<Services>()
            .cloned()
            .ok_or_else(|| crate::abort_with(500, "`EmailVerification` needs the application's services"))?;
        let registry = services.resolve::<Registry>().await?;
        let definition = registry.definition::<U>()?;
        let verification = definition.verification()?;
        let verify_page = registry
            .pages
            .verify_email
            .expect("the application starts only when `verify_emails` has a `verify_email` page")
            .handler;

        Ok(Self {
            auth: Auth::of(parts).await?,
            provider: (definition.provider)(services.clone()).await?,
            verifier: (verification.verifier)(services).await?,
            request: Request::from_http(http::Request::from_parts(parts.clone(), Body::empty())),
            pages: registry.pages,
            verify_page,
        })
    }
}

impl<U: MustVerifyEmail> EmailVerification<U> {
    /// Email the user a link that verifies their email address, unless they've verified it.
    ///
    /// It queues a [`VerificationEmail`] with the user's [`url`](Self::url) to `mail::to(&user)`,
    /// so `&U` must convert into an [`Address`].
    ///
    /// # Errors
    ///
    /// Fails when the link can't be signed, or the email can't be rendered or queued.
    pub async fn send_link(&self, user: &U) -> Result<()>
    where
        for<'a> &'a U: Into<Address>,
    {
        if user.has_verified_email() {
            return Ok(());
        }

        mail::to(user).queue(VerificationEmail { url: self.url(user)? }).await
    }

    /// The link that verifies the user's email address, for an email of your own. It opens the
    /// handler marked [`#[auth::page(verify_email)]`](macro@super::page), with the user's ID and a
    /// hash of their email address as the route's `{id}` and `{hash}` parameters, and works for 60
    /// minutes.
    ///
    /// # Errors
    ///
    /// Fails when there's no `APP_KEY` to sign the link with, or the user's ID can't be serialized.
    pub fn url(&self, user: &U) -> Result<String> {
        temporary_signed_route_to(
            self.verify_page,
            LIFETIME,
            [
                ("id", super::id_string(&user.auth_id())?),
                ("hash", hash(user.email_for_verification())),
            ],
        )
    }

    /// Verify the logged-in user's email address with the link the request opened, and return the
    /// user. A user who already verified their email gets the same result, so opening a link
    /// twice works.
    ///
    /// It checks that the link is signed and hasn't expired, and that it was sent to the logged-in
    /// user at their current address. Then it stores the verification with the provider's
    /// [`mark_email_as_verified`](VerifiesEmails::mark_email_as_verified).
    ///
    /// # Errors
    ///
    /// A guest gets what [`Authenticate`](super::Authenticate) gives them, so they come back to the
    /// link once they log in. A link that was changed, never signed, or has expired fails with a
    /// `403` [`InvalidSignature`](crate::url::InvalidSignature). A link for another user, or for
    /// an address the user no longer has, fails with a `403`. Fails when the provider fails.
    pub async fn verify(&self) -> Result<U> {
        let Some(user) = self.auth.user().await? else {
            return Err(super::middleware::reject_guest(&self.request, self.pages)?);
        };
        self.request
            .validate_signature(&[])
            .map_err(|invalid| Error::new(403, invalid))?;

        let id = super::id_string(&user.auth_id())?;
        let hash = hash(user.email_for_verification());
        let matches = |name, expected: &str| {
            let given = self.request.route(name).unwrap_or_default();
            bool::from(given.as_bytes().ct_eq(expected.as_bytes()))
        };
        if !(matches("id", &id) & matches("hash", &hash)) {
            return Err(crate::abort_with(403, INVALID));
        }
        if user.has_verified_email() {
            return Ok(user);
        }

        self.verifier.mark_email_as_verified(&user).await?;
        match self.provider.find(&user.auth_id()).await? {
            Some(user) => Ok(user),
            None => Err(super::middleware::reject_guest(&self.request, self.pages)?),
        }
    }
}

/// The email that [`EmailVerification::send_link`] queues. It shows a button that opens `url`,
/// and how long the link works.
///
/// Its view is `laravel::auth.verify-email`. To change it, copy the framework's
/// `resources/views/auth/verify-email.html` to
/// `resources/views/vendor/laravel/auth/verify-email.html` and edit the copy.
#[derive(Debug, Clone)]
pub struct VerificationEmail {
    /// The link that verifies the address, from [`EmailVerification::url`].
    pub url: String,
}

impl Mailable for VerificationEmail {
    fn build(self) -> Result<Message> {
        let minutes = LIFETIME.as_secs() / 60;

        Ok(Message::new()
            .subject("Verify your email address")
            .view(view("laravel::auth.verify-email", data! { url => self.url, minutes })))
    }
}

/// The `{hash}` in a verification link: the SHA-1 of the email address, in hex, as Laravel Classic
/// makes it. The link's signature makes it unforgeable, so it only ties the link to the address.
fn hash(email: &str) -> String {
    hex::encode(Sha1::digest(email.as_bytes()))
}
