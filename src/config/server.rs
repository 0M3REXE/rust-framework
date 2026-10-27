//! The `server` configuration section.

use super::Section;
use crate::time::ExactDuration;

/// Serving the application, read from the environment by [`Server::from_env`].
#[derive(Debug, Clone, PartialEq, Eq, Section)]
pub struct Server {
    /// The address to listen on. `0.0.0.0` listens on every interface, as a
    /// container needs.
    #[env("SERVER_HOST", default = "127.0.0.1")]
    pub host: String,
    /// The port to listen on.
    #[env("SERVER_PORT", default = 8000)]
    pub port: u16,
    /// How long requests in progress may take to finish when the server is
    /// told to stop. Keep it under your platform's own limit, such as
    /// Kubernetes' 30 second grace period.
    #[env("SERVER_SHUTDOWN_TIMEOUT", seconds, default = 20)]
    pub shutdown_timeout: ExactDuration,
    /// How many files one request may upload.
    /// The body limit caps the files' size but not their number, and each
    /// upload is written to a temporary file. A request with more is a `413`.
    #[env("SERVER_MAX_FILE_UPLOADS", default = 20)]
    pub max_file_uploads: usize,
    /// How many fields, other than files, one form may send, as a
    /// URL-encoded or multipart body. A request with more is a `413`.
    #[env("SERVER_MAX_INPUT_VARS", default = 1000)]
    pub max_input_vars: usize,
}
