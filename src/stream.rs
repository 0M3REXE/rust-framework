//! Streams: values that arrive over time, such as the events of an
//! [`EventStream`](crate::http::sse::EventStream).
//!
//! A [`Stream`] is the async version of an `Iterator`, so you may have to wait for each value.
//! [`StreamExt`] gives every stream its methods, such as `map`, `filter`, `then`, and `chain`.
//! Like any trait's methods, you can call them only where `StreamExt` is imported.
//! [`TryStreamExt`] adds methods for streams of `Result`s, such as `try_collect`.
//!
//! These traits come from the `futures-util` crate. Laravel re-exports them, so an application
//! doesn't need to depend on that crate.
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
//!
//! Methods that stream rows, such as a query's `cursor` and `chunk_by_id`, return a
//! [`BoxStream`], so a function that takes their stream can name its type:
//!
//! ```no_run
//! use laravel::model::model;
//! use laravel::stream::{BoxStream, TryStreamExt};
//!
//! #[model]
//! pub struct Post {
//!     pub id: i64,
//!     pub title: String,
//! }
//!
//! async fn titles(mut pages: BoxStream<'static, laravel::Result<Vec<Post>>>) -> laravel::Result<Vec<String>> {
//!     let mut titles = Vec::new();
//!     while let Some(page) = pages.try_next().await? {
//!         titles.extend(page.into_iter().map(|post| post.title));
//!     }
//!
//!     Ok(titles)
//! }
//!
//! # async fn example() -> laravel::Result<()> {
//! let titles = titles(Post::query().chunk_by_id(100)).await?;
//! # Ok(()) }
//! ```

#[doc(inline)]
pub use laravel_core::stream::{BoxStream, Stream, StreamExt, TryStreamExt, empty, iter, once};
