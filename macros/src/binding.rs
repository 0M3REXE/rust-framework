//! Derives that let `query!` bind an application type as a value.

use proc_macro2::{Ident, TokenStream};
use quote::{format_ident, quote};
use syn::{Data, DeriveInput, Fields, Generics, parse_quote};

pub(crate) fn expand_json(input: DeriveInput) -> TokenStream {
    binding(
        &input.ident,
        input.generics,
        format_ident!("json"),
        format_ident!("Json"),
    )
}

pub(crate) fn expand_enum(input: DeriveInput) -> syn::Result<TokenStream> {
    let Data::Enum(data) = &input.data else {
        return Err(syn::Error::new_spanned(
            &input.ident,
            "`db::Enum` requires a fieldless enum",
        ));
    };
    for variant in &data.variants {
        if !matches!(variant.fields, Fields::Unit) {
            return Err(syn::Error::new_spanned(
                variant,
                "`db::Enum` requires fieldless variants; use `db::Json` for associated data",
            ));
        }
    }

    let name = input.ident;
    let (implementation, types, constraints) = input.generics.split_for_impl();
    let decode = quote! {
        impl #implementation ::laravel::db::__DecodeSealed for #name #types #constraints {}
        impl #implementation ::laravel::db::Decode for #name #types #constraints {
            fn decode(row: &::laravel::db::AnyRow, index: usize) -> ::laravel::db::sqlx::Result<Self> {
                ::laravel::db::__decode_enum(row, index)
            }
        }
    };
    let binding = binding(&name, input.generics, format_ident!("__enum"), format_ident!("Text"));

    Ok(quote!(#binding #decode))
}

/// The impls `query!` needs to bind the type by value or through references, encoding it with the
/// `Value` constructor `encode`, and to bind `None` as the SQL NULL of the `Value` variant `null`.
fn binding(name: &Ident, mut generics: Generics, encode: Ident, null: Ident) -> TokenStream {
    let types = {
        let (_, types, _) = generics.split_for_impl();
        quote! { #types }
    };
    generics.make_where_clause().predicates.push(parse_quote! {
        #name #types: ::laravel::db::__Serialize
    });
    let (implementation, _, constraints) = generics.split_for_impl();

    quote! {
        impl #implementation ::laravel::db::JsonElement for #name #types #constraints {}
        impl #implementation ::laravel::db::__Nullable for #name #types #constraints {
            fn null() -> ::laravel::db::Value<'static> {
                ::laravel::db::Value::#null(None)
            }
        }
        impl #implementation ::core::convert::From<#name #types>
            for ::laravel::db::Value<'_> #constraints
        {
            fn from(value: #name #types) -> Self { Self::#encode(value) }
        }
        impl #implementation ::core::convert::From<&#name #types>
            for ::laravel::db::Value<'_> #constraints
        {
            fn from(value: &#name #types) -> Self { Self::#encode(value) }
        }
        impl #implementation ::core::convert::From<&&#name #types>
            for ::laravel::db::Value<'_> #constraints
        {
            fn from(value: &&#name #types) -> Self { Self::#encode(*value) }
        }
    }
}
