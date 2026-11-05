use proc_macro2::TokenStream;
use quote::quote;
use syn::parse::ParseStream;
use syn::spanned::Spanned;
use syn::{Attribute, Data, DeriveInput, Fields, Type};

use crate::syntax::{option_inner, sometimes_inner, type_argument};
use entries::{Children, Entry, ParsedRules, Scope, Target};
use names::{names, rename};
use settings::{Settings, settings};

mod builtins;
mod entries;
mod names;
mod settings;
#[cfg(test)]
mod tests;

pub(crate) fn expand(mut input: DeriveInput) -> syn::Result<TokenStream> {
    let Settings { form, authorize } = settings(&input.attrs)?;
    let container = names(&input.attrs)?;
    let Data::Struct(data) = &input.data else {
        return Err(syn::Error::new_spanned(
            &input,
            "`Validate` requires a struct with named fields",
        ));
    };
    let Fields::Named(fields) = &data.fields else {
        return Err(syn::Error::new_spanned(
            &input,
            "`Validate` requires a struct with named fields",
        ));
    };
    let mut declarations = Vec::new();
    let mut validated_only = Vec::new();
    let mut detects_children = false;
    for field in &fields.named {
        let names_field = names(&field.attrs)?;
        require_sometimes_default(&input.attrs, field)?;
        let sometimes_field = sometimes_inner(&field.ty);
        let (nullable, ty) = optional(sometimes_field.unwrap_or(&field.ty));
        let item = type_argument(ty, "Vec").map(optional);
        let target = Target {
            scope: Scope::Field,
            field,
            ty,
        };
        let mut entries = Vec::new();
        for attr in field.attrs.iter().filter(|attr| attr.path().is_ident("validate")) {
            if matches!(&attr.meta, syn::Meta::Path(_)) {
                let children = if item.is_some() {
                    Children::Each
                } else {
                    Children::Nested
                };
                entries.push(Entry::Children(attr.path().span(), children));
            } else {
                entries.extend(attr.parse_args_with(|input: ParseStream<'_>| Entry::parse_list(input, target))?);
            }
        }
        let parsed = ParsedRules::new(entries)?;
        if names_field.skip {
            if !parsed.is_empty() {
                return Err(syn::Error::new_spanned(
                    field,
                    "a skipped input field cannot have validation rules",
                ));
            }
            continue;
        }
        let ident = field.ident.as_ref().expect("named field");
        if parsed.builtins.contains("current_password") {
            validated_only.push(ident);
        }
        let original = ident.to_string().trim_start_matches("r#").to_owned();
        let field_name = match names_field.rename {
            Some(name) => name,
            None => rename(&original, container.rename_all.as_ref())?,
        };
        if field_name.contains('.') || names_field.aliases.iter().any(|alias| alias.contains('.')) {
            return Err(syn::Error::new_spanned(
                field,
                "`Validate` doesn't support literal dotted input names",
            ));
        }
        if let Some(lookup) = ["unique", "exists"]
            .into_iter()
            .find(|rule| parsed.builtins.contains(*rule))
            && type_argument(option_inner(ty).unwrap_or(ty), "Vec").is_some()
        {
            return Err(syn::Error::new_spanned(
                field,
                format!("`{lookup}` checks one value; check each item of a list with `each({lookup}(..))`"),
            ));
        }
        let presentation = parsed.presentation(&field_name, Scope::Field);
        let rules = parsed.rule_list(ty);
        let nullable = nullable.then(|| quote!(.nullable(#field_name)));
        let sometimes = sometimes_field.is_some().then(|| quote!(.sometimes(#field_name)));
        let aliases = names_field
            .aliases
            .iter()
            .map(|alias| quote!(.alias(#field_name, #alias)));
        let field_rules = quote!(rules.field(#field_name, #rules) #nullable #sometimes #(#aliases)*);
        let nullable_items = item
            .is_some_and(|(nullable_item, _)| nullable_item)
            .then(|| quote!(.nullable_items(#field_name)));
        declarations.push(match (parsed.children, item) {
            // Without `nested` or `each`, the field's type supplies its rules when it implements `Validate`.
            (None, item) => {
                detects_children = true;
                let children = quote!(::laravel::validation::__private::Children);
                let detect = match item {
                    Some((nullable_item, item)) => {
                        quote!((&#children::<#item>::NEW).each(rules, #field_name, #nullable_item))
                    }
                    None => quote!((&#children::<#ty>::NEW).nested(rules, #field_name)),
                };
                quote!(let rules = #field_rules #presentation; let rules = #detect;)
            }
            (Some(Children::Nested), _) => {
                add_bound(ty, &input.ident, &mut input.generics);
                quote!(let rules = #field_rules .nested::<#ty>(#field_name) #presentation;)
            }
            (Some(Children::Each), Some((_, item))) => {
                add_bound(item, &input.ident, &mut input.generics);
                quote!(let rules = #field_rules .each::<#item>(#field_name) #nullable_items #presentation;)
            }
            (Some(Children::Values(entries)), Some((_, item))) => {
                let entries = ParsedRules::new(entries)?;
                let item_presentation = entries.presentation(&field_name, Scope::Item);
                let item_rules = entries.rule_list(item);
                quote! {
                    let rules = #field_rules .each_value(#field_name, #item_rules) #item_presentation #nullable_items
                        #presentation;
                }
            }
            (Some(Children::Each | Children::Values(_)), None) => unreachable!("`each` parses only on a list"),
        });
    }
    // A current password field is often only validated, so validating it counts as reading it.
    let reads =
        (!validated_only.is_empty()).then(|| quote!(let _ = |input: &Self| { #(let _ = &input.#validated_only;)* };));
    let detection = detects_children.then(|| {
        quote!(
            use ::laravel::validation::__private::{ValidatedChildren as _, UnvalidatedChildren as _};
        )
    });
    let name = &input.ident;
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
    let authorize = authorize.map(|authorize| authorize.implementation(&input));
    Ok(quote! {
        impl #impl_generics ::laravel::validation::Validate for #name #ty_generics #where_clause {
            fn declared_rules() -> ::laravel::validation::Rules {
                #reads
                #detection
                let rules = ::laravel::validation::Rules::new();
                #(#declarations)*
                rules
            }

            #form
        }

        #authorize
    })
}

fn add_bound(ty: &Type, name: &syn::Ident, generics: &mut syn::Generics) {
    if depends_on_generics(ty, generics)
        && !contains(quote!(#ty), name)
        && !contains(quote!(#ty), &syn::Ident::new("Self", proc_macro2::Span::call_site()))
    {
        generics
            .make_where_clause()
            .predicates
            .push(syn::parse_quote!(#ty: ::laravel::validation::Validate));
    }
}

fn contains(tokens: TokenStream, ident: &syn::Ident) -> bool {
    tokens.into_iter().any(|token| match token {
        proc_macro2::TokenTree::Ident(value) => value == *ident,
        proc_macro2::TokenTree::Group(group) => contains(group.stream(), ident),
        _ => false,
    })
}

fn depends_on_generics(ty: &Type, generics: &syn::Generics) -> bool {
    generics.params.iter().any(|parameter| match parameter {
        syn::GenericParam::Type(parameter) => contains(quote!(#ty), &parameter.ident),
        syn::GenericParam::Const(parameter) => contains(quote!(#ty), &parameter.ident),
        syn::GenericParam::Lifetime(_) => false,
    })
}

/// Whether the type is an `Option`, and the type it holds.
fn optional(ty: &Type) -> (bool, &Type) {
    option_inner(ty).map_or((false, ty), |inner| (true, inner))
}

/// Fail unless a `Sometimes` field, or its struct, has `#[serde(default)]`. Without it, serde decodes a
/// missing `Sometimes<Option<T>>` as `Present(None)`, which clears the column.
fn require_sometimes_default(container: &[Attribute], field: &syn::Field) -> syn::Result<()> {
    if sometimes_inner(&field.ty).is_none() || serde_default(container) || serde_default(&field.attrs) {
        return Ok(());
    }

    Err(syn::Error::new_spanned(
        &field.ty,
        "a `Sometimes` field needs `#[serde(default)]`, so a request that leaves it out decodes as `Sometimes::Missing`",
    ))
}

/// Whether the attributes include serde's `default`, as `#[serde(default)]` or `#[serde(default = "..")]`.
fn serde_default(attrs: &[Attribute]) -> bool {
    attrs.iter().filter(|attr| attr.path().is_ident("serde")).any(|attr| {
        attr.parse_args_with(syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated)
            .is_ok_and(|metas| metas.iter().any(|meta| meta.path().is_ident("default")))
    })
}
