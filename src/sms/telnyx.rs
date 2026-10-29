use std::sync::LazyLock;

use serde::Deserialize;
use serde_json::{Value, json};

use super::{SentSms, Sms};
use crate::config::sms::Telnyx;
use crate::http::client::{self, Client};
use crate::{Error, Result};

static CLIENT: LazyLock<Client> = LazyLock::new(|| {
    Client::new().configure_transport(|transport| {
        transport
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
    })
});

/// Sends text messages with Telnyx's `POST /v2/messages`.
pub(super) struct TelnyxTransport {
    settings: Telnyx,
}

impl TelnyxTransport {
    pub(super) const fn new(settings: Telnyx) -> Self {
        Self { settings }
    }

    pub(super) async fn send(&self, sms: &Sms) -> Result<SentSms> {
        if self.settings.key.is_empty() {
            return Err(Error::msg(
                500,
                "the Telnyx sender has no API key; set `TELNYX_KEY` or `TELNYX_API_KEY`",
            ));
        }
        let mut body = json!({ "to": sms.to().as_str(), "text": sms.text() });
        let fields = body.as_object_mut().expect("the payload is an object");
        if let Some(from) = sms.from() {
            fields.insert("from".into(), from.into());
        }
        match &self.settings.messaging_profile_id {
            Some(profile) => fields.insert("messaging_profile_id".into(), profile.as_str().into()),
            None if sms.from().is_none() => {
                return Err(Error::msg(
                    500,
                    "the Telnyx sender needs a `from` number or a messaging profile; set `SMS_FROM` or \
                     `TELNYX_MESSAGING_PROFILE_ID`",
                ));
            }
            None => None,
        };

        let response = CLIENT
            .post(format!("{}/v2/messages", self.settings.endpoint.trim_end_matches('/')))
            .token(&self.settings.key)
            .header("Idempotency-Key", sms.id())
            .json(body)
            .timeout(self.settings.timeout)
            .send()
            .await
            .map_err(|error| {
                Error::new(
                    500,
                    anyhow::Error::new(error).context("couldn't send the SMS to Telnyx"),
                )
            })?;
        if !response.successful() {
            return Err(rejection(response));
        }

        #[derive(Deserialize)]
        struct Created {
            data: Data,
        }
        #[derive(Deserialize)]
        struct Data {
            id: String,
        }
        let created: Created = response.json()?;

        Ok(SentSms::new(created.data.id))
    }
}

/// Telnyx's error, with the response as its source so a queued message can tell a rejection
/// from an outage...
fn rejection(response: client::Response) -> Error {
    let status = response.status();
    let message = response
        .json::<Value>()
        .ok()
        .and_then(|body| {
            let error = body.get("errors")?.get(0)?;
            error
                .get("detail")
                .or_else(|| error.get("title"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_else(|| response.text().into_owned());
    let reason = format!("Telnyx rejected the SMS with HTTP {}: {message}", status.as_u16());

    Error::new(
        500,
        anyhow::Error::new(client::Error::Status(Box::new(response))).context(reason),
    )
}
