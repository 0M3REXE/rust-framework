//! Middleware: code that runs around the handling of a request, and the
//! framework's own middleware.

pub(crate) mod cache;
mod cors;
mod forgery;
pub(crate) mod hosts;
mod input;
pub(crate) mod limits;
pub(super) mod pipeline;
mod proxies;
mod signature;
mod spoofing;
mod throttle;

pub use self::cache::CacheHeaders;
pub use self::cors::HandleCors;
pub use self::forgery::PreventRequestForgery;
pub use self::hosts::TrustHosts;
pub use self::input::{ConvertEmptyStringsToNull, TrimStrings};
pub use self::limits::{LimitBody, LimitUploads, TimedOut, Timeout};
pub use self::proxies::InvalidProxy;
pub(crate) use self::proxies::TrustProxies;
pub(crate) use self::proxies::TrustedClient;
pub use self::signature::ValidateSignature;
pub use self::spoofing::SpoofMethods;
pub use self::throttle::Throttle;
