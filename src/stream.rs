//! Streams: values that arrive over time, such as the events of an
//! [`EventStream`](crate::http::sse::EventStream).
//!
//! A [`Stream`] is the async version of an `Iterator`: each value may make
//! you wait for it. [`StreamExt`] gives every stream its methods, such as
//! `map`, `filter`, `then` and `chain`; like any trait's methods, they can
//! only be called where it's imported. Both are the `futures-util` crate's,
//! re-exported so an application can stream with nothing but Laravel Omega.
//!
//! ```
//! use laravel::stream::{self, StreamExt};
//!
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() {
//! let doubled: Vec<u32> = stream::iter([1, 2, 3]).map(|n| n * 2).collect().await;
//!
//! assert_eq!(doubled, [2, 4, 6]);
//! # }
//! ```

pub use futures_util::stream::{Stream, StreamExt, empty, iter, once};
