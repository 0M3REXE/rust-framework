use std::fmt;
use std::ops::Deref;
use std::sync::Arc;

use serde::de::{Deserialize, Deserializer, Error, Visitor};

use super::Field;
use super::messages::Message;
use crate::http::UploadedFile;

/// A file uploaded with a validated form. Declare the file's rules on the field, and it derefs
/// to the [`UploadedFile`].
///
/// ```no_run
/// use laravel::validation::{Upload, Valid, Validate};
///
/// #[derive(serde::Deserialize, Validate)]
/// #[validate(public)]
/// struct UpdateAvatar {
///     #[validate(required, image, max_kilobytes = 2048)]
///     avatar: Upload,
/// }
///
/// async fn update(Valid(form): Valid<UpdateAvatar>) -> laravel::Result<String> {
///     Ok(form.avatar.store("avatars").await?)
/// }
/// ```
///
/// Use `Option<Upload>` for an optional file and `Vec<Upload>` for a list, such as `photos[]`.
/// File rules on a list check each of its files. Only [`Request::validate`](crate::http::Request::validate)
/// and the extractors that call it, [`Valid`](super::Valid) and [`ValidRequest`](super::ValidRequest),
/// can decode one.
#[derive(Clone)]
pub struct Upload(Arc<UploadedFile>);

impl Deref for Upload {
    type Target = UploadedFile;

    fn deref(&self) -> &UploadedFile {
        &self.0
    }
}

impl fmt::Debug for Upload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl<'de> Deserialize<'de> for Upload {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct UploadVisitor;

        impl Visitor<'_> for UploadVisitor {
            type Value = Upload;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an uploaded file")
            }

            fn visit_str<E: Error>(self, token: &str) -> Result<Upload, E> {
                crate::http::upload::decoded(token)
                    .map(Upload)
                    .ok_or_else(|| E::custom("expected an uploaded file"))
            }
        }

        deserializer.deserialize_str(UploadVisitor)
    }
}

/// The `image` rule's formats, by their content, as in Laravel Classic. SVG isn't one, since it can
/// carry scripts.
const IMAGES: [&str; 5] = ["jpg", "png", "gif", "bmp", "webp"];

pub(super) fn file(field: &Field<'_>) -> crate::Result<Option<Message>> {
    every(field, "file", Message::new("file"), |_| true)
}

pub(super) fn image(field: &Field<'_>) -> crate::Result<Option<Message>> {
    every(field, "image", Message::new("image"), |file| {
        file.extension().is_some_and(|extension| IMAGES.contains(&extension))
    })
}

pub(super) fn mimes(field: &Field<'_>, extensions: &[String]) -> crate::Result<Option<Message>> {
    let failure = Message::new("mimes").with("values", extensions.join(", "));
    every(field, "mimes", failure, |file| {
        file.extension().is_some_and(|detected| {
            extensions
                .iter()
                .any(|extension| normalize(extension) == normalize(detected))
        })
    })
}

pub(super) fn mime_types(field: &Field<'_>, types: &[String]) -> crate::Result<Option<Message>> {
    let failure = Message::new("mime_types").with("values", types.join(", "));
    every(field, "mime_types", failure, |file| {
        file.content_type().is_some_and(|detected| {
            types.iter().any(|kind| match kind.strip_suffix("/*") {
                Some(family) => detected.split('/').next() == Some(family),
                None => kind.eq_ignore_ascii_case(detected),
            })
        })
    })
}

pub(super) fn extensions(field: &Field<'_>, extensions: &[String]) -> crate::Result<Option<Message>> {
    let failure = Message::new("extensions").with("values", extensions.join(", "));
    every(field, "extensions", failure, |file| {
        file.client_extension().is_some_and(|client| {
            extensions
                .iter()
                .any(|extension| extension.eq_ignore_ascii_case(client))
        })
    })
}

pub(super) fn min_kilobytes(field: &Field<'_>, min: usize) -> crate::Result<Option<Message>> {
    let failure = Message::new("min_kilobytes").with("min", min.to_string());
    every(field, "min_kilobytes", failure, |file| file.size() >= kilobytes(min))
}

pub(super) fn max_kilobytes(field: &Field<'_>, max: usize) -> crate::Result<Option<Message>> {
    let failure = Message::new("max_kilobytes").with("max", max.to_string());
    every(field, "max_kilobytes", failure, |file| file.size() <= kilobytes(max))
}

/// Whether the field has a file and every file under its name passes, which covers each file of a
/// list such as `photos[]`.
fn every(
    field: &Field<'_>,
    rule: &str,
    failure: Message,
    valid: impl Fn(&UploadedFile) -> bool,
) -> crate::Result<Option<Message>> {
    let files = field.request(rule)?.files(field.name);
    let passes = !files.is_empty() && files.into_iter().all(valid);

    Ok((!passes).then_some(failure))
}

fn kilobytes(count: usize) -> u64 {
    u64::try_from(count).unwrap_or(u64::MAX).saturating_mul(1024)
}

fn normalize(extension: &str) -> String {
    let extension = extension.to_ascii_lowercase();
    if extension == "jpeg" {
        "jpg".to_owned()
    } else {
        extension
    }
}
