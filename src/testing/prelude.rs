//! The [prelude](crate::prelude) plus the test clients' traits, so tests can send requests,
//! run commands and jobs, and check the database with one import:
//!
//! ```
//! use laravel::testing::prelude::*;
//!
//! # laravel::testing::__run(async {
//! let app = Application::configure().replace_env(laravel::config::Env::default()).create();
//!
//! app.get("/missing").await.assert_not_found();
//! app.command("list").await.assert_successful();
//! # });
//! ```

pub use crate::prelude::*;
pub use crate::queue::Job as _;
#[cfg(feature = "database")]
pub use crate::testing::InteractsWithDatabase;
pub use crate::testing::{MakesConsoleRequests, MakesHttpRequests, RunsJobs};
