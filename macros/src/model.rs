use proc_macro2::TokenStream;
use quote::{ToTokens, quote, quote_spanned};
use syn::ext::IdentExt;
use syn::parse::{Parse, ParseStream};
use syn::punctuated::Punctuated;
use syn::spanned::Spanned;
use syn::{Attribute, Field, Fields, Ident, ItemStruct, LitStr, Meta, Path, Token};

use crate::relation::{Relation, Serde};
use crate::syntax;

/// `#[model(table = "..", connection = "..", route_key = "..", hooks)]`.
#[derive(Default)]
pub(crate) struct Options {
    table: Option<LitStr>,
    connection: Option<LitStr>,
    route_key: Option<LitStr>,
    /// The application implements `Hooks` for the model.
    hooks: bool,
}

impl Parse for Options {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let mut options = Self::default();
        for option in Punctuated::<Meta, Token![,]>::parse_terminated(input)? {
            let option = match option {
                Meta::NameValue(option) => option,
                Meta::Path(path) if path.is_ident("hooks") => {
                    if options.hooks {
                        return Err(syn::Error::new_spanned(path, "`hooks` is given twice"));
                    }
                    options.hooks = true;
                    continue;
                }
                option => {
                    return Err(syn::Error::new_spanned(
                        option,
                        "expected an option such as `table = \"people\"`: `table`, `connection`, `route_key` or `hooks`",
                    ));
                }
            };
            let key = option.path.get_ident().map(ToString::to_string).unwrap_or_default();
            let slot = match key.as_str() {
                "table" => &mut options.table,
                "connection" => &mut options.connection,
                "route_key" => &mut options.route_key,
                _ => {
                    return Err(syn::Error::new_spanned(
                        &option.path,
                        "`#[model]` takes `table`, `connection`, `route_key` and `hooks`",
                    ));
                }
            };
            if slot.is_some() {
                return Err(syn::Error::new_spanned(&option.path, format!("`{key}` is given twice")));
            }
            *slot = Some(syntax::string(&option.value, &key)?);
        }

        Ok(options)
    }
}

/// The methods `#[model]` adds to the struct. A field can't share their names.
const GENERATED: [&str; 24] = [
    "query",
    "all",
    "find",
    "find_or_fail",
    "find_many",
    "first_where",
    "create",
    "destroy",
    "first_or_create",
    "create_or_first",
    "update_or_create",
    "upsert",
    "update_with",
    "update",
    "increment",
    "delete",
    "fresh",
    "refresh",
    "load",
    "create_quietly",
    "update_quietly",
    "update_with_quietly",
    "increment_quietly",
    "delete_quietly",
];

/// A field that's a column of the model's table.
pub(crate) struct Column {
    pub(crate) ident: Ident,
    pub(crate) ty: TokenStream,
    pub(crate) name: LitStr,
    /// Whether the field's type is an `Option`.
    pub(crate) optional: bool,
    is_key: bool,
}

pub(crate) fn expand(options: Options, mut item: ItemStruct) -> syn::Result<TokenStream> {
    if !item.generics.params.is_empty() || item.generics.where_clause.is_some() {
        return Err(syn::Error::new_spanned(
            &item.generics,
            "`#[model]` requires a struct without generic parameters",
        ));
    }
    let Fields::Named(fields) = &mut item.fields else {
        return Err(syn::Error::new_spanned(
            &item.ident,
            "`#[model]` requires a struct with named fields",
        ));
    };
    let serde = derives_serde(&item.attrs)?;
    let mut columns = Vec::new();
    let mut relations = Vec::new();
    for field in &mut fields.named {
        check_name(field)?;
        match Relation::of(field, &item.ident, serde)? {
            Some(relation) => relations.push(relation),
            None => columns.push(Column::of(field)?),
        }
    }
    let key = key(&columns, &item.ident)?;

    let name = &item.ident;
    let vis = &item.vis;
    let name_text = name.to_string();
    let snake = snake_case(&name_text);
    let table = options
        .table
        .unwrap_or_else(|| LitStr::new(&plural(&snake), name.span()));
    let connection = match &options.connection {
        Some(connection) => quote!(::core::option::Option::Some(#connection)),
        None => quote!(::core::option::Option::None),
    };
    let route_key = match &options.route_key {
        Some(route_key) => columns
            .iter()
            .find(|column| column.ident.unraw() == route_key.value())
            .ok_or_else(|| syn::Error::new_spanned(route_key, format!("no field is named `{}`", route_key.value())))?,
        None => key,
    };
    let parameter = LitStr::new(&snake, name.span());
    let hooks = (!options.hooks).then(|| quote!(impl ::laravel::model::Hooks for #name {}));

    let key_ident = &key.ident;
    let key_ty = &key.ty;
    let route_key_ident = &route_key.ident;
    let route_key_name = &route_key.name;
    let route_key_ty = &route_key.ty;
    let fields_meta = columns.iter().map(|Column { ident, ty, name, .. }| {
        quote_spanned!(ty.span()=> ::laravel::model::Field::<Self> {
            name: #name,
            value: |model| ::laravel::model::__value::<#ty>(&model.#ident),
        })
    });
    let created_at = stamp(&columns, "created_at");
    let updated_at = stamp(&columns, "updated_at");
    let decoded = columns
        .iter()
        .map(|Column { ident, ty, name, .. }| quote_spanned!(ty.span()=> #ident: row.try_get::<#ty>(#name)?))
        .chain(relations.iter().map(|relation| relation.unloaded(name)));
    let mut definitions = Vec::new();
    let mut methods = Vec::new();
    let mut lookups = Vec::new();
    for relation in &relations {
        let (definition, method, lookup) = relation.expand(name, &columns, key)?;
        definitions.push(definition);
        methods.push(method);
        methods.push(relation.serde(name));
        lookups.push(lookup);
    }
    let lookup = (!relations.is_empty()).then(|| {
        quote! {
            fn __relation(
                method: ::core::any::TypeId,
            ) -> ::core::option::Option<&'static dyn ::core::any::Any> {
                #(#lookups)*
                ::core::option::Option::None
            }
        }
    });

    let result = quote!(::laravel::Result);
    let future = quote!(impl ::core::future::Future);
    let send = quote!(::core::marker::Send);

    let mut scopes = Vec::new();
    for relation in &relations {
        scopes.extend(relation.route_scope(&columns, &relations)?);
    }
    let find_in_route = (!scopes.is_empty()).then(|| {
        quote! {
            fn __find_in_route(
                key: #route_key_ty,
                parents: &[(::std::string::String, ::std::string::String)],
            ) -> #future<Output = #result<::core::option::Option<Self>>> + #send {
                async move {
                    let query = ::laravel::model::__route_key_query::<Self>(key);
                    #(#scopes)*
                    query.first().await
                }
            }
        }
    });
    let constants = columns.iter().map(|Column { ident, ty, name, .. }| {
        let lint = ident.unraw().to_string().chars().any(char::is_lowercase).then(
            || quote!(#[expect(non_upper_case_globals, reason = "a column's constant is named after its field")]),
        );
        let doc = format!("The `{}` column.", name.value());
        quote_spanned! {ty.span()=>
            #[doc = #doc]
            #lint
            #vis const #ident: ::laravel::model::Column<Self, #ty> =
                ::laravel::model::Column::__new(#name, |model| &model.#ident, |model| &mut model.#ident);
        }
    });

    Ok(quote! {
        #item

        #(#definitions)*

        impl ::laravel::model::Model for #name {
            type Key = #key_ty;

            const META: ::laravel::model::Meta<Self> = ::laravel::model::Meta {
                name: #name_text,
                table: #table,
                connection: #connection,
                key: Self::#key_ident,
                route_key: #route_key_name,
                columns: &[#(#fields_meta),*],
                created_at: #created_at,
                updated_at: #updated_at,
            };

            #lookup
        }

        #hooks

        impl ::laravel::model::IntoKeys<#name> for #name {
            fn __push_keys(self, keys: &mut ::std::vec::Vec<#key_ty>) {
                keys.push(::core::clone::Clone::clone(&self.#key_ident));
            }
        }

        impl ::laravel::model::IntoKeys<#name> for &#name {
            fn __push_keys(self, keys: &mut ::std::vec::Vec<#key_ty>) {
                keys.push(::core::clone::Clone::clone(&self.#key_ident));
            }
        }

        impl ::laravel::model::IntoKeys<#name> for #key_ty {
            fn __push_keys(self, keys: &mut ::std::vec::Vec<#key_ty>) {
                keys.push(self);
            }
        }

        impl ::laravel::model::IntoKeys<#name> for &#key_ty {
            fn __push_keys(self, keys: &mut ::std::vec::Vec<#key_ty>) {
                keys.push(::core::clone::Clone::clone(self));
            }
        }

        impl ::laravel::db::FromRow for #name {
            fn from_row(row: &::laravel::db::AnyRow) -> #result<Self> {
                ::core::result::Result::Ok(Self { #(#decoded),* })
            }
        }

        impl #name {
            #(#constants)*

            #(#methods)*

            /// Start a query on the model's table.
            #vis fn query() -> ::laravel::db::Builder<Self> {
                ::laravel::model::__query()
            }

            /// Every row of the table.
            #[track_caller]
            #vis fn all() -> #future<Output = #result<::std::vec::Vec<Self>>> + #send {
                Self::query().get()
            }

            /// The row whose key is `key`, or `None`.
            #[track_caller]
            #vis fn find(key: #key_ty) -> #future<Output = #result<::core::option::Option<Self>>> + #send {
                Self::query().find(key)
            }

            /// The row whose key is `key`, or a `ModelNotFound` error, a 404.
            #[track_caller]
            #vis fn find_or_fail(key: #key_ty) -> #future<Output = #result<Self>> + #send {
                Self::query().find_or_fail(key)
            }

            /// The rows whose keys are in `keys`.
            #[track_caller]
            #vis fn find_many(
                keys: impl ::core::iter::IntoIterator<Item = #key_ty>,
            ) -> #future<Output = #result<::std::vec::Vec<Self>>> + #send {
                Self::query().find_many(keys)
            }

            /// The first row that meets `condition`, or `None`.
            #[track_caller]
            #vis fn first_where(
                condition: impl ::laravel::db::IntoCondition,
            ) -> #future<Output = #result<::core::option::Option<Self>>> + #send {
                Self::query().filter(condition).first()
            }

            /// Insert a row from `input`, and return it as the database stored it.
            #[track_caller]
            #vis fn create<F: ::laravel::model::Fill<Self>>(input: F) -> ::laravel::model::PendingCreate<Self, F> {
                ::laravel::model::__create(input)
            }

            /// Insert a row from `input`, as `create` does, without dispatching `Created`.
            #[track_caller]
            #vis fn create_quietly<F: ::laravel::model::Fill<Self>>(input: F) -> ::laravel::model::PendingCreate<Self, F> {
                Self::query().create_quietly(input)
            }

            /// Delete the rows whose keys are in `keys`, one model at a time, and return how many were deleted.
            #[track_caller]
            #vis fn destroy(
                keys: impl ::core::iter::IntoIterator<Item = #key_ty>,
            ) -> #future<Output = #result<u64>> + #send {
                ::laravel::model::__destroy::<Self>(keys)
            }

            /// The first row that meets `condition`, or a new row from `input` when none does.
            #[track_caller]
            #vis fn first_or_create(
                condition: impl ::laravel::db::IntoCondition,
                input: impl ::laravel::model::Fill<Self>,
            ) -> #future<Output = #result<Self>> + #send {
                ::laravel::model::__first_or_create(condition, input)
            }

            /// A new row from `input`, or the first row that meets `condition` when the insert
            /// violates a unique index. Inside a transaction, the insert runs in a savepoint, so a
            /// unique violation doesn't end the transaction.
            #[track_caller]
            #vis fn create_or_first(
                condition: impl ::laravel::db::IntoCondition,
                input: impl ::laravel::model::Fill<Self>,
            ) -> #future<Output = #result<Self>> + #send {
                ::laravel::model::__create_or_first(condition, input)
            }

            /// The first row that meets `condition`, updated with `input`, or a new row from
            /// `input` when none does.
            #[track_caller]
            #vis fn update_or_create(
                condition: impl ::laravel::db::IntoCondition,
                input: impl ::laravel::model::Fill<Self>,
            ) -> #future<Output = #result<Self>> + #send {
                ::laravel::model::__update_or_create(condition, input)
            }

            /// Insert `rows`, and update the `updates` columns of rows that conflict on the
            /// `unique_by` columns instead.
            #[track_caller]
            #vis fn upsert<F: ::laravel::model::Fill<Self>>(
                rows: impl ::core::iter::IntoIterator<Item = F>,
                unique_by: impl ::laravel::model::Columns<Self>,
                updates: impl ::laravel::model::Columns<Self>,
            ) -> #future<Output = #result<u64>> + #send {
                ::laravel::model::__upsert(rows, unique_by, updates)
            }

            /// Set the values of `input`, then write the columns that changed.
            /// When the write fails, the model keeps the change, and `refresh` reloads its row.
            #[track_caller]
            #vis fn update_with<'a>(
                &'a mut self,
                input: impl ::laravel::model::Fill<Self> + 'a,
            ) -> #future<Output = #result<()>> + #send + 'a {
                ::laravel::model::__update_with(self, input)
            }

            /// Set the values of `input`, then write the columns that changed, without dispatching `Updated`.
            #[track_caller]
            #vis fn update_with_quietly<'a>(
                &'a mut self,
                input: impl ::laravel::model::Fill<Self> + 'a,
            ) -> #future<Output = #result<()>> + #send + 'a {
                ::laravel::model::without_events(::laravel::model::__update_with(self, input))
            }

            /// Change the model with `change`, then write the columns that changed.
            /// When the write fails, the model keeps the change, and `refresh` reloads its row.
            #[track_caller]
            #vis fn update<'a>(
                &'a mut self,
                change: impl ::core::ops::FnOnce(&mut Self) + #send + 'a,
            ) -> #future<Output = #result<()>> + #send + 'a {
                ::laravel::model::__update(self, change)
            }

            /// Change the model with `change`, then write the columns that changed, without dispatching `Updated`.
            #[track_caller]
            #vis fn update_quietly<'a>(
                &'a mut self,
                change: impl ::core::ops::FnOnce(&mut Self) + #send + 'a,
            ) -> #future<Output = #result<()>> + #send + 'a {
                ::laravel::model::without_events(::laravel::model::__update(self, change))
            }

            /// Add `amount` to `column` in the database and in this model.
            #[track_caller]
            #vis fn increment<'a, T>(
                &'a mut self,
                column: ::laravel::model::Column<Self, T>,
                amount: T,
            ) -> #future<Output = #result<()>> + #send + 'a
            where
                T: ::core::ops::Add<Output = T> + ::core::clone::Clone + ::laravel::db::IntoExpr + #send + 'a,
            {
                ::laravel::model::__increment(self, column, amount)
            }

            /// Add `amount` to `column` in the database and in this model, without dispatching `Updated`.
            #[track_caller]
            #vis fn increment_quietly<'a, T>(
                &'a mut self,
                column: ::laravel::model::Column<Self, T>,
                amount: T,
            ) -> #future<Output = #result<()>> + #send + 'a
            where
                T: ::core::ops::Add<Output = T> + ::core::clone::Clone + ::laravel::db::IntoExpr + #send + 'a,
            {
                ::laravel::model::without_events(::laravel::model::__increment(self, column, amount))
            }

            /// Delete the model's row.
            #[track_caller]
            #vis fn delete(self) -> #future<Output = #result<()>> + #send {
                ::laravel::model::__delete(self)
            }

            /// Delete the model's row without dispatching `Deleted`.
            #[track_caller]
            #vis fn delete_quietly(self) -> #future<Output = #result<()>> + #send {
                ::laravel::model::without_events(::laravel::model::__delete(self))
            }

            /// The model's row as the database has it now, or `None` when it's gone.
            #[track_caller]
            #vis fn fresh(&self) -> #future<Output = #result<::core::option::Option<Self>>> + #send + use<> {
                ::laravel::model::__fresh(self)
            }

            /// Reload the model from its row, or fail with `ModelNotFound` when it's gone.
            #[track_caller]
            #vis fn refresh(&mut self) -> #future<Output = #result<()>> + #send + '_ {
                ::laravel::model::__refresh(self)
            }

            /// Load `relation` into this model.
            #[track_caller]
            #vis fn load<'a>(
                &'a mut self,
                relation: impl ::laravel::model::IntoEager<Self> + 'a,
            ) -> #future<Output = #result<()>> + #send + 'a {
                ::laravel::model::__load(::core::slice::from_mut(self), relation)
            }
        }

        impl ::laravel::url::RouteParam for #name {
            fn to_route_param(&self) -> ::std::string::String {
                ::laravel::url::RouteParam::to_route_param(&self.#route_key_ident)
            }
        }

        impl ::laravel::routing::RouteModel for #name {
            const PARAMETER: &'static str = #parameter;
            type Key = #route_key_ty;

            fn find(key: #route_key_ty) -> #future<Output = #result<::core::option::Option<Self>>> + #send {
                ::laravel::model::__find_by_route_key(key)
            }

            #find_in_route
        }

        impl<S: #send + ::core::marker::Sync> ::laravel::axum::extract::FromRequestParts<S> for #name {
            type Rejection = ::laravel::Error;

            fn from_request_parts(
                parts: &mut ::laravel::axum::http::request::Parts,
                _state: &S,
            ) -> #future<Output = #result<Self>> + #send {
                ::laravel::model::__bind::<Self>(parts)
            }
        }
    })
}

impl Column {
    /// Read and remove the field's `#[key]`, `#[column("..")]`, and `#[default]` attributes.
    fn of(field: &mut Field) -> syn::Result<Self> {
        let ident = field.ident.clone().expect("named fields have names");
        let mut is_key = false;
        let mut name = None;
        let mut error = None;
        field.attrs.retain(|attr| {
            let result = if attr.path().is_ident("key") {
                attr.meta.require_path_only().map(|_| is_key = true)
            } else if attr.path().is_ident("column") {
                attr.parse_args::<LitStr>().map(|column| name = Some(column))
            } else if attr.path().is_ident("default") {
                attr.meta.require_path_only().map(drop)
            } else {
                return true;
            };
            if let Err(cause) = result {
                error.get_or_insert(cause);
            }
            false
        });
        if let Some(error) = error {
            return Err(error);
        }

        let field_name = ident.unraw().to_string();
        Ok(Self {
            name: name.unwrap_or_else(|| LitStr::new(&field_name, ident.span())),
            ty: field.ty.to_token_stream(),
            optional: syntax::option_inner(&field.ty).is_some(),
            ident,
            is_key,
        })
    }
}

/// Fail when a field has the name of a method that `#[model]` generates.
fn check_name(field: &Field) -> syn::Result<()> {
    let ident = field.ident.as_ref().expect("named fields have names");
    let field_name = ident.unraw().to_string();
    if GENERATED.contains(&field_name.as_str()) {
        return Err(syn::Error::new_spanned(
            ident,
            format!(
                "`{field_name}` is the name of a method that `#[model]` generates; rename the field and keep \
                 its column with `#[column(\"{field_name}\")]`"
            ),
        ));
    }

    Ok(())
}

/// Which of serde's `Serialize` and `Deserialize` the struct derives.
fn derives_serde(attrs: &[Attribute]) -> syn::Result<Serde> {
    let mut serde = Serde {
        serialize: false,
        deserialize: false,
    };
    for attr in attrs.iter().filter(|attr| attr.path().is_ident("derive")) {
        let derives = attr.parse_args_with(Punctuated::<Path, Token![,]>::parse_terminated)?;
        for segment in derives.iter().filter_map(|derive| derive.segments.last()) {
            serde.serialize |= segment.ident == "Serialize";
            serde.deserialize |= segment.ident == "Deserialize";
        }
    }

    Ok(serde)
}

/// The field marked `#[key]`, or the `id` field.
fn key<'a>(columns: &'a [Column], name: &Ident) -> syn::Result<&'a Column> {
    let mut marked = columns.iter().filter(|column| column.is_key);
    match (marked.next(), marked.next()) {
        (Some(_), Some(second)) => Err(syn::Error::new_spanned(
            &second.ident,
            "a model has one key; mark only one field `#[key]`",
        )),
        (Some(key), None) => Ok(key),
        (None, _) => columns.iter().find(|column| column.ident == "id").ok_or_else(|| {
            syn::Error::new_spanned(
                name,
                "a model needs a key: add an `id` field, or mark the key field `#[key]`",
            )
        }),
    }
}

/// The `Stamp` for the field named `field`, if the model has one.
fn stamp(columns: &[Column], field: &str) -> TokenStream {
    match columns.iter().find(|column| column.ident == field) {
        Some(Column { ident, ty, name, .. }) => quote_spanned! {ty.span()=>
            ::core::option::Option::Some(::laravel::model::Stamp::<Self> {
                name: #name,
                set: |model, now| model.#ident = ::laravel::model::__stamp(now),
            })
        },
        None => quote!(::core::option::Option::None),
    }
}

/// `BlogPost` as `blog_post`.
pub(crate) fn snake_case(name: &str) -> String {
    let mut snake = String::with_capacity(name.len() + 4);
    for (index, character) in name.chars().enumerate() {
        if character.is_uppercase() && index > 0 {
            snake.push('_');
        }
        snake.extend(character.to_lowercase());
    }

    snake
}

/// The plural of a snake_case name's last word, as `laravel::str` forms it: `blog_post` as `blog_posts`.
fn plural(snake: &str) -> String {
    let (stem, word) = snake.rsplit_once('_').map_or(("", snake), |(stem, word)| (stem, word));
    let word = pluralizer::pluralize(word, 2, false);
    if stem.is_empty() {
        word
    } else {
        format!("{stem}_{word}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_are_plural_snake_case_names() {
        for (name, table) in [
            ("User", "users"),
            ("BlogPost", "blog_posts"),
            ("Category", "categories"),
            ("Box", "boxes"),
            ("Match", "matches"),
            ("Wish", "wishes"),
            ("Key", "keys"),
            ("Person", "people"),
        ] {
            assert_eq!(plural(&snake_case(name)), table, "{name}");
        }
    }

    #[test]
    fn invalid_models_have_actionable_errors() {
        for (options, input, message) in [
            ("", "struct User(i64);", "requires a struct with named fields"),
            ("", "struct User<T> { id: T }", "without generic parameters"),
            ("", "struct User { name: String }", "a model needs a key"),
            (
                "",
                "struct User { id: i64, delete_quietly: bool }",
                "`delete_quietly` is the name of a method",
            ),
            (
                "",
                "struct User { #[key] a: i64, #[key] b: i64 }",
                "mark only one field `#[key]`",
            ),
            ("", "struct User { id: i64, find: String }", "#[column(\"find\")]"),
            (
                "",
                "struct User { id: i64, #[column] name: String }",
                "expected attribute arguments",
            ),
            ("", "struct User { #[key = 1] id: i64 }", "unexpected token"),
            ("table = 1", "struct User { id: i64 }", "`table` is a string"),
            (
                "tables = \"users\"",
                "struct User { id: i64 }",
                "takes `table`, `connection`, `route_key` and `hooks`",
            ),
            (
                "table = \"a\", table = \"b\"",
                "struct User { id: i64 }",
                "`table` is given twice",
            ),
            ("hooks, hooks", "struct User { id: i64 }", "`hooks` is given twice"),
            (
                "hooks = true",
                "struct User { id: i64 }",
                "takes `table`, `connection`, `route_key` and `hooks`",
            ),
            (
                "route_key = \"slug\"",
                "struct User { id: i64 }",
                "no field is named `slug`",
            ),
            (
                "",
                "struct Post { id: i64, #[belongs_to] user: BelongsTo<User> }",
                "needs its foreign key field `user_id`",
            ),
            (
                "",
                "struct Post { id: i64, user_id: Option<i64>, #[belongs_to] user: BelongsTo<User> }",
                "declare the field `BelongsTo<Option<User>>`",
            ),
            (
                "",
                "struct Post { id: i64, user_id: i64, #[belongs_to] user: BelongsTo<Option<User>> }",
                "declare the field `BelongsTo<User>`",
            ),
            (
                "",
                "struct User { id: i64, #[has_many] posts: Vec<Post> }",
                "a `#[has_many]` field's type is `HasMany<Model>`",
            ),
            (
                "",
                "struct User { id: i64, #[has_many] posts: HasMany<Option<Post>> }",
                "a `#[has_many]` field's type is `HasMany<Model>`",
            ),
            (
                "",
                "struct User { id: i64, #[has_many(owner_key = \"id\")] posts: HasMany<Post> }",
                "`#[has_many]` takes `foreign_key`, `local_key`",
            ),
            (
                "",
                "struct User { id: i64, #[has_one] #[has_many] posts: HasMany<Post> }",
                "takes one relation attribute",
            ),
            (
                "",
                "struct User { id: i64, #[has_many(local_key = \"uuid\")] posts: HasMany<Post> }",
                "no field is named `uuid`",
            ),
            (
                "",
                "struct User { id: i64, #[has_many] load: HasMany<Post> }",
                "#[column(\"load\")]",
            ),
        ] {
            let error = syn::parse_str::<Options>(options)
                .and_then(|options| expand(options, syn::parse_str(input).unwrap()))
                .unwrap_err()
                .to_string();
            assert!(error.contains(message), "{input}: {error}");
        }
    }
}
