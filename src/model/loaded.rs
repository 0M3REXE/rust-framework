//! Relation fields: the related models that a query loaded into a model.

use std::any::type_name;
use std::fmt;
use std::ops::Deref;

use serde::de::{IgnoredAny, MapAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::Model;
use super::join_row::JoinItem;
use crate::Result;

/// Where eager loading puts what it found: one of the relation field types.
#[doc(hidden)]
pub trait Slot<N>: Send + Sync + 'static {
    /// Whether the field holds one model, as `BelongsTo` and `HasOne` do, rather than a list.
    const HOLDS_ONE: bool = false;

    /// The join row that the field holds with each related model, or `()`.
    type Join: JoinItem<N>;

    /// Hold `related`, the related models of one parent with their join rows, in the query's order.
    ///
    /// # Errors
    /// Fails when a relation that always has a row found none.
    fn fill(&mut self, related: Vec<(N, Self::Join)>, relation: &'static str) -> Result<()>;

    /// Hold the number of related rows.
    fn set_count(&mut self, _count: u64) {}

    /// The related models the field holds, or `None` when the relation isn't loaded.
    fn loaded_mut(&mut self) -> Option<Vec<&mut N>>;

    /// Whether the field holds a number of related rows.
    fn is_counted(&self) -> bool;
}

#[track_caller]
#[cold]
pub(super) fn not_loaded(relation: &str, field: &str) -> ! {
    if relation.is_empty() {
        panic!("this `{field}` isn't loaded; add `.with(..)` for its relation to the query")
    }
    panic!("{relation} isn't loaded; add `.with({relation})` to the query")
}

/// Write a relation field into its model's map: the loaded value under `keys[0]`, such as
/// `posts`, and the count under `keys[1]`, such as `posts_count`, leaving out what the field
/// doesn't hold.
pub(super) fn serialize_entries<S: Serializer, V: Serialize + ?Sized>(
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
pub(super) fn deserialize_entries<'de, D: Deserializer<'de>, V: Deserialize<'de>>(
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
            type Join = ();

            fn fill(&mut self, related: Vec<(N, ())>, relation: &'static str) -> Result<()> {
                let Some((model, ())) = related.into_iter().next() else {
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

            fn loaded_mut(&mut self) -> Option<Vec<&mut N>> {
                self.value.as_deref_mut().map(|model| vec![model])
            }

            fn is_counted(&self) -> bool {
                self.count.is_some()
            }
        }

        impl<N: Model> Slot<N> for $name<Option<N>> {
            const HOLDS_ONE: bool = true;
            type Join = ();

            fn fill(&mut self, related: Vec<(N, ())>, _relation: &'static str) -> Result<()> {
                self.value = Some(Box::new(related.into_iter().next().map(|(model, ())| model)));
                Ok(())
            }

            fn set_count(&mut self, count: u64) {
                self.count = Some(count);
            }

            fn loaded_mut(&mut self) -> Option<Vec<&mut N>> {
                self.value.as_deref_mut().map(|model| model.iter_mut().collect())
            }

            fn is_counted(&self) -> bool {
                self.count.is_some()
            }
        }
    };
}

macro_rules! list {
    (@item $model:ident) => { $model };
    (@item $model:ident $join:ident) => { <$join as JoinItem<$model>>::Item };
    (@join) => { () };
    (@join $join:ident) => { $join };
    ($(#[$doc:meta])* $name:ident $(<$join:ident>)?) => {
        $(#[$doc])*
        pub struct $name<T $(, $join: JoinItem<T> = ())?> {
            models: Option<Vec<list!(@item T $($join)?)>>,
            count: Option<u64>,
            relation: &'static str,
        }

        impl<T $(, $join: JoinItem<T>)?> $name<T $(, $join)?> {
            #[doc(hidden)]
            #[must_use]
            pub const fn __named(relation: &'static str) -> Self {
                Self { models: None, count: None, relation }
            }

            /// The loaded models, or `None` when the relation isn't loaded.
            pub fn try_loaded(&self) -> Option<&[list!(@item T $($join)?)]> {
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
                list!(@item T $($join)?): Serialize,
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
                list!(@item T $($join)?): Deserialize<'de>,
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
        impl<T $(, $join: JoinItem<T>)?> Deref for $name<T $(, $join)?> {
            type Target = [list!(@item T $($join)?)];

            #[track_caller]
            fn deref(&self) -> &Self::Target {
                match &self.models {
                    Some(models) => models,
                    None => not_loaded(self.relation, type_name::<Self>()),
                }
            }
        }

        impl<'a, T $(, $join: JoinItem<T>)?> IntoIterator for &'a $name<T $(, $join)?> {
            type Item = &'a list!(@item T $($join)?);
            type IntoIter = std::slice::Iter<'a, list!(@item T $($join)?)>;

            #[track_caller]
            fn into_iter(self) -> Self::IntoIter {
                self.iter()
            }
        }

        impl<T $(, $join: JoinItem<T>)?> Default for $name<T $(, $join)?> {
            fn default() -> Self {
                Self::__named("")
            }
        }

        impl<T $(, $join: JoinItem<T>)?> Clone for $name<T $(, $join)?>
        where
            list!(@item T $($join)?): Clone,
        {
            fn clone(&self) -> Self {
                Self { models: self.models.clone(), count: self.count, relation: self.relation }
            }
        }

        impl<T $(, $join: JoinItem<T>)?> PartialEq for $name<T $(, $join)?>
        where
            list!(@item T $($join)?): PartialEq,
        {
            fn eq(&self, other: &Self) -> bool {
                self.models == other.models && self.count == other.count
            }
        }

        impl<T $(, $join: JoinItem<T>)?> fmt::Debug for $name<T $(, $join)?>
        where
            list!(@item T $($join)?): fmt::Debug,
        {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                match (&self.models, self.count) {
                    (Some(models), _) => models.fmt(formatter),
                    (None, Some(count)) => formatter.debug_tuple("Counted").field(&count).finish(),
                    (None, None) => formatter.write_str("NotLoaded"),
                }
            }
        }

        impl<N: Model $(, $join: JoinItem<N>)?> Slot<N> for $name<N $(, $join)?> {
            type Join = list!(@join $($join)?);

            fn fill(&mut self, related: Vec<(N, Self::Join)>, _relation: &'static str) -> Result<()> {
                let items = related.into_iter().map(|(model, join)| <Self::Join as JoinItem<N>>::__item(model, join));
                self.models = Some(items.collect());
                Ok(())
            }

            fn set_count(&mut self, count: u64) {
                self.count = Some(count);
            }

            fn loaded_mut(&mut self) -> Option<Vec<&mut N>> {
                let models = self.models.as_mut()?;
                Some(models.iter_mut().map(<Self::Join as JoinItem<N>>::__model_mut).collect())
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
    /// pub struct User {
    ///     pub id: i64,
    ///     pub name: String,
    /// }
    ///
    /// #[model]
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

single! {
    /// A model whose `#[morph_to]` relation refers to this model, when there is one of them, such
    /// as a post's image. Declare it with `#[morph_one]`, naming the related model's `#[morph_to]`
    /// relation, as in `#[morph_one(Image::imageable)]`.
    ///
    /// It holds the related model once `with` or `load` loads it, and derefs to it, as
    /// [`HasOne`] does. `MorphOne<Option<Image>>` derefs to `Option<Image>`.
    MorphOne
}

single! {
    /// A model that refers to this model through an intermediate model, when there is one of
    /// them, such as a mechanic's car owner through the mechanic's car. Declare it with
    /// `#[has_one_through]`, naming this model's relation to the intermediate model and the
    /// intermediate model's relation to this one, as in
    /// `#[has_one_through(Mechanic::car, Car::owner)]`.
    ///
    /// It holds the related model once `with` or `load` loads it, and derefs to it, as
    /// [`HasOne`] does. `HasOneThrough<Option<Owner>>` derefs to `Option<Owner>`.
    HasOneThrough
}

list! {
    /// The models that refer to this model through an intermediate model, such as a project's
    /// deployments through its environments. Declare it with `#[has_many_through]`, naming this
    /// model's relation to the intermediate models and the intermediate model's relation to these,
    /// as in `#[has_many_through(Project::environments, Environment::deployments)]`.
    ///
    /// It holds the related models once `with` or `load` loads them, and derefs to a slice of
    /// them, as [`HasMany`] does.
    ///
    /// ```no_run
    /// # async fn example() -> laravel::Result<()> {
    /// use laravel::model::{HasMany, HasManyThrough, model};
    ///
    /// #[model]
    /// pub struct Project {
    ///     pub id: i64,
    ///     #[has_many]
    ///     pub environments: HasMany<Environment>,
    ///     #[has_many_through(Project::environments, Environment::deployments)]
    ///     pub deployments: HasManyThrough<Deployment>,
    /// }
    ///
    /// #[model]
    /// pub struct Environment {
    ///     pub id: i64,
    ///     pub project_id: i64,
    ///     #[has_many]
    ///     pub deployments: HasMany<Deployment>,
    /// }
    ///
    /// #[model]
    /// pub struct Deployment {
    ///     pub id: i64,
    ///     pub environment_id: i64,
    ///     pub commit_hash: String,
    /// }
    ///
    /// let project = Project::query().with(Project::deployments).find_or_fail(1).await?;
    /// for deployment in &project.deployments {
    ///     println!("{}", deployment.commit_hash);
    /// }
    /// # Ok(()) }
    /// ```
    ///
    /// The second relation must be a relation of the first one's model:
    ///
    /// ```compile_fail
    /// # use laravel::model::{HasMany, HasManyThrough, model};
    /// # #[model] pub struct Environment { pub id: i64, pub project_id: i64, #[has_many] pub deployments: HasMany<Deployment> }
    /// # #[model] pub struct Deployment { pub id: i64, pub environment_id: i64, pub server_id: i64 }
    /// # #[model] pub struct Server { pub id: i64, pub project_id: i64, #[has_many] pub deployments: HasMany<Deployment> }
    /// #[model]
    /// pub struct Project {
    ///     pub id: i64,
    ///     #[has_many]
    ///     pub environments: HasMany<Environment>,
    ///     #[has_many_through(Project::environments, Server::deployments)]
    ///     pub deployments: HasManyThrough<Deployment>,
    /// }
    /// ```
    HasManyThrough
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
    /// pub struct User {
    ///     pub id: i64,
    ///     #[has_many]
    ///     pub posts: HasMany<Post>,
    /// }
    ///
    /// #[model]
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
    /// The models whose `#[morph_to]` relation refers to this model, such as a post's comments.
    /// Declare it with `#[morph_many]`, naming the related model's `#[morph_to]` relation, as in
    /// `#[morph_many(Comment::commentable)]`.
    ///
    /// It holds the related models once `with` or `load` loads them, and derefs to a slice of
    /// them, as [`HasMany`] does.
    ///
    /// The `#[morph_to]` relation's `#[morph]` enum must list this model:
    ///
    /// ```compile_fail
    /// # use laravel::model::{MorphMany, MorphTo, MorphType, model, morph};
    /// # #[model] pub struct Post { pub id: i64 }
    /// #[morph]
    /// pub enum Commentable {
    ///     Post(Post),
    /// }
    ///
    /// #[model]
    /// pub struct Comment {
    ///     pub id: i64,
    ///     pub commentable_type: MorphType<Commentable>,
    ///     pub commentable_id: i64,
    ///     #[morph_to]
    ///     pub commentable: MorphTo<Commentable>,
    /// }
    ///
    /// #[model]
    /// pub struct Video {
    ///     pub id: i64,
    ///     #[morph_many(Comment::commentable)]
    ///     pub comments: MorphMany<Comment>,
    /// }
    /// ```
    MorphMany
}

list! {
    /// The models that this model is linked to through a join table, such as a post's tags.
    /// Declare it with `#[belongs_to_many]`.
    ///
    /// It holds the related models once `with` or `load` loads them, and derefs to a slice of
    /// them. Dereferencing it before then panics, and [`try_loaded`](Self::try_loaded) returns
    /// `None` instead. After `with_count`, [`count`](Self::count) returns their number without
    /// loading them.
    ///
    /// The second type parameter is a [`JoinRow`](super::JoinRow), the join table's columns to
    /// read with each related model. `BelongsToMany<Role, Membership>` derefs to a slice of
    /// [`Joined<Role, Membership>`](super::Joined), each of which derefs to a role and holds its
    /// row in `join`. Without it, `BelongsToMany<Tag>` derefs to a slice of tags.
    ///
    /// A create that writes related models through a relation with a join row, such as
    /// `create!(User { roles: [..] })`, leaves the field unloaded, because the join rows hold
    /// values the create didn't read. Load the relation to read them.
    BelongsToMany<J>
}

list! {
    /// The models that this model is linked to through a join table whose rows hold this model's
    /// morph name, such as a post's tags in a `taggables` table that links tags to posts and
    /// videos. Declare it with `#[morph_to_many]`, naming the join row's
    /// [`MorphKey`](super::MorphKey) field, as in `#[morph_to_many(Tagging::taggable)]`.
    ///
    /// It holds the related models once `with` or `load` loads them, as [`BelongsToMany`] does.
    /// `MorphToMany<Tag, Tagging>` holds each tag with its join row.
    ///
    /// The `MorphKey` field's `#[morph]` enum must list this model:
    ///
    /// ```compile_fail
    /// # use laravel::model::{MorphKey, MorphToMany, join_row, model, morph};
    /// # #[model] pub struct Post { pub id: i64 }
    /// # #[model] pub struct Tag { pub id: i64 }
    /// #[morph]
    /// pub enum Taggable {
    ///     Post(Post),
    /// }
    ///
    /// #[join_row(table = "taggables")]
    /// pub struct Tagging {
    ///     pub taggable: MorphKey<Taggable>,
    /// }
    ///
    /// #[model]
    /// pub struct Video {
    ///     pub id: i64,
    ///     #[morph_to_many(Tagging::taggable)]
    ///     pub tags: MorphToMany<Tag>,
    /// }
    /// ```
    MorphToMany<J>
}

list! {
    /// The models of one type that are linked to this model through a join table whose rows hold
    /// their morph name, such as a tag's posts. Declare it with `#[morphed_by_many]`, naming the
    /// join row's [`MorphKey`](super::MorphKey) field, as in `#[morphed_by_many(Tagging::taggable)]`,
    /// once for each type, such as `posts` and `videos`.
    ///
    /// It holds the related models once `with` or `load` loads them, as [`BelongsToMany`] does.
    MorphedByMany<J>
}
