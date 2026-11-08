use proc_macro2::TokenStream;
use quote::quote;
use syn::ext::IdentExt;
use syn::parse::{Parse, ParseStream};
use syn::punctuated::Punctuated;
use syn::{Ident, ItemFn, Token};

pub(crate) struct Args {
    default: bool,
    without_events: bool,
}

impl Parse for Args {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let mut args = Self {
            default: false,
            without_events: false,
        };
        for option in Punctuated::<Ident, Token![,]>::parse_terminated(input)? {
            let given = match option.to_string().as_str() {
                "default" => std::mem::replace(&mut args.default, true),
                "without_events" => std::mem::replace(&mut args.without_events, true),
                _ => {
                    return Err(syn::Error::new_spanned(
                        option,
                        "unknown `#[seeder]` option: expected `default` or `without_events`",
                    ));
                }
            };
            if given {
                return Err(syn::Error::new_spanned(&option, format!("`{option}` is given twice")));
            }
        }

        Ok(args)
    }
}

/// Wrap the seeder's body so it runs once per seeding run, and register it for discovery.
pub(crate) fn expand(args: Args, function: ItemFn) -> syn::Result<TokenStream> {
    let signature = &function.sig;
    if signature.asyncness.is_none() || signature.unsafety.is_some() || !signature.generics.params.is_empty() {
        return Err(syn::Error::new_spanned(
            signature,
            "a seeder is an async function, such as `async fn users() -> laravel::Result<()>`",
        ));
    }
    if !signature.inputs.is_empty() {
        return Err(syn::Error::new_spanned(
            &signature.inputs,
            "a seeder takes no parameters; resolve services with `laravel::resolve`",
        ));
    }

    let ItemFn { attrs, vis, sig, block } = function;
    let name = &sig.ident;
    let seeder = name.unraw().to_string();
    let output = &sig.output;
    let Args {
        default,
        without_events,
    } = args;

    Ok(quote! {
        #(#attrs)*
        #vis #sig {
            async fn __laravel_seeder() #output #block

            ::laravel::db::__seed(#seeder, #without_events, __laravel_seeder()).await
        }

        ::laravel::__inventory::submit! {
            ::laravel::db::__Seeder {
                crate_name: ::core::env!("CARGO_CRATE_NAME"),
                name: #seeder,
                path: || ::std::any::type_name_of_val(&#name),
                default: #default,
                run: || ::std::boxed::Box::pin(#name()),
            }
        }
    })
}
