//! Routing: registering routes, matching requests to them, and generating
//! URLs to them from their handlers.

pub(crate) mod assets;
mod handler;
mod path;
mod router;
pub(crate) mod signed;
pub(crate) mod table;
mod url;

pub(crate) use self::handler::HandlerId;
pub use self::handler::RouteHandler;
pub use self::path::Path;
pub(crate) use self::router::join;
pub use self::router::{Route, RouteGroup, Router};
pub use self::signed::{Expiration, InvalidSignature, signed_route, temporary_signed_route};
pub use self::table::{CurrentRoute, RouteInfo, RouteTable};
pub(crate) use self::table::{Group, RouteFiles};
pub use self::url::{Params, RouteParam, RouteParams, route, url, vendor_asset};
