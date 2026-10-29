use laravel::Application;
use laravel::auth::Authenticated;
use laravel::config::Env;
use laravel::config::mail::Resend;
use laravel::crypt::{Cipher, Encrypter};
use laravel::http::client;
use laravel::mail::{self, Address, Mailable};
use laravel::notification;
use laravel::notification::{Mail, Notification, ReceivesMail, ReceivesSms, Selected, Sms, ToMail, ToSms};
use laravel::sms::{self, PhoneNumber};
use laravel::time::ToSpan;
use serde_json::json;

use crate::support::TempDir;

struct User {
    name: String,
    email: Option<String>,
    phone: Option<String>,
    sms_alerts: bool,
}

impl User {
    fn new(name: &str, email: Option<&str>, phone: Option<&str>) -> Self {
        Self {
            name: name.into(),
            email: email.map(Into::into),
            phone: phone.map(Into::into),
            sms_alerts: true,
        }
    }
}

impl ReceivesMail for User {
    fn mail_address(&self) -> Option<Address> {
        Some(Address::new(self.email.as_ref()?).with_name(&self.name))
    }
}

impl ReceivesSms for User {
    fn sms_number(&self) -> Option<PhoneNumber> {
        self.phone.as_deref().map(PhoneNumber::new)
    }
}

#[derive(Mailable)]
#[mail(subject = "Invoice #{invoice_id} is paid")]
struct InvoicePaidEmail {
    name: String,
    invoice_id: u64,
}

struct InvoicePaid {
    invoice_id: u64,
    amount: u64,
}

#[notification]
impl InvoicePaid {
    fn mail(&self, user: &User) -> laravel::Result<impl Mailable> {
        Ok(InvoicePaidEmail {
            name: user.name.clone(),
            invoice_id: self.invoice_id,
        })
    }

    fn sms(&self, user: &User) -> laravel::Result<String> {
        Ok(format!("{}, invoice #{} is paid.", user.name, self.invoice_id))
    }

    fn channels(&self, user: &User, channels: &mut Selected<Self, User>) {
        channels.add(Mail);

        if user.sms_alerts && self.amount >= 10_000 {
            channels.add(Sms);
        }
    }
}

// Lists both channels without overriding `channels`, so every user gets both...
struct Deployed;

impl Notification<User> for Deployed {
    type Channels = (Mail, Sms);
}

impl ToMail<User> for Deployed {
    fn mail(&self, _: &User) -> laravel::Result<impl Mailable> {
        Ok(mail::Message::new().subject("Deployed").text("Deployed."))
    }
}

impl ToSms<User> for Deployed {
    fn sms(&self, _: &User) -> laravel::Result<sms::Message> {
        Ok(sms::Message::new("Deployed."))
    }
}

// Renders a view that does not exist for the named user, so only that user's email fails...
struct BrokenFor(&'static str);

impl Notification<User> for BrokenFor {
    type Channels = (Mail, Sms);
}

impl ToMail<User> for BrokenFor {
    fn mail(&self, user: &User) -> laravel::Result<impl Mailable> {
        Ok(if user.name == self.0 {
            mail::Message::new().html(laravel::view::view("mail.missing", laravel::view::data! {}))
        } else {
            mail::Message::new().subject("Hi").text("Hi")
        })
    }
}

impl ToSms<User> for BrokenFor {
    fn sms(&self, _: &User) -> laravel::Result<sms::Message> {
        Ok(sms::Message::new("Hi"))
    }
}

fn app(root: &TempDir) -> Application {
    Application::configure()
        .replace_env(Env::from_iter([
            ("APP_BASE_PATH", root.to_str().unwrap()),
            ("SMS_SENDER", "telnyx"),
            ("SMS_FROM", "+15555550100"),
            ("TELNYX_KEY", "KEY_TEST"),
        ]))
        .with_config(|config, _| {
            config.app.key = Some(Encrypter::generate_key(Cipher::Aes256Cbc));
            config.mail.add_mailer("resend", Resend::new("re_test"));
            config.mail.default = "resend".into();
            config.mail.queue = Some("mail".into());
            config.sms.queue = Some("sms".into());
        })
        .create()
}

fn views() -> TempDir {
    TempDir::with_files(
        "notification-views",
        &[(
            "resources/views/mail/invoice-paid-email.html",
            "<p>Thanks, {{ name }}. Invoice #{{ invoice_id }} is paid.</p>",
        )],
    )
}

#[tokio::test]
async fn each_notifiable_receives_the_channels_its_notification_picks() {
    let root = views();
    app(&root)
        .scope(async || {
            let notifications = notification::fake();
            let mut opted_out = User::new("James", Some("james@laravel.com"), Some("+15555550124"));
            opted_out.sms_alerts = false;
            let team = vec![
                User::new("Taylor", Some("taylor@laravel.com"), Some("+1 (555) 555-0123")),
                opted_out,
                User::new("Phone Only", None, Some("+15555550125")),
                User::new("Nobody", None, None),
            ];

            notification::to(&team)
                .send(InvoicePaid {
                    invoice_id: 42,
                    amount: 25_000,
                })
                .await
                .unwrap();
            notification::to(&team[0])
                .send(InvoicePaid {
                    invoice_id: 43,
                    amount: 10,
                })
                .await
                .unwrap();

            let sent: Vec<(Option<String>, Option<String>)> = notifications
                .sent::<InvoicePaid>()
                .iter()
                .map(|sent| {
                    let mail = sent
                        .mail()
                        .map(|email| format!("{} {}", email.to()[0], email.html().unwrap()));
                    let sms = sent.sms().map(|sms| format!("{} {}", sms.to(), sms.text()));
                    (mail, sms)
                })
                .collect();
            assert_eq!(
                sent,
                [
                    (
                        Some("Taylor <taylor@laravel.com> <p>Thanks, Taylor. Invoice #42 is paid.</p>".into()),
                        Some("+15555550123 Taylor, invoice #42 is paid.".into()),
                    ),
                    (
                        Some("James <james@laravel.com> <p>Thanks, James. Invoice #42 is paid.</p>".into()),
                        None,
                    ),
                    (None, Some("+15555550125 Phone Only, invoice #42 is paid.".into())),
                    (
                        Some("Taylor <taylor@laravel.com> <p>Thanks, Taylor. Invoice #43 is paid.</p>".into()),
                        None,
                    ),
                ]
            );
            assert!(notifications.sent::<InvoicePaid>().iter().all(|sent| !sent.queued()));
            notifications
                .assert_sent_to_where::<InvoicePaid>(&team[1], |sent| sent.mail().is_some() && sent.sms().is_none())
                .assert_sent_to_where::<InvoicePaid>(&team[0], |sent| {
                    sent.sms().is_some_and(|sms| sms.text().contains("#42"))
                })
                .assert_not_sent_to::<InvoicePaid>(&team[3]);
            notifications.assert_not_sent::<Deployed>();
        })
        .await;
}

#[tokio::test]
async fn sent_notifications_reach_each_provider_once_per_channel() {
    let root = views();
    app(&root)
        .scope(async || {
            let http = client::fake()
                .with(
                    "api.resend.com/emails",
                    client::response().json(json!({ "id": "re_1" })),
                )
                .with(
                    "api.telnyx.com/v2/messages",
                    client::response().json(json!({ "data": { "id": "msg_1" } })),
                );
            let user = Authenticated(User::new("Taylor", Some("taylor@laravel.com"), Some("+15555550123")));

            notification::to(&user).send(Deployed).await.unwrap();

            let urls: Vec<String> = http.sent().iter().map(|request| request.url().to_string()).collect();
            assert_eq!(
                urls,
                ["https://api.resend.com/emails", "https://api.telnyx.com/v2/messages"]
            );
        })
        .await;
}

#[tokio::test]
async fn queued_notifications_queue_one_job_for_each_notifiable_and_channel() {
    let root = views();
    app(&root)
        .scope(async || {
            let mail = mail::fake();
            let sms = sms::fake();
            let taylor = User::new("Taylor", Some("taylor@laravel.com"), Some("+15555550123"));
            let james = User::new("James", Some("james@laravel.com"), None);

            notification::to(vec![&taylor, &james]).queue(Deployed).await.unwrap();
            notification::to(&taylor)
                .queue(Deployed)
                .on_connection("sync")
                .on_queue("notifications")
                .delay(5.minutes())
                .await
                .unwrap();

            let emails = mail.queued::<mail::Message>();
            assert_eq!(emails.len(), 3);
            assert!(emails[0].has_to("taylor@laravel.com") && !emails[0].has_to("james@laravel.com"));
            assert!(emails[1].has_to("james@laravel.com"));
            assert_eq!((emails[0].connection(), emails[0].queue()), ("database", "mail"));
            assert_eq!((emails[2].connection(), emails[2].queue()), ("sync", "notifications"));
            assert_eq!(emails[2].delay(), 5.minutes());
            let texts = sms.queued();
            assert_eq!(texts.len(), 2);
            assert_eq!((texts[0].to().as_str(), texts[0].queue()), ("+15555550123", "sms"));
            assert_eq!(
                (texts[1].queue(), texts[1].delay()),
                ("notifications", 5.minutes().into())
            );
            mail.assert_sent_times::<mail::Message>(0);
            sms.assert_sent_times(0);
        })
        .await;
}

#[tokio::test]
async fn a_message_that_fails_to_build_sends_and_queues_none() {
    let root = views();
    app(&root)
        .scope(async || {
            let mail = mail::fake();
            let sms = sms::fake();
            let team = [
                User::new("Taylor", Some("taylor@laravel.com"), Some("+15555550123")),
                User::new("James", Some("james@laravel.com"), Some("+15555550124")),
                User::new("Bad Number", None, Some("555-0125")),
            ];

            let sent = notification::to(&team[..2]).send(BrokenFor("James")).await;
            let queued = notification::to(&team[..2]).queue(BrokenFor("James")).await;
            let invalid = notification::to(&team[..]).send(BrokenFor("nobody")).await;

            assert!(sent.unwrap_err().to_string().contains("mail.missing"));
            assert!(queued.unwrap_err().to_string().contains("mail.missing"));
            assert!(invalid.unwrap_err().to_string().contains("must be in E.164 form"));
            mail.assert_nothing_sent();
            sms.assert_nothing_sent();
        })
        .await;
}

#[tokio::test]
async fn the_notification_fake_records_queued_notifications_instead_of_the_mail_fake() {
    let root = views();
    app(&root)
        .scope(async || {
            let mail = mail::fake();
            let notifications = notification::fake();
            let user = User::new("Taylor", Some("taylor@laravel.com"), None);

            notification::to(&user).queue(Deployed).await.unwrap();

            notifications
                .assert_sent_times::<Deployed>(1)
                .assert_sent_where::<Deployed>(|sent| sent.queued() && sent.mail().is_some() && sent.sms().is_none());
            mail.assert_nothing_sent();
            drop(notifications);

            notification::to(&user).queue(Deployed).await.unwrap();
            mail.assert_queued_times::<mail::Message>(1);
        })
        .await;
}
