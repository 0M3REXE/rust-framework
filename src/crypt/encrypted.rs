//! `Encrypted<T>`: a model column that the database stores encrypted with the application's key.

use std::borrow::Cow;
use std::fmt;
use std::ops::Deref;

use serde::Serialize;
use serde::de::DeserializeOwned;

use super::Encrypter;
use crate::context::Context;
use crate::db::{AnyRow, Decode, Json, Nullable, Value};
use crate::model::FillValue;

/// A column that the database stores encrypted with the application's key, such as a user's token
/// for another service.
///
/// An `Encrypted<String>` stores its text, and an `Encrypted<Json<T>>` stores a list, a map, or a
/// struct as JSON, each encrypted as [`encrypt_string`](super::encrypt_string) encrypts it. Store
/// the column as text. Wrap the field in `Option` when the column is nullable: NULL stays NULL.
///
/// ```no_run
/// use laravel::crypt::Encrypted;
/// use laravel::db::Json;
/// use laravel::model::{model, update};
///
/// #[model]
/// pub struct User {
///     pub id: i64,
///     #[serde(skip)]
///     pub github_token: Option<Encrypted<String>>,
///     #[serde(skip)]
///     pub recovery_codes: Encrypted<Json<Vec<String>>>,
/// }
///
/// # async fn example(mut user: User) -> laravel::Result<()> {
/// update!(user { github_token: "ghp_...", recovery_codes: Json(vec!["7f3a-91c2".into()]) }).await?;
///
/// if let Some(token) = &user.github_token {
///     let token: &str = token;
///     // Call GitHub with the token...
/// }
/// let remaining = user.recovery_codes.len();
/// # Ok(()) }
/// ```
///
/// Loading a model decrypts the column, trying the current key, then each key in
/// `APP_PREVIOUS_KEYS`, so the model holds the plain value and derefs to it. A value that no key
/// decrypts fails the query with an error that names the column. A create or an update takes the
/// plain value and encrypts it with the current key. An update that sets the value the column
/// already holds leaves it alone, unless a previous key encrypted it, so setting it again moves it
/// to the current key. [`uses_previous_key`](Self::uses_previous_key) finds those values.
///
/// Its debug output is `Encrypted([redacted])`, and it implements neither `Serialize` nor
/// `Display`, so a model can't put the value in a JSON response or a log line by accident.
/// Encrypting and decrypting use the application's encrypter, so loading or writing the column
/// outside the application panics, as [`Context`] describes.
/// `#[model]` requires `#[serde(skip)]` on the field. Two values are equal when their plain values
/// are.
///
/// Each encryption gives a different ciphertext, so the database can't compare an encrypted
/// column with a value. Its typed column only checks for NULL:
///
/// ```compile_fail
/// # use laravel::crypt::Encrypted;
/// # use laravel::model::model;
/// # #[model] pub struct User { pub id: i64, #[serde(skip)] pub github_token: Encrypted<String> }
/// let condition = User::github_token.eq("ghp_...");
/// ```
#[derive(Clone)]
pub struct Encrypted<T> {
    value: T,
    payload: String,
    previous_key: bool,
}

impl<T: Encryptable> Encrypted<T> {
    /// Encrypt `value` with the application's current key.
    fn new(value: T) -> crate::Result<Self> {
        let payload = value.__encrypt(Context::expect("laravel::crypt::Encrypted").encrypter()?)?;

        Ok(Self {
            value,
            payload,
            previous_key: false,
        })
    }
}

impl<T> Encrypted<T> {
    /// The plain value.
    #[must_use]
    pub fn into_inner(self) -> T {
        self.value
    }

    /// Whether one of the keys in `APP_PREVIOUS_KEYS` encrypted the value, rather than the current
    /// key. Setting the value again in an update encrypts it with the current key.
    #[must_use]
    pub const fn uses_previous_key(&self) -> bool {
        self.previous_key
    }
}

impl<T> Deref for Encrypted<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.value
    }
}

impl<T> fmt::Debug for Encrypted<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Encrypted([redacted])")
    }
}

impl<T: PartialEq> PartialEq for Encrypted<T> {
    fn eq(&self, other: &Self) -> bool {
        self.value == other.value
    }
}

impl<T: Eq> Eq for Encrypted<T> {}

/// A plain value that an [`Encrypted`] column holds: a `String`, stored as its text, or a
/// [`Json`](struct@crate::db::Json) value, stored as JSON.
#[diagnostic::on_unimplemented(
    message = "an `Encrypted` column can't hold a `{Self}`",
    label = "expected `String` or `Json<T>`",
    note = "use `Encrypted<String>` for text, or `Encrypted<Json<T>>` for a list, a map, or a struct"
)]
pub trait Encryptable: Clone + Send + Sync + 'static {
    #[doc(hidden)]
    fn __encrypt(&self, encrypter: &Encrypter) -> crate::Result<String>;

    /// The value, and whether a previous key decrypted it.
    #[doc(hidden)]
    fn __decrypt(payload: &str, encrypter: &Encrypter) -> crate::Result<(Self, bool)>;

    /// Whether two values encrypt the same plaintext.
    #[doc(hidden)]
    fn __same(&self, other: &Self) -> bool;
}

impl Encryptable for String {
    fn __encrypt(&self, encrypter: &Encrypter) -> crate::Result<String> {
        Ok(encrypter.encrypt_string(self)?)
    }

    fn __decrypt(payload: &str, encrypter: &Encrypter) -> crate::Result<(Self, bool)> {
        let (value, key) = encrypter.decrypt_string_with_key(payload)?;

        Ok((value, key > 0))
    }

    fn __same(&self, other: &Self) -> bool {
        self == other
    }
}

impl<T: Serialize + DeserializeOwned + Clone + Send + Sync + 'static> Encryptable for Json<T> {
    fn __encrypt(&self, encrypter: &Encrypter) -> crate::Result<String> {
        Ok(encrypter.encrypt_string(&serde_json::to_string(&self.0)?)?)
    }

    fn __decrypt(payload: &str, encrypter: &Encrypter) -> crate::Result<(Self, bool)> {
        let (json, key) = encrypter.decrypt_string_with_key(payload)?;

        Ok((Json(serde_json::from_str(&json)?), key > 0))
    }

    fn __same(&self, other: &Self) -> bool {
        matches!(
            (serde_json::to_value(&self.0), serde_json::to_value(&other.0)),
            (Ok(left), Ok(right)) if left == right
        )
    }
}

impl<T> Nullable for Encrypted<T> {
    fn null() -> Value<'static> {
        Value::Text(None)
    }
}

impl<T> From<Encrypted<T>> for Value<'_> {
    fn from(value: Encrypted<T>) -> Self {
        Self::Text(Some(Cow::Owned(value.payload)))
    }
}

impl<'a, T> From<&'a Encrypted<T>> for Value<'a> {
    fn from(value: &'a Encrypted<T>) -> Self {
        Self::Text(Some(Cow::Borrowed(&value.payload)))
    }
}

impl<'a, T> From<&&'a Encrypted<T>> for Value<'a> {
    fn from(value: &&'a Encrypted<T>) -> Self {
        (*value).into()
    }
}

impl<T: Encryptable> Decode for Encrypted<T> {
    fn decode(row: &AnyRow, index: usize) -> crate::Result<Self> {
        let payload = String::decode(row, index)?;
        let (value, previous_key) = T::__decrypt(&payload, Context::expect("laravel::crypt::Encrypted").encrypter()?)?;

        Ok(Self {
            value,
            payload,
            previous_key,
        })
    }
}

/// A plain value fills an encrypted column, or an `Option` of one, with its ciphertext. A reference
/// fills it with a clone, and a `&str` fills an `Encrypted<String>`.
macro_rules! plain_values {
    ($([$($generic:ident)?] $value:ty => $plain:ty, |$input:ident| $convert:expr;)*) => { $(
        impl<$($generic: Encryptable)?> FillValue<Encrypted<$plain>> for $value {
            fn fill(self) -> impl Future<Output = crate::Result<Encrypted<$plain>>> + Send + 'static {
                let $input = self;
                let value: $plain = $convert;

                async move { Encrypted::new(value) }
            }
        }

        impl<$($generic: Encryptable)?> FillValue<Option<Encrypted<$plain>>> for $value {
            fn fill(self) -> impl Future<Output = crate::Result<Option<Encrypted<$plain>>>> + Send + 'static {
                let $input = self;
                let value: $plain = $convert;

                async move { Encrypted::new(value).map(Some) }
            }
        }

        impl<$($generic: Encryptable)?> FillValue<Option<Encrypted<$plain>>> for Option<$value> {
            fn fill(self) -> impl Future<Output = crate::Result<Option<Encrypted<$plain>>>> + Send + 'static {
                let value: Option<$plain> = self.map(|$input| $convert);

                async move { value.map(Encrypted::new).transpose() }
            }
        }
    )* };
}

plain_values! {
    [T] T => T, |value| value;
    [T] &T => T, |value| value.clone();
    [] &str => String, |value| value.to_owned();
}

/// Keep the ciphertext from `before` when an update set the value it already encrypts with the
/// current key, so the update doesn't write the column.
#[doc(hidden)]
pub trait __KeepCiphertext {
    fn __keep(&mut self, before: &Self);
}

impl<T: Encryptable> __KeepCiphertext for Encrypted<T> {
    fn __keep(&mut self, before: &Self) {
        if !before.previous_key && self.payload != before.payload && self.value.__same(&before.value) {
            self.payload.clone_from(&before.payload);
        }
    }
}

impl<T: Encryptable> __KeepCiphertext for Option<Encrypted<T>> {
    fn __keep(&mut self, before: &Self) {
        if let (Some(value), Some(before)) = (self, before) {
            value.__keep(before);
        }
    }
}
