//! `#[laravel::form]`: a request input struct, with the derives it needs.

use proc_macro2::TokenStream;
use quote::quote;
use syn::parse::{Parse, ParseStream};
use syn::{Attribute, Fields, ItemStruct, Path, Token};

use crate::syntax::sometimes_inner;

/// The form's arguments: the model it fills, if any.
pub(crate) struct Form {
    fills: Option<Path>,
}

impl Parse for Form {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        if input.is_empty() {
            return Ok(Self { fills: None });
        }
        let usage = |span| {
            syn::Error::new(
                span,
                "`form` takes `fills = Model`, such as `#[laravel::form(fills = User)]`",
            )
        };
        let name: syn::Ident = input.parse().map_err(|error| usage(error.span()))?;
        if name != "fills" {
            return Err(usage(name.span()));
        }
        input.parse::<Token![=]>().map_err(|error| usage(error.span()))?;
        let fills = input.parse()?;
        if !input.is_empty() {
            return Err(usage(input.span()));
        }

        Ok(Self { fills: Some(fills) })
    }
}

pub(crate) fn expand(form: Form, mut item: ItemStruct) -> syn::Result<TokenStream> {
    let Fields::Named(fields) = &mut item.fields else {
        return Err(syn::Error::new_spanned(
            &item.ident,
            "`form` requires a struct with named fields",
        ));
    };
    // Other deserializers decode a missing field as `Missing` only with a serde default...
    if !serde_default(&item.attrs) {
        for field in fields.named.iter_mut() {
            if sometimes_inner(&field.ty).is_some() && !serde_default(&field.attrs) {
                field.attrs.push(syn::parse_quote!(#[serde(default)]));
            }
        }
    }
    let (fill, fills) = match &form.fills {
        Some(model) => (quote!(, ::laravel::model::Fill), Some(quote!(#[fills(#model)]))),
        None => (TokenStream::new(), None),
    };

    Ok(quote! {
        #[derive(::laravel::validation::__private::serde::Deserialize, ::laravel::validation::Validate #fill)]
        #[serde(crate = "::laravel::validation::__private::serde")]
        #fills
        #item
    })
}

/// Whether the attributes include serde's `default`, as `#[serde(default)]` or `#[serde(default = "..")]`.
fn serde_default(attrs: &[Attribute]) -> bool {
    attrs.iter().filter(|attr| attr.path().is_ident("serde")).any(|attr| {
        attr.parse_args_with(syn::punctuated::Punctuated::<syn::Meta, Token![,]>::parse_terminated)
            .is_ok_and(|metas| metas.iter().any(|meta| meta.path().is_ident("default")))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expand_str(args: &str, item: &str) -> syn::Result<String> {
        expand(syn::parse_str(args)?, syn::parse_str(item)?).map(|tokens| tokens.to_string())
    }

    #[test]
    fn a_form_derives_its_traits_and_defaults_its_sometimes_fields() {
        let expanded = expand_str(
            "fills = User",
            "#[validate(authenticated)] pub struct EditProfile { pub name: String, pub bio: Sometimes<Option<String>>, \
             #[serde(default = \"none\")] pub nickname: Sometimes<String> }",
        )
        .unwrap();

        assert!(
            expanded.contains(":: laravel :: validation :: Validate , :: laravel :: model :: Fill"),
            "{expanded}"
        );
        assert!(expanded.contains("# [fills (User)]"), "{expanded}");
        assert!(expanded.contains("# [validate (authenticated)]"), "{expanded}");
        assert_eq!(expanded.matches("# [serde (default)]").count(), 1, "{expanded}");
        assert!(expanded.contains("# [serde (default)] pub bio"), "{expanded}");
    }

    #[test]
    fn a_form_without_a_model_fills_nothing() {
        let expanded = expand_str("", "struct Search { query: Sometimes<String> }").unwrap();

        assert!(!expanded.contains("Fill"), "{expanded}");
        assert!(!expanded.contains("fills"), "{expanded}");
    }

    #[test]
    fn invalid_forms_have_actionable_errors() {
        for (args, item, message) in [
            (
                "model = User",
                "struct Edit { name: String }",
                "`form` takes `fills = Model`",
            ),
            (
                "fills = User, x",
                "struct Edit { name: String }",
                "`form` takes `fills = Model`",
            ),
            ("", "struct Edit(String);", "requires a struct with named fields"),
        ] {
            let error = expand_str(args, item).unwrap_err().to_string();
            assert!(error.contains(message), "{args} {item}: {error}");
        }
    }
}
