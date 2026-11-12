use std::fmt;
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use http::{Method, StatusCode, header};
use serde::Serialize;
use serde_json::Value;

use crate::config::Config;
use crate::context::Context;
use crate::error::Result;
use crate::http::middleware::ValidateSignature;
use crate::http::{IntoResponse, IntoStatusCode, Request, Response};
use crate::routing::Router;
use crate::routing::signed;
use crate::routing::url::encode_segment;
use crate::time::Moment;

const PATH: &str = "/_workflow/resume";

/// A signed URL that resumes the runs waiting for `token` with `value` when anyone requests it,
/// with any method, as [`resume`](super::resume) does. Put it in an email, such as an "Approve"
/// link for a manager.
///
/// ```no_run
/// use laravel::time::ToSpan;
/// use laravel::workflow;
///
/// #[derive(serde::Serialize, serde::Deserialize)]
/// enum Decision { Approved, Rejected }
///
/// # fn example(token: &str) -> laravel::Result<()> {
/// let approve = workflow::resume_url(token, Decision::Approved)?.expires(3.days());
/// let link = approve.to_string();
/// # Ok(()) }
/// ```
///
/// The URL is signed with the application's key, so a caller can't change its token or value.
/// Building it reads nothing and records nothing, so a run that builds it again on a replay
/// changes nothing. The route answers `202 Accepted` unless you set the response with
/// [`redirect`](ResumeUrl::redirect) or [`respond`](ResumeUrl::respond).
///
/// # Errors
///
/// Fails when the value doesn't serialize, or there's no `APP_KEY` to sign with.
///
/// # Panics
///
/// Panics outside an application context.
#[track_caller]
pub fn resume_url(token: impl AsRef<str>, value: impl Serialize) -> Result<ResumeUrl> {
    let url = ResumeUrl::new(
        &Context::expect("laravel::workflow::resume_url()"),
        token.as_ref(),
        Some(serde_json::to_string(&value)?),
    );
    url.check()?;

    Ok(url)
}

/// A signed URL that resumes the runs waiting for `token` with the JSON body of a request to it,
/// for a service that calls back when it finishes, such as a payment provider. A request without a
/// body resumes them with `null`, and one whose body isn't JSON gets a `400`.
///
/// ```no_run
/// use laravel::workflow;
///
/// # fn example(run_id: laravel::workflow::RunId) -> laravel::Result<()> {
/// let callback = workflow::webhook_url(format!("scans.{run_id}"))?.respond(200, "OK");
/// # Ok(()) }
/// ```
///
/// The run decodes the body as the type its [`wait_for`](super::Run::wait_for) names, and a body
/// that doesn't decode fails the run. Anyone with the URL can send any body, so wait for a type
/// that accepts what the service sends, such as `serde_json::Value`.
///
/// # Errors
///
/// Fails when there's no `APP_KEY` to sign with.
///
/// # Panics
///
/// Panics outside an application context.
#[track_caller]
pub fn webhook_url(token: impl AsRef<str>) -> Result<ResumeUrl> {
    let url = ResumeUrl::new(
        &Context::expect("laravel::workflow::webhook_url()"),
        token.as_ref(),
        None,
    );
    url.check()?;

    Ok(url)
}

/// A signed URL that resumes a wait, from [`resume_url`] or [`webhook_url`]. It displays and
/// serializes as the URL.
#[derive(Clone)]
#[must_use]
pub struct ResumeUrl {
    config: Arc<Config>,
    root: String,
    path: String,
    value: Option<String>,
    expires: Option<u64>,
    reply: Reply,
}

/// The response the route sends once it has resumed the wait.
#[derive(Clone, Debug)]
enum Reply {
    Accepted,
    Redirect(String),
    Respond(StatusCode, String),
}

impl ResumeUrl {
    fn new(context: &Context, token: &str, value: Option<String>) -> Self {
        Self {
            config: Arc::clone(context.config()),
            root: context.root().to_owned(),
            path: format!("{PATH}/{}", encode_segment(token)),
            value,
            expires: None,
            reply: Reply::Accepted,
        }
    }

    /// Stop the URL working at `expiration`: a span from now, such as `3.days()`, or the
    /// [`Moment`] it expires at.
    pub fn expires(mut self, expiration: impl Into<Moment>) -> Self {
        let time = expiration.into().time();
        self.expires = Some(time.duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs()));
        self
    }

    /// Answer the request with a `303 See Other` redirect, such as to a page that thanks the
    /// manager who clicked "Approve".
    pub fn redirect(mut self, to: impl Into<String>) -> Self {
        self.reply = Reply::Redirect(to.into());
        self
    }

    /// Answer the request with this status and plain text body, such as the `200` and `OK` a
    /// service expects.
    ///
    /// # Panics
    ///
    /// Panics when a number isn't a status code from 100 to 999.
    #[track_caller]
    pub fn respond(mut self, status: impl IntoStatusCode, body: impl Into<String>) -> Self {
        self.reply = Reply::Respond(status.into_status_code(), body.into());
        self
    }

    fn check(&self) -> Result<()> {
        signed::sign_path(&self.config.app, &self.root, &self.path).map(drop)
    }

    fn query(&self) -> String {
        let mut query = Vec::new();
        if let Some(value) = &self.value {
            query.push(("value", value.clone()));
        }
        if let Some(expires) = self.expires {
            query.push(("expires", expires.to_string()));
        }
        match &self.reply {
            Reply::Accepted => {}
            Reply::Redirect(to) => query.push(("redirect", to.clone())),
            Reply::Respond(status, body) => {
                query.push(("status", status.as_u16().to_string()));
                query.push(("body", body.clone()));
            }
        }

        serde_urlencoded::to_string(query).expect("string pairs are URL encodable")
    }
}

impl fmt::Display for ResumeUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let query = self.query();
        let path = if query.is_empty() {
            self.path.clone()
        } else {
            format!("{}?{query}", self.path)
        };

        // The constructors checked that the application has a key to sign with...
        f.write_str(&signed::sign_path(&self.config.app, &self.root, &path).map_err(|_| fmt::Error)?)
    }
}

impl fmt::Debug for ResumeUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResumeUrl")
            .field("path", &self.path)
            .field("value", &self.value)
            .field("expires", &self.expires)
            .field("reply", &self.reply)
            .finish_non_exhaustive()
    }
}

impl Serialize for ResumeUrl {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

/// Register the route that serves resume URLs.
pub(crate) fn routes(route: &mut Router) {
    route
        .on(&[Method::GET, Method::POST], &format!("{PATH}/{{token}}"), resume)
        .middleware(ValidateSignature::new());
}

async fn resume(request: Request) -> Result<Response> {
    // A HEAD request, as a link checker sends, changes nothing...
    if request.method() == Method::HEAD {
        return Ok((StatusCode::METHOD_NOT_ALLOWED, [(header::ALLOW, "GET, POST")], ()).into_response());
    }

    let token = request.route("token").unwrap_or_default().to_owned();
    // The signature covers the query as it arrived, so read it raw, before input middleware...
    let query: Vec<(String, String)> =
        serde_urlencoded::from_str(request.uri().query().unwrap_or_default()).unwrap_or_default();
    let param = |name: &str| {
        query
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    };

    let value: Value = match (param("value"), request.content()) {
        (Some(value), _) => serde_json::from_str(value)?,
        (None, Some(body)) if !body.is_empty() => serde_json::from_slice(body)
            .map_err(|error| crate::abort_with(StatusCode::BAD_REQUEST, format!("Invalid JSON body: {error}")))?,
        (None, _) => Value::Null,
    };
    super::resume(token, value).await?;

    Ok(match (param("redirect"), param("status")) {
        (Some(to), _) => (StatusCode::SEE_OTHER, [(header::LOCATION, to.to_owned())], ()).into_response(),
        (None, Some(status)) => {
            let status = StatusCode::from_u16(status.parse()?)?;
            (status, param("body").unwrap_or_default().to_owned()).into_response()
        }
        (None, None) => StatusCode::ACCEPTED.into_response(),
    })
}
