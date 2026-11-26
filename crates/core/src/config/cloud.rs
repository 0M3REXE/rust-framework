//! The `cloud` configuration section, which [Laravel Cloud](https://cloud.laravel.com) sets.

use std::str::FromStr;

use serde::Deserialize;

use super::Section;

/// Where the application sends Laravel Cloud its log lines and errors.
///
/// Laravel Cloud sets these variables, so an application doesn't set them itself.
///
/// | Field | Variable | Default |
/// | --- | --- | --- |
/// | `socket` | `LARAVEL_CLOUD_LOG_SOCKET` | `unix:///tmp/cloud-init.sock` |
/// | `command_uuid` | `LARAVEL_CLOUD_COMMAND_UUID` | None |
///
/// The [`laravel-cloud-socket`](super::logging::LogChannel::laravel_cloud_socket) log channel
/// writes to the socket. With `exceptions` set, the application also sends each error it
/// reports there. Laravel Cloud's exceptions page doesn't support Laravel Rust yet, so
/// `LARAVEL_CLOUD_EXCEPTIONS` isn't read, and reported errors reach Laravel Cloud as log lines.
#[derive(Debug, Clone, PartialEq, Eq, Section)]
pub struct Cloud {
    /// The socket where Laravel Cloud receives log lines and events, such as
    /// `unix:///tmp/cloud-init.sock` or `tcp://127.0.0.1:9000`.
    #[env("LARAVEL_CLOUD_LOG_SOCKET", default = "unix:///tmp/cloud-init.sock")]
    pub socket: String,
    /// How the application reports errors to Laravel Cloud, or `None` to keep them out of
    /// Laravel Cloud's exceptions page.
    pub exceptions: Option<Exceptions>,
    /// The ID of the command that Laravel Cloud runs, such as one from its Commands page, which
    /// ties the command's errors to its run.
    #[env("LARAVEL_CLOUD_COMMAND_UUID")]
    pub command_uuid: Option<String>,
}

/// What Laravel Cloud receives with each reported error, and which values it receives redacted.
///
/// A redacted value keeps only its length, such as `[8 bytes redacted]`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Exceptions {
    /// Whether Laravel Cloud receives the error instead of the logs. When it's `false`, the
    /// application logs the error too.
    pub stop: bool,
    /// Whether Laravel Cloud receives the input of a failed request.
    pub capture_request_payload: bool,
    /// The input fields to redact, at any depth.
    pub redact_request_payload_fields: Vec<String>,
    /// The request headers to redact, in any letter case. An `Authorization` header keeps its
    /// scheme, and a `Cookie` header keeps the names of its cookies.
    pub redact_headers: Vec<String>,
    /// The command arguments and options to redact.
    pub redact_command_input_fields: Vec<String>,
}

impl Default for Exceptions {
    fn default() -> Self {
        let strings = |values: &[&str]| values.iter().map(|&value| value.to_owned()).collect();

        Self {
            stop: true,
            capture_request_payload: false,
            redact_request_payload_fields: strings(&[
                "_token",
                "password",
                "password_confirmation",
                "current_password",
            ]),
            redact_headers: strings(&[
                "Authorization",
                "Cookie",
                "Proxy-Authorization",
                "X-CSRF-TOKEN",
                "X-XSRF-TOKEN",
            ]),
            redact_command_input_fields: strings(&["token", "password", "key", "secret"]),
        }
    }
}

/// Parses Laravel Cloud's JSON, in which each setting it leaves out keeps its default.
impl FromStr for Exceptions {
    type Err = serde_json::Error;

    fn from_str(json: &str) -> Result<Self, Self::Err> {
        serde_json::from_str(json)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Env;

    #[test]
    fn laravel_clouds_settings_replace_only_the_defaults_they_name() {
        let exceptions: Exceptions = r#"{"capture_request_payload":true,"redact_headers":["X-Api-Key"]}"#
            .parse()
            .unwrap();

        assert!(exceptions.capture_request_payload);
        assert_eq!(exceptions.redact_headers, ["X-Api-Key"]);
        assert!(exceptions.stop);
        assert_eq!(
            exceptions.redact_command_input_fields,
            ["token", "password", "key", "secret"]
        );
    }

    #[test]
    fn errors_stay_off_laravel_clouds_exceptions_page_until_it_supports_laravel_rust() {
        let cloud = Cloud::from_env(&Env::from_iter([("LARAVEL_CLOUD_EXCEPTIONS", "{}")]));

        assert_eq!(cloud.exceptions, None);
        assert_eq!(cloud.socket, "unix:///tmp/cloud-init.sock");
    }
}
