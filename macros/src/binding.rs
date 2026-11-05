//! Derives that let `query!` bind an application type as a value.

use proc_macro2::{Ident, TokenStream};
use quote::{format_ident, quote};
use syn::{Data, DeriveInput, Fields, Generics, parse_quote};

pub(crate) fn expand_json(input: DeriveInput) -> TokenStream {
    let name = &input.ident;
    let (implementation, types, constraints) = input.generics.split_for_impl();
    let predicates = constraints.into_iter().flat_map(|clause| clause.predicates.iter());
    // A type that only serializes, such as one that borrows its fields, still binds. The bound is
    // higher-ranked so that it isn't a trivially false bound on a type without generics.
    let decode = quote! {
        impl #implementation ::laravel::db::Decode for #name #types
        where
            #(#predicates,)*
            for<'__decode> #name #types: ::laravel::db::__DeserializeOwned,
        {
            fn decode(__laravel_row: &::laravel::db::AnyRow, __laravel_index: usize) -> ::laravel::Result<Self> {
                <::laravel::db::Json<Self> as ::laravel::db::Decode>::decode(__laravel_row, __laravel_index).map(|__laravel_json| __laravel_json.0)
            }
        }
    };
    let binding = binding(name, input.generics, format_ident!("json"), format_ident!("Json"));

    quote!(#binding #decode)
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
        impl #implementation ::laravel::db::Decode for #name #types #constraints {
            fn decode(__laravel_row: &::laravel::db::AnyRow, __laravel_index: usize) -> ::laravel::Result<Self> {
                ::laravel::db::__decode_enum(__laravel_row, __laravel_index)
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
        impl #implementation ::laravel::db::Nullable for #name #types #constraints {
            fn null() -> ::laravel::db::Value<'static> {
                ::laravel::db::Value::#null(None)
            }
        }
        impl #implementation ::core::convert::From<#name #types>
            for ::laravel::db::Value<'_> #constraints
        {
            fn from(__laravel_value: #name #types) -> Self { Self::#encode(__laravel_value) }
        }
        impl #implementation ::core::convert::From<&#name #types>
            for ::laravel::db::Value<'_> #constraints
        {
            fn from(__laravel_value: &#name #types) -> Self { Self::#encode(__laravel_value) }
        }
        impl #implementation ::core::convert::From<&&#name #types>
            for ::laravel::db::Value<'_> #constraints
        {
            fn from(__laravel_value: &&#name #types) -> Self { Self::#encode(*__laravel_value) }
        }
    }
}
