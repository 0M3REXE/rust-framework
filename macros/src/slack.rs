use proc_macro2::TokenStream;
use quote::{quote, quote_spanned};
use syn::parse::{Parse, ParseStream};
use syn::spanned::Spanned;
use syn::{Expr, ItemImpl, LitStr, Token};

use crate::job::Options;
use crate::queue::{self, Provided};
use crate::syntax;

/// `slack::markdown!`'s format string and arguments.
pub(crate) struct Markdown {
    format: LitStr,
    positional: Vec<Expr>,
    named: Vec<(syn::Ident, Expr)>,
}

impl Parse for Markdown {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let format: LitStr = input.parse()?;
        let mut positional = Vec::new();
        let mut named = Vec::new();
        while !input.is_empty() {
            input.parse::<Token![,]>()?;
            if input.is_empty() {
                break;
            }
            if input.peek(syn::Ident) && input.peek2(Token![=]) && !input.peek2(Token![==]) {
                let name: syn::Ident = input.parse()?;
                input.parse::<Token![=]>()?;
                named.push((name, input.parse()?));
            } else {
                positional.push(input.parse()?);
            }
        }

        Ok(Self {
            format,
            positional,
            named,
        })
    }
}

/// Format like `format!`, wrapping every argument, including those captured from the format
/// string, so each formats as escaped markdown...
pub(crate) fn expand_markdown(markdown: Markdown) -> TokenStream {
    let Markdown {
        format,
        positional,
        mut named,
    } = markdown;
    for captured in captures(&format.value()) {
        if !named.iter().any(|(name, _)| *name == captured) {
            let ident = syn::Ident::new(&captured, format.span());
            named.push((ident.clone(), syn::parse_quote!(#ident)));
        }
    }
    let wrap = |expr: &Expr| quote_spanned!(expr.span()=> ::laravel::slack::__Fragment(&(#expr)));
    let positional = positional.iter().map(wrap);
    let named = named.iter().map(|(name, expr)| {
        let expr = wrap(expr);
        quote!(#name = #expr)
    });

    quote! {
        ::laravel::slack::Markdown::__formatted(::std::format!(#format #(, #positional)* #(, #named)*))
    }
}

/// The identifiers a format string names inside its braces, as in `{name}` or `{name:>5}`...
fn captures(format: &str) -> Vec<String> {
    let mut captures = Vec::new();
    let mut characters = format.chars().peekable();
    while let Some(character) = characters.next() {
        match character {
            '{' if characters.peek() == Some(&'{') => {
                characters.next();
            }
            '{' => {
                let argument: String = characters.by_ref().take_while(|c| *c != '}').collect();
                let name = argument.split(':').next().unwrap_or_default().trim();
                let identifier = name.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_')
                    && name.chars().all(|c| c.is_alphanumeric() || c == '_');
                if identifier && !captures.iter().any(|captured| captured == name) {
                    captures.push(name.to_owned());
                }
            }
            _ => {}
        }
    }

    captures
}

pub(crate) fn expand_action(options: Options, implementation: ItemImpl) -> syn::Result<TokenStream> {
    let ident = syntax::inherent_impl(&implementation, "action")?;
    let ty = &implementation.self_ty;
    if options.debounce_for {
        return Err(syn::Error::new(
            proc_macro2::Span::call_site(),
            "a Slack action can't be debounced: Slack sends each click once",
        ));
    }
    if let Some(name) = options.name().filter(|name| name.value().contains('#')) {
        return Err(syn::Error::new_spanned(name, "an action's name can't contain `#`"));
    }
    let handler = syntax::consuming_method(&implementation, "handle")?
        .ok_or_else(|| syn::Error::new_spanned(ty, "a Slack action requires an async `handle` method"))?;
    let handle = queue::call(
        quote!(<#ty>::handle),
        quote!(self),
        &handler.sig,
        &[Provided::Interaction],
        quote!(<Self as ::laravel::slack::Action>::NAME),
        "`handle` takes an `&Interaction`, `Inject<T>` services and `Section<T>` config sections: an action's data belongs in its fields",
    )?;
    let items = options.items(ident);

    Ok(quote! {
        #implementation

        impl ::laravel::slack::Action for #ty {
            #items

            async fn handle(self, __laravel_interaction: &::laravel::slack::Interaction) -> ::laravel::Result<()> {
                #handle
            }
        }

        ::laravel::__inventory::submit! {
            ::laravel::queue::__Registration::new::<::laravel::slack::__Handle<#ty>>()
        }

        ::laravel::__inventory::submit! {
            ::laravel::slack::__Registration::new::<#ty>()
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captures_are_the_names_inside_braces() {
        assert_eq!(
            captures("{{literal}} {name} {0} {} {count:>5} {name} {a_1:?}"),
            ["name", "count", "a_1"]
        );
    }
}
