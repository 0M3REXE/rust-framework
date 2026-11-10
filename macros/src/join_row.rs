use proc_macro2::TokenStream;
use quote::{format_ident, quote, quote_spanned};
use syn::ext::IdentExt;
use syn::parse::{Parse, ParseStream};
use syn::spanned::Spanned;
use syn::{Fields, ItemStruct, LitStr, Meta, Token};

use crate::model::{Column, derives, derives_deserialize, snake_case};
use crate::syntax;

/// The prefix of the names that a query selects a join row's columns under, so they can't take
/// the related model's columns of the same names.
const PREFIX: &str = "laravel_join_";

/// `#[join_row(table = "..")]`.
pub(crate) struct Options {
    table: Option<LitStr>,
}

impl Parse for Options {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let mut table = None;
        for option in syn::punctuated::Punctuated::<Meta, Token![,]>::parse_terminated(input)? {
            let Meta::NameValue(option) = option else {
                return Err(syn::Error::new_spanned(option, "`#[join_row]` takes `table`"));
            };
            if !option.path.is_ident("table") {
                return Err(syn::Error::new_spanned(&option.path, "`#[join_row]` takes `table`"));
            }
            if table.is_some() {
                return Err(syn::Error::new_spanned(&option.path, "`table` is given twice"));
            }
            table = Some(syntax::string(&option.value, "table")?);
        }

        Ok(Self { table })
    }
}

pub(crate) fn expand(options: Options, mut item: ItemStruct) -> syn::Result<TokenStream> {
    if !item.generics.params.is_empty() || item.generics.where_clause.is_some() {
        return Err(syn::Error::new_spanned(
            &item.generics,
            "`#[join_row]` requires a struct without generic parameters",
        ));
    }
    let Fields::Named(fields) = &mut item.fields else {
        return Err(syn::Error::new_spanned(
            &item.ident,
            "`#[join_row]` requires a struct with named fields",
        ));
    };
    derives_deserialize(&item.attrs, "join_row")?;
    let name = &item.ident;
    let vis = &item.vis;
    let table = options
        .table
        .unwrap_or_else(|| LitStr::new(&snake_case(&name.to_string()), name.span()));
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

    let derives = derives();

    Ok(quote! {
        #derives
        #item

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
