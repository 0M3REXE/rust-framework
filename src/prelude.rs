//! The extension traits and handler types most code uses, to import at once:
//!
//! ```
//! use laravel::prelude::*;
//!
//! async fn show(request: Request) -> laravel::Result<Redirect> {
//!     let name = request.string("name").or_abort(422)?;
//!     # let _ = name;
//!     Ok(Redirect::back())
//! }
//! ```
//!
//! Its traits add methods to existing types, such as `or_abort` on options,
//! `snake` on strings, `is_past` on dates and `with_cookie` on responses.
//! Those methods only work while the trait is in scope.
//! Its types and helpers are the ones most handlers and route files use. Import everything else
//! from its module, such as `laravel::foundation::ServiceProvider`, so the module's
//! name appears at the top of the file.
//!
//! It leaves out [`Result`](crate::Result) and [`Error`](crate::Error),
//! which would shadow the standard library's. Write them as `laravel::Result`
//! and `laravel::Error`.
//!
//! Tests import [`laravel::testing::prelude`](crate::testing::prelude) instead, which
//! adds the test clients' traits.

pub use crate::OrAbort;
pub use crate::auth::Authorizable;
pub use crate::container::Inject;
pub use crate::feature::HasFeatures;
pub use crate::foundation::Application;
pub use crate::http::{IntoResponse, Json, Redirect, Request, Response, StatusCode};
#[cfg(feature = "database")]
pub use crate::model::{LoadRelations as _, Relation as _};
pub use crate::routing::{Params, Router};
pub use crate::session::Session;
pub use crate::str::Str;
pub use crate::time::{Dates, ToSpan};
pub use crate::view::{data, view};
