//! Values for the headers htmx reads. It reads them with
//! `xhr.getResponseHeader`, which decodes their bytes as Latin-1, so text
//! beyond ASCII is escaped to arrive intact: `Tâche` would arrive as `TÃ¢che`.

use std::borrow::Cow;
use std::fmt::Write;

use http::HeaderValue;
use percent_encoding::{CONTROLS, utf8_percent_encode};
use serde_json::Value;

use crate::error::{Error, Result};

/// A header value, or an error saying which header couldn't take it.
pub(super) fn value(name: &str, value: &str) -> Result<HeaderValue> {
    HeaderValue::from_str(value).map_err(|_| Error::msg(500, format!("`{value}` can't be sent in the `{name}` header")))
}

/// A URL with its non-ASCII characters percent-encoded, as browsers encode
/// URLs typed into the address bar.
pub(super) fn url(url: &str) -> Cow<'_, str> {
    utf8_percent_encode(url, CONTROLS).into()
}

/// JSON with its non-ASCII characters escaped, as `â`, which is still
/// the same JSON.
pub(super) fn json(value: &Value) -> String {
    let json = value.to_string();
    if json.is_ascii() {
        return json;
    }

    let mut escaped = String::with_capacity(json.len() + 16);
    for character in json.chars() {
        if character.is_ascii() {
            escaped.push(character);
        } else {
            // Outside strings, JSON is ASCII, so this is always in one.
            for unit in character.encode_utf16(&mut [0; 2]) {
                let _ = write!(escaped, "\\u{unit:04x}");
            }
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn urls_are_percent_encoded_beyond_ascii() {
        assert_eq!(url("/tasks?q=a b"), "/tasks?q=a b");
        assert_eq!(url("/tâches/café"), "/t%C3%A2ches/caf%C3%A9");
    }

    #[test]
    fn json_is_escaped_beyond_ascii() {
        assert_eq!(json(&json!({"toast": "Saved"})), r#"{"toast":"Saved"}"#);
        assert_eq!(
            json(&json!({"tâche": "Ajoutée — 🚀"})),
            r#"{"t\u00e2che":"Ajout\u00e9e \u2014 \ud83d\ude80"}"#
        );

        let escaped = json(&json!({"tâche": "Ajoutée — 🚀"}));
        assert_eq!(
            serde_json::from_str::<Value>(&escaped).unwrap(),
            json!({"tâche": "Ajoutée — 🚀"})
        );
    }
}
