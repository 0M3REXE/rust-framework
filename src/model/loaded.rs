//! Relation fields: the related models that a query loaded into a model.

use std::any::type_name;
use std::fmt;
use std::ops::Deref;

use serde::de::{IgnoredAny, MapAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::Model;
use crate::Result;

/// Where eager loading puts what it found: one of the relation field types.
#[doc(hidden)]
pub trait Slot<N>: Send + Sync + 'static {
    /// Whether the field holds one model, as `BelongsTo` and `HasOne` do, rather than a list.
    const HOLDS_ONE: bool = false;

    /// Hold `related`, the related models of one parent, in the query's order.
    ///
    /// # Errors
    /// Fails when a relation that always has a row found none.
    fn fill(&mut self, related: Vec<N>, relation: &'static str) -> Result<()>;

    /// Hold the number of related rows.
    fn set_count(&mut self, _count: u64) {}

    /// The related models the field holds, or `None` when the relation isn't loaded.
    fn loaded_mut(&mut self) -> Option<&mut [N]>;

    /// Whether the field holds a number of related rows.
    fn is_counted(&self) -> bool;
}

#[track_caller]
#[cold]
fn not_loaded(relation: &str, field: &str) -> ! {
    if relation.is_empty() {
        panic!("this `{field}` isn't loaded; add `.with(..)` for its relation to the query")
    }
    panic!("{relation} isn't loaded; add `.with({relation})` to the query")
}

/// Write a relation field into its model's map: the loaded value under `keys[0]`, such as
/// `posts`, and the count under `keys[1]`, such as `posts_count`, leaving out what the field
/// doesn't hold.
fn serialize_entries<S: Serializer, V: Serialize + ?Sized>(
    serializer: S,
    keys: &[&str; 2],
    value: Option<&V>,
    count: Option<u64>,
) -> std::result::Result<S::Ok, S::Error> {
    let mut map = serializer.serialize_map(None)?;
    if let Some(value) = value {
        map.serialize_entry(keys[0], value)?;
    }
    if let Some(count) = count {
        map.serialize_entry(keys[1], &count)?;
    }
    map.end()
}

/// Read the entries that [`serialize_entries`] writes from a model's map.
fn deserialize_entries<'de, D: Deserializer<'de>, V: Deserialize<'de>>(
    deserializer: D,
    keys: &'static [&'static str; 2],
) -> std::result::Result<(Option<V>, Option<u64>), D::Error> {
    struct Entries<V> {
        keys: &'static [&'static str; 2],
        value: std::marker::PhantomData<V>,
    }

    impl<'de, V: Deserialize<'de>> Visitor<'de> for Entries<V> {
        type Value = (Option<V>, Option<u64>);

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(formatter, "a map with `{}` or `{}`", self.keys[0], self.keys[1])
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<Self::Value, A::Error> {
            let (mut value, mut count) = (None, None);
            while let Some(key) = map.next_key::<String>()? {
                if key == self.keys[0] {
                    value = Some(map.next_value()?);
                } else if key == self.keys[1] {
                    count = Some(map.next_value()?);
                } else {
                    map.next_value::<IgnoredAny>()?;
                }
            }
            Ok((value, count))
        }
    }

    deserializer.deserialize_struct(
        "Relation",
        keys,
        Entries {
            keys,
            value: std::marker::PhantomData,
        },
    )
}

macro_rules! single {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        pub struct $name<T> {
            /// Boxed, so a model can refer to its own type, as in a tree of categories...
            value: Option<Box<T>>,
            count: Option<u64>,
            relation: &'static str,
        }

        impl<T> $name<T> {
            #[doc(hidden)]
            #[must_use]
            pub const fn __named(relation: &'static str) -> Self {
                Self { value: None, count: None, relation }
            }

            /// The number of related rows that `with_count` counted: 0 or 1.
            ///
            /// # Panics
            /// Panics when the query didn't count the relation.
            #[track_caller]
            pub fn count(&self) -> u64 {
                match self.count {
                    Some(count) => count,
                    None if self.relation.is_empty() => {
                        panic!("this `{}` isn't counted; add `.with_count(..)` for its relation to the query", type_name::<Self>())
                    }
                    None => panic!("{0} isn't counted; add `.with_count({0})` to the query", self.relation),
                }
            }

            /// The loaded value, or `None` when the relation isn't loaded.
            pub fn try_loaded(&self) -> Option<&T> {
                self.value.as_deref()
            }

            /// Whether the relation is loaded.
            pub const fn is_loaded(&self) -> bool {
                self.value.is_some()
            }

            #[doc(hidden)]
            pub fn __serialize<S: Serializer>(
                &self,
                keys: &'static [&'static str; 2],
                serializer: S,
            ) -> std::result::Result<S::Ok, S::Error>
            where
                T: Serialize,
            {
                serialize_entries(serializer, keys, self.value.as_deref(), self.count)
            }

            #[doc(hidden)]
            pub fn __deserialize<'de, D: Deserializer<'de>>(
                deserializer: D,
                relation: &'static str,
                keys: &'static [&'static str; 2],
            ) -> std::result::Result<Self, D::Error>
            where
                T: Deserialize<'de>,
            {
                let (value, count) = deserialize_entries(deserializer, keys)?;
                Ok(Self { value: value.map(Box::new), count, relation })
            }
        }

        /// Reads the loaded value.
        ///
        /// # Panics
        /// Panics when the relation isn't loaded, with a message that names the `with` call that
        /// loads it.
        impl<T> Deref for $name<T> {
            type Target = T;

            #[track_caller]
            fn deref(&self) -> &T {
                match &self.value {
                    Some(value) => value,
                    None => not_loaded(self.relation, type_name::<Self>()),
                }
            }
        }

        impl<T> Default for $name<T> {
            fn default() -> Self {
                Self::__named("")
            }
        }

        impl<T: Clone> Clone for $name<T> {
            fn clone(&self) -> Self {
                Self { value: self.value.clone(), count: self.count, relation: self.relation }
            }
        }

        impl<T: PartialEq> PartialEq for $name<T> {
            fn eq(&self, other: &Self) -> bool {
                self.value == other.value && self.count == other.count
            }
        }

        impl<T: fmt::Debug> fmt::Debug for $name<T> {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                match (&self.value, self.count) {
                    (Some(value), _) => value.fmt(formatter),
                    (None, Some(count)) => formatter.debug_tuple("Counted").field(&count).finish(),
                    (None, None) => formatter.write_str("NotLoaded"),
                }
            }
        }

        impl<N: Model> Slot<N> for $name<N> {
            const HOLDS_ONE: bool = true;

            fn fill(&mut self, related: Vec<N>, relation: &'static str) -> Result<()> {
                let Some(model) = related.into_iter().next() else {
                    return Err(crate::abort_with(
                        500,
                        format!(
                            "{relation} found no `{}`; declare the field `{}<Option<{}>>` if it can be empty",
                            N::META.name,
                            stringify!($name),
                            N::META.name,
                        ),
                    ));
                };
                self.value = Some(Box::new(model));
                Ok(())
            }

            fn set_count(&mut self, count: u64) {
                self.count = Some(count);
            }

            fn loaded_mut(&mut self) -> Option<&mut [N]> {
                self.value.as_deref_mut().map(std::slice::from_mut)
            }

            fn is_counted(&self) -> bool {
                self.count.is_some()
            }
        }

        impl<N: Model> Slot<N> for $name<Option<N>> {
            const HOLDS_ONE: bool = true;

            fn fill(&mut self, related: Vec<N>, _relation: &'static str) -> Result<()> {
                self.value = Some(Box::new(related.into_iter().next()));
                Ok(())
            }

            fn set_count(&mut self, count: u64) {
                self.count = Some(count);
            }

            fn loaded_mut(&mut self) -> Option<&mut [N]> {
                self.value.as_deref_mut().map(Option::as_mut_slice)
            }

            fn is_counted(&self) -> bool {
                self.count.is_some()
            }
        }
    };
}

macro_rules! list {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        pub struct $name<T> {
            models: Option<Vec<T>>,
            count: Option<u64>,
            relation: &'static str,
        }

        impl<T> $name<T> {
            #[doc(hidden)]
            #[must_use]
            pub const fn __named(relation: &'static str) -> Self {
                Self { models: None, count: None, relation }
            }

            /// The loaded models, or `None` when the relation isn't loaded.
            pub fn try_loaded(&self) -> Option<&[T]> {
                self.models.as_deref()
            }

            /// Whether the relation is loaded.
            pub const fn is_loaded(&self) -> bool {
                self.models.is_some()
            }

            /// The number of related rows that `with_count` counted, or else the number of
            /// loaded models.
            ///
            /// # Panics
            /// Panics when the relation is neither counted nor loaded.
            #[track_caller]
            pub fn count(&self) -> u64 {
                match (self.count, &self.models) {
                    (Some(count), _) => count,
                    (None, Some(models)) => models.len() as u64,
                    (None, None) if self.relation.is_empty() => {
                        panic!("this `{}` isn't counted; add `.with_count(..)` for its relation to the query", type_name::<Self>())
                    }
                    (None, None) => {
                        panic!("{0} isn't counted; add `.with_count({0})` to the query", self.relation)
                    }
                }
            }

            #[doc(hidden)]
            pub fn __serialize<S: Serializer>(
                &self,
                keys: &'static [&'static str; 2],
                serializer: S,
            ) -> std::result::Result<S::Ok, S::Error>
            where
                T: Serialize,
            {
                serialize_entries(serializer, keys, self.models.as_deref(), self.count)
            }

            #[doc(hidden)]
            pub fn __deserialize<'de, D: Deserializer<'de>>(
                deserializer: D,
                relation: &'static str,
                keys: &'static [&'static str; 2],
            ) -> std::result::Result<Self, D::Error>
            where
                T: Deserialize<'de>,
            {
                let (models, count) = deserialize_entries(deserializer, keys)?;
                Ok(Self { models, count, relation })
            }
        }

        /// Reads the loaded models.
        ///
        /// # Panics
        /// Panics when the relation isn't loaded, with a message that names the `with` call that
        /// loads it.
        impl<T> Deref for $name<T> {
            type Target = [T];

            #[track_caller]
            fn deref(&self) -> &[T] {
                match &self.models {
                    Some(models) => models,
                    None => not_loaded(self.relation, type_name::<Self>()),
                }
            }
        }

        impl<'a, T> IntoIterator for &'a $name<T> {
            type Item = &'a T;
            type IntoIter = std::slice::Iter<'a, T>;

            #[track_caller]
            fn into_iter(self) -> Self::IntoIter {
                self.iter()
            }
        }

        impl<T> Default for $name<T> {
            fn default() -> Self {
                Self::__named("")
            }
        }

        impl<T: Clone> Clone for $name<T> {
            fn clone(&self) -> Self {
                Self { models: self.models.clone(), count: self.count, relation: self.relation }
            }
        }

        impl<T: PartialEq> PartialEq for $name<T> {
            fn eq(&self, other: &Self) -> bool {
                self.models == other.models && self.count == other.count
            }
        }

        impl<T: fmt::Debug> fmt::Debug for $name<T> {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                match (&self.models, self.count) {
                    (Some(models), _) => models.fmt(formatter),
                    (None, Some(count)) => formatter.debug_tuple("Counted").field(&count).finish(),
                    (None, None) => formatter.write_str("NotLoaded"),
                }
            }
        }

        impl<N: Model> Slot<N> for $name<N> {
            fn fill(&mut self, related: Vec<N>, _relation: &'static str) -> Result<()> {
                self.models = Some(related);
                Ok(())
            }

            fn set_count(&mut self, count: u64) {
                self.count = Some(count);
            }

            fn loaded_mut(&mut self) -> Option<&mut [N]> {
                self.models.as_deref_mut()
            }

            fn is_counted(&self) -> bool {
                self.count.is_some()
            }
        }
    };
}

single! {
    /// A model this model refers to with a foreign key, such as a post's author. Declare it with
    /// `#[belongs_to]`.
    ///
    /// It holds the related model once `with` or `load` loads it, and derefs to it. Dereferencing
    /// it before then panics, and [`try_loaded`](Self::try_loaded) returns `None` instead.
    /// `BelongsTo<User>` needs a foreign key that isn't an `Option`, and loading it fails when no
    /// user has the key. `BelongsTo<Option<User>>` derefs to `Option<User>`, for a foreign key
    /// that is an `Option`.
    ///
    /// ```no_run
    /// # async fn example() -> laravel::Result<()> {
    /// use laravel::model::{BelongsTo, model};
    ///
    /// #[model]
    /// #[derive(Clone)]
    /// pub struct User {
    ///     pub id: i64,
    ///     pub name: String,
    /// }
    ///
    /// #[model]
    /// #[derive(Clone)]
    /// pub struct Post {
    ///     pub id: i64,
    ///     pub user_id: i64,
    ///     pub editor_id: Option<i64>,
    ///     #[belongs_to]
    ///     pub user: BelongsTo<User>,
    ///     #[belongs_to]
    ///     pub editor: BelongsTo<Option<User>>,
    /// }
    ///
    /// let post = Post::query().with(Post::user).with(Post::editor).find_or_fail(1).await?;
    /// let author: &str = &post.user.name;
    /// let editor: Option<&str> = post.editor.as_ref().map(|editor| editor.name.as_str());
    /// # Ok(()) }
    /// ```
    BelongsTo
}

single! {
    /// A model that refers to this model with a foreign key, when there is one of them, such as a
    /// user's profile. Declare it with `#[has_one]`.
    ///
    /// It holds the related model once `with` or `load` loads it, and derefs to it. Dereferencing
    /// it before then panics, and [`try_loaded`](Self::try_loaded) returns `None` instead.
    /// `HasOne<Profile>` fails to load when the parent has no profile. `HasOne<Option<Profile>>`
    /// derefs to `Option<Profile>`.
    HasOne
}

list! {
    /// The models that refer to this model with a foreign key, such as a user's posts. Declare it
    /// with `#[has_many]`.
    ///
    /// It holds the related models once `with` or `load` loads them, and derefs to a slice of
    /// them. Dereferencing it before then panics, and [`try_loaded`](Self::try_loaded) returns
    /// `None` instead. After `with_count`, [`count`](Self::count) returns their number without
    /// loading them.
    ///
    /// ```no_run
    /// # async fn example() -> laravel::Result<()> {
    /// use laravel::model::{HasMany, model};
    ///
    /// #[model]
    /// #[derive(Clone)]
    /// pub struct User {
    ///     pub id: i64,
    ///     #[has_many]
    ///     pub posts: HasMany<Post>,
    /// }
    ///
    /// #[model]
    /// #[derive(Clone)]
    /// pub struct Post {
    ///     pub id: i64,
    ///     pub user_id: i64,
    ///     pub title: String,
    /// }
    ///
    /// let user = User::query().with(User::posts).find_or_fail(1).await?;
    /// for post in &user.posts {
    ///     println!("{}", post.title);
    /// }
    /// let newest = user.posts.last();
    /// # Ok(()) }
    /// ```
    HasMany
}

list! {
    /// The models that this model is linked to through a join table, such as a post's tags.
    /// Declare it with `#[belongs_to_many]`.
    ///
    /// It holds the related models once `with` or `load` loads them, and derefs to a slice of
    /// them. Dereferencing it before then panics, and [`try_loaded`](Self::try_loaded) returns
    /// `None` instead. After `with_count`, [`count`](Self::count) returns their number without
    /// loading them.
    BelongsToMany
}
