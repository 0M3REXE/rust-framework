use std::sync::LazyLock;

use hmac::{Hmac, KeyInit, Mac};
use md5::{Digest, Md5};
use serde::Serialize;
use sha2::Sha256;

use crate::config::broadcast::Reverb;
use crate::http::client::{self, Client};

static CLIENT: LazyLock<Client> = LazyLock::new(|| {
    Client::new().configure_transport(|transport| {
        transport
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
    })
});

#[derive(Serialize)]
struct Event<'a> {
    name: &'a str,
    channels: &'a [String],
    data: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    socket_id: Option<&'a str>,
}

pub(super) async fn publish(settings: &Reverb, message: &super::Message) -> crate::Result<()> {
    let path = format!("/apps/{}/events", settings.app_id);
    let endpoint = format!("{}{path}", settings.endpoint.trim_end_matches('/'));

    for channels in message.channels.chunks(100) {
        let body = serde_json::to_vec(&Event {
            name: &message.name,
            channels,
            data: &message.data,
            socket_id: message.socket.as_deref(),
        })?;
        let query = signed_query(settings, &path, &body, crate::now().timestamp().as_second());
        let response = CLIENT
            .post(&endpoint)
            .query(query)
            .body(body, "application/json")
            .timeout(*settings.timeout)
            .stream()
            .await
            .map_err(|error| transport_error(&error))?;

        if !response.successful() {
            return Err(anyhow::anyhow!("Reverb publishing failed with HTTP status {}", response.status()).into());
        }
    }

    Ok(())
}

fn signed_query(settings: &Reverb, path: &str, body: &[u8], timestamp: i64) -> Vec<(&'static str, String)> {
    let mut query = vec![
        ("auth_key", settings.key.clone()),
        ("auth_timestamp", timestamp.to_string()),
        ("auth_version", "1.0".into()),
        ("body_md5", hex::encode(Md5::digest(body))),
    ];
    let canonical = query
        .iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<_>>()
        .join("&");
    let mut mac = Hmac::<Sha256>::new_from_slice(settings.secret.as_bytes()).expect("HMAC accepts keys of any length");
    mac.update(format!("POST\n{path}\n{canonical}").as_bytes());
    query.push(("auth_signature", hex::encode(mac.finalize().into_bytes())));

    query
}

fn transport_error(error: &client::Error) -> crate::Error {
    // Provider errors and their source chains can contain credentials or signed URLs...
    let reason = if error.is_timeout() {
        "Reverb publishing timed out"
    } else {
        "Reverb publishing failed while sending the HTTP request"
    };

    anyhow::anyhow!(reason).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signs_the_official_rest_api_example() {
        let settings = Reverb::new("3", "278d425bdf160c739803", "7ad3773142a6692b25b8");
        let channels = vec!["project-3".into()];
        let body = serde_json::to_vec(&Event {
            name: "foo",
            channels: &channels,
            data: r#"{"some":"data"}"#,
            socket_id: None,
        })
        .unwrap();

        assert_eq!(
            body,
            br#"{"name":"foo","channels":["project-3"],"data":"{\"some\":\"data\"}"}"#
        );
        let query = signed_query(&settings, "/apps/3/events", &body, 1_353_088_179);
        assert_eq!(query[3], ("body_md5", "ec365a775a4cd0599faeb73354201b6f".into()));
        assert_eq!(
            query[4],
            (
                "auth_signature",
                "da454824c97ba181a32ccc17a72625ba02771f50b50e1e7430e47a1f3f457e6c".into()
            )
        );
    }

    #[test]
    fn preserves_data_bytes_and_socket_exclusion() {
        let channels = vec!["private-orders.1".into()];
        let data = "{ \"order\": 1 }";
        let body = serde_json::to_value(Event {
            name: "OrderUpdated",
            channels: &channels,
            data,
            socket_id: Some("123.456"),
        })
        .unwrap();

        assert_eq!(body["data"], data);
        assert_eq!(body["socket_id"], "123.456");
    }
}
