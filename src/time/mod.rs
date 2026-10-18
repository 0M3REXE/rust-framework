//! Dates and times. This module re-exports [Jiff](https://docs.rs/jiff), so
//! applications use Laravel Omega's version without adding the dependency.
//! [`Dates`] adds everyday checks, arithmetic and formatting. See
//! [`now`](crate::now).

pub use jiff::*;

mod dates;

pub use self::dates::{Dates, today};
