use proc_macro2::TokenStream;
use quote::{format_ident, quote, quote_spanned};
use syn::ext::IdentExt;
use syn::spanned::Spanned;
use syn::{Attribute, Data, DataStruct, DeriveInput, Fields, LitStr};

use crate::model::{Column, snake_case};

/// The prefix of the names that a query selects a join row's columns under, so they can't take
/// the related model's columns of the same names.
const PREFIX: &str = "laravel_join_";

pub(crate) fn expand(mut input: DeriveInput) -> syn::Result<TokenStream> {
    if !input.generics.params.is_empty() || input.generics.where_clause.is_some() {
        return Err(syn::Error::new_spanned(
            &input.generics,
            "`JoinRow` requires a struct without generic parameters",
        ));
    }
    let Data::Struct(DataStruct {
        fields: Fields::Named(fields),
        ..
    }) = &mut input.data
    else {
        return Err(syn::Error::new_spanned(
            &input.ident,
            "`JoinRow` requires a struct with named fields",
        ));
    };
    let name = &input.ident;
    let vis = &input.vis;
    let table = table(&input.attrs)?.unwrap_or_else(|| LitStr::new(&snake_case(&name.to_string()), name.span()));
    let columns = fields
        .named
        .iter_mut()
        .map(Column::of)
        .collect::<syn::Result<Vec<_>>>()?;
    if let Some(key) = columns.iter().find(|column| column.is_key) {
        return Err(syn::Error::new_spanned(
            &key.ident,
            "a join row has no key; `#[key]` goes on a model's field",
        ));
    }

    let laravel = quote!(::laravel::model);
    let values = format_ident!("{name}Values");
    let selected = |name: &LitStr| LitStr::new(&format!("{PREFIX}{}", name.value()), name.span());
    let entries = columns.iter().map(|column| {
        let column_name = &column.name;
        let selected = selected(column_name);
        let required = !column.optional && !column.default && !is_timestamp(column) && column.name.value() != "id";
        quote!(#laravel::JoinColumn { name: #column_name, selected: #selected, required: #required })
    });
    let decoded = columns.iter().map(|Column { ident, ty, name, .. }| {
        let selected = selected(name);
        quote_spanned!(ty.span()=> #ident: __laravel_row.try_get::<#ty>(#selected)?)
    });
    let stamp = |field: &str| match columns.iter().find(|column| column.ident == field) {
        Some(column) => {
            let column_name = &column.name;
            quote!(::core::option::Option::Some(#column_name))
        }
        None => quote!(::core::option::Option::None),
    };
    let created_at = stamp("created_at");
    let updated_at = stamp("updated_at");
    let constants = columns.iter().map(|Column { ident, ty, name, .. }| {
        let lint = ident.unraw().to_string().chars().any(char::is_lowercase).then(
            || quote!(#[expect(non_upper_case_globals, reason = "a column's constant is named after its field")]),
        );
        let doc = format!("The `{}` column of `{}`.", name.value(), table.value());
        quote_spanned! {ty.span()=>
            #[doc = #doc]
            #lint
            #vis const #ident: #laravel::Column<Self, #ty> = #laravel::Column::__new(
                #table,
                #name,
                |__laravel_row| &__laravel_row.#ident,
                |__laravel_row| &mut __laravel_row.#ident,
            );
        }
    });
    let values_doc = format!(
        "Start values for a `{}` row, for the writes of a relation whose join row is `{name}`, with a setter per column.",
        table.value()
    );
    let builder_doc = format!(
        "Values for a `{}` row, which [`{name}::values`] starts, and which a relation's `attach`, `sync`, `toggle`, and `update_join_row` take.",
        table.value()
    );
    let setters = columns.iter().map(|Column { ident, ty, name, .. }| {
        let doc = format!("Set `{}`.", name.value());
        quote_spanned! {ty.span()=>
            #[doc = #doc]
            #vis fn #ident(self, value: impl #laravel::IntoJoinValue<#ty>) -> Self {
                Self(self.0.__with(#name, #laravel::IntoJoinValue::<#ty>::__value(value)))
            }
        }
    });

    Ok(quote! {
        impl #laravel::JoinRow for #name {
            const TABLE: &'static str = #table;
            const __COLUMNS: &'static [#laravel::JoinColumn] = &[#(#entries),*];
            const __CREATED_AT: ::core::option::Option<&'static str> = #created_at;
            const __UPDATED_AT: ::core::option::Option<&'static str> = #updated_at;

            fn __from_row(__laravel_row: &::laravel::db::AnyRow) -> ::laravel::Result<Self> {
                ::core::result::Result::Ok(Self { #(#decoded),* })
            }
        }

        impl<__LaravelModel: #laravel::Model> #laravel::QueryTable<__LaravelModel> for #name {}

        impl #laravel::FillTarget for #name {
            type Values = #laravel::JoinValues<Self>;
        }

        impl #name {
            #(#constants)*

            #[doc = #values_doc]
            #vis fn values() -> #values {
                #values(#laravel::JoinValues::__new())
            }
        }

        #[doc = #builder_doc]
        #[derive(::core::clone::Clone, ::core::fmt::Debug)]
        #[must_use = "join-row values do nothing until a write takes them"]
        #vis struct #values(#laravel::JoinValues<#name>);

        impl #values {
            #(#setters)*

            /// Set the columns that a fill struct fills, as `..input` does in `joined!`.
            #vis fn fill(mut self, input: impl #laravel::Fill<#name>) -> Self {
                #laravel::Fill::__fill(input, &mut self.0);
                self
            }
        }

        impl ::core::convert::From<#values> for #laravel::JoinValues<#name> {
            fn from(values: #values) -> Self {
                values.0
            }
        }
    })
}

fn is_timestamp(column: &Column) -> bool {
    column.ident == "created_at" || column.ident == "updated_at"
}

/// The table that `#[join_row(table = "..")]` names.
fn table(attrs: &[Attribute]) -> syn::Result<Option<LitStr>> {
    let mut table = None;
    for attr in attrs.iter().filter(|attr| attr.path().is_ident("join_row")) {
        attr.parse_nested_meta(|meta| {
            if !meta.path.is_ident("table") {
                return Err(meta.error("`#[join_row]` takes `table`"));
            }
            if table.is_some() {
                return Err(meta.error("`table` is given twice"));
            }
            table = Some(meta.value()?.parse::<LitStr>()?);
            Ok(())
        })?;
    }
    Ok(table)
}
