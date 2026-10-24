use std::sync::Arc;

use http::Method;

use super::{ErasedGuard, INTENDED, Registry};
use crate::container::Services;
use crate::error::Result;
use crate::http::middleware::{Middleware, Next};
use crate::http::{Redirect, Request, Response};
use crate::routing::url::route_to;

/// Lets only logged-in users through, as the default guard decides.
///
/// It sends a guest to the guard's [`redirect_guests_to`](super::SessionGuard::redirect_guests_to)
/// route. For a `GET` request, the session remembers the page for [`Redirect::intended`]. A
/// request that expects JSON, or a guard without that route, gets a `401` instead.
///
/// ```no_run
/// # use laravel::routing::Router;
/// # async fn show() {}
/// use laravel::auth::Authenticate;
///
/// # fn routes(route: &mut Router) {
/// route.get("/dashboard", show).middleware(Authenticate);
/// # }
/// ```
#[derive(Debug, Clone, Copy, Default)]
pub struct Authenticate;

impl Middleware for Authenticate {
    async fn handle(&self, mut request: Request, next: Next) -> Result<Response> {
        let guard = default_guard(&request).await?;

        if guard.authenticated(&mut request).await? {
            return Ok(next.run(request).await);
        }

        let login = guard.redirects().guests.filter(|_| !request.expects_json());
        let Some(login) = login else {
            return Err(crate::abort_with(401, "Unauthenticated."));
        };

        if *request.method() == Method::GET {
            request.session()?.put(INTENDED, request.full_url());
        }

        Ok(Response::new(Redirect::to(route_to(login, ())?)))
    }
}

/// Sends logged-in users, as the default guard decides, to the guard's
/// [`redirect_users_to`](super::SessionGuard::redirect_users_to) route, or else the home page.
/// Use it for pages only guests need, such as the login page.
#[derive(Debug, Clone, Copy, Default)]
pub struct RedirectIfAuthenticated;

impl Middleware for RedirectIfAuthenticated {
    async fn handle(&self, mut request: Request, next: Next) -> Result<Response> {
        let guard = default_guard(&request).await?;

        if !guard.authenticated(&mut request).await? {
            return Ok(next.run(request).await);
        }

        let home = match guard.redirects().users {
            Some(home) => route_to(home, ())?,
            None => crate::url::to("/"),
        };

        Ok(Response::new(Redirect::to(home)))
    }
}

async fn default_guard(request: &Request) -> Result<Arc<dyn ErasedGuard>> {
    let services = request
        .extension::<Services>()
        .ok_or_else(|| crate::abort_with(500, "Authentication needs the application's services"))?;

    Ok(Arc::clone(services.resolve::<Registry>().await?.default_guard()?))
}
