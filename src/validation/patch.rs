use serde::{Deserialize, Deserializer};

/// An input field that the request may leave out, for a form or API that sends only the fields it
/// changes. A field the request leaves out is [`Missing`](Self::Missing), and a field it sends is
/// [`Present`](Self::Present). A `Patch<Option<T>>` field holds `Present(None)` when the request
/// sends `null`, or an empty text input that `ConvertEmptyStringsToNull` turns into `null`.
///
/// A [`Fill`](crate::model::Fill) struct skips a `Missing` field, so an update keeps the column's
/// value and a create leaves the column to its database default. Validation skips every rule of a
/// missing field, including `required`, as Laravel Classic's `sometimes` does.
///
/// Give the field `#[serde(default)]`, so a missing field decodes as `Missing`. The `Validate`
/// derive fails to compile without it.
///
/// ```
/// use laravel::validation::{Patch, Valid, Validate};
/// use serde::Deserialize;
///
/// #[derive(Deserialize, Validate)]
/// #[validate(anyone)]
/// pub struct EditProfile {
///     #[serde(default)]
///     #[validate(required, max_length = 255)]
///     pub name: Patch<String>,
///     #[serde(default)]
///     #[validate(max_length = 1000)]
///     pub bio: Patch<Option<String>>,
/// }
///
/// async fn update(Valid(input): Valid<EditProfile>) -> &'static str {
///     match input.bio {
///         Patch::Missing => "Kept the bio",
///         Patch::Present(None) => "Removed the bio",
///         Patch::Present(Some(_)) => "Saved the bio",
///     }
/// }
/// ```
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Patch<T> {
    /// The request left the field out.
    #[default]
    Missing,
    /// The request sent the field.
    Present(T),
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Patch<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        T::deserialize(deserializer).map(Self::Present)
    }
}
