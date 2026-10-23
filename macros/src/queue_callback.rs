use proc_macro2::TokenStream;
use quote::{format_ident, quote, quote_spanned};
use syn::parse::{Parse, ParseStream};
use syn::spanned::Spanned;
use syn::{FnArg, ImplItemFn, ItemImpl, Meta, ReturnType, Type};

use crate::job::{is_dependency, is_reference_to, method, string};

#[derive(Default)]
pub(crate) struct Options {
    name: Option<syn::LitStr>,
}

impl Parse for Options {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        if input.is_empty() {
            return Ok(Self::default());
        }
        match input.parse::<Meta>()? {
            Meta::NameValue(option) if option.path.is_ident("name") && input.is_empty() => Ok(Self {
                name: Some(string(&option.value, "name")?),
            }),
            option => Err(syn::Error::new_spanned(
                option,
                "`callback` takes only a name, such as `#[callback(name = \"imports.finished\")]`",
            )),
        }
    }
}

/// Which callback method is being expanded, and what it may receive.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Then,
    Catch,
    Finally,
}

impl Kind {
    const fn name(self) -> &'static str {
        match self {
            Self::Then => "then",
            Self::Catch => "catch",
            Self::Finally => "finally",
        }
    }
}

/// Expand `#[callback]` on the impl holding a callback's `then`, `catch` or `finally` methods:
/// implement `Callback` and a trait for each method, and register the callback by name.
pub(crate) fn expand(options: Options, implementation: ItemImpl) -> syn::Result<TokenStream> {
    if implementation.trait_.is_some()
        || !implementation.generics.params.is_empty()
        || implementation.generics.where_clause.is_some()
    {
        return Err(syn::Error::new_spanned(
            &implementation,
            "`callback` requires an inherent impl without generic parameters",
        ));
    }
    let ty = &implementation.self_ty;
    let Type::Path(path) = &**ty else {
        return Err(syn::Error::new_spanned(
            ty,
            "`callback` goes on the impl of a named struct or enum",
        ));
    };
    let ident = &path.path.segments.last().expect("a type path has a segment").ident;

    let then = method(&implementation, "then")?;
    let catch = method(&implementation, "catch")?;
    let finally = method(&implementation, "finally")?;
    if then.is_none() && catch.is_none() && finally.is_none() {
        return Err(syn::Error::new_spanned(
            &implementation.self_ty,
            "a callback requires an async `then`, `catch` or `finally` method",
        ));
    }

    let mut impls = Vec::new();
    let mut registrations = Vec::new();
    if let Some(then) = then {
        let (call, _) = call(ty, then, Kind::Then)?;
        impls.push(quote! {
            impl ::laravel::queue::Then for #ty {
                async fn then(self, __laravel_batch: &::laravel::queue::Batch) -> ::laravel::Result<()> {
                    #call
                }
            }
        });
        registrations.push(quote!(.then::<#ty>()));
    }
    if let Some(catch) = catch {
        let (call, takes_batch) = call(ty, catch, Kind::Catch)?;
        let batch = takes_batch.then(|| {
            quote! {
                let ::std::option::Option::Some(__laravel_batch) = __laravel_batch else {
                    return ::std::result::Result::Err(::laravel::Error::msg(
                        500,
                        ::std::format!(
                            "The callback [{}] takes a `&Batch`, so only a batch can call its `catch`",
                            <Self as ::laravel::queue::Callback>::NAME,
                        ),
                    ));
                };
            }
        });
        let chain = (!takes_batch).then(|| quote!(impl ::laravel::queue::ChainCatch for #ty {}));
        impls.push(quote! {
            impl ::laravel::queue::Catch for #ty {
                async fn catch(
                    self,
                    __laravel_batch: ::std::option::Option<&::laravel::queue::Batch>,
                    __laravel_error: &::laravel::Error,
                ) -> ::laravel::Result<()> {
                    #batch
                    #call
                }
            }

            #chain
        });
        registrations.push(quote!(.catch::<#ty>()));
    }
    if let Some(finally) = finally {
        let (call, _) = call(ty, finally, Kind::Finally)?;
        impls.push(quote! {
            impl ::laravel::queue::Finally for #ty {
                async fn finally(self, __laravel_batch: &::laravel::queue::Batch) -> ::laravel::Result<()> {
                    #call
                }
            }
        });
        registrations.push(quote!(.finally::<#ty>()));
    }

    let name = options.name.map_or_else(
        || quote!(::std::concat!(::std::module_path!(), "::", ::std::stringify!(#ident))),
        |name| quote!(#name),
    );

    Ok(quote! {
        #implementation

        impl ::laravel::queue::Callback for #ty {
            const NAME: &'static str = #name;
        }

        #(#impls)*

        ::laravel::queue::__inventory::submit! {
            ::laravel::queue::__CallbackRegistration::new::<#ty>() #(#registrations)*
        }
    })
}

/// Resolve a callback method's services and call it, normalizing its result. Also says whether
/// the method takes the `&Batch`.
fn call(ty: &Type, method: &ImplItemFn, kind: Kind) -> syn::Result<(TokenStream, bool)> {
    let name = &method.sig.ident;
    let mut batch = false;
    let mut error = false;
    let mut resolve = Vec::new();
    let mut arguments = Vec::new();
    for (index, argument) in method.sig.inputs.iter().skip(1).enumerate() {
        let FnArg::Typed(argument) = argument else {
            unreachable!("only the first argument can be a receiver")
        };
        if is_reference_to(&argument.ty, "Batch") {
            if std::mem::replace(&mut batch, true) {
                return Err(syn::Error::new_spanned(
                    argument,
                    format!("`{name}` takes at most one `&Batch`"),
                ));
            }
            arguments.push(quote!(__laravel_batch));
        } else if kind == Kind::Catch && is_reference_to(&argument.ty, "Error") {
            if std::mem::replace(&mut error, true) {
                return Err(syn::Error::new_spanned(
                    argument,
                    "`catch` takes at most one `&laravel::Error`",
                ));
            }
            arguments.push(quote!(__laravel_error));
        } else if is_dependency(&argument.ty) {
            let dependency = &argument.ty;
            let binding = format_ident!("__laravel_dependency_{index}");
            resolve.push(quote_spanned! {dependency.span()=>
                let #binding: #dependency =
                    <#dependency as ::laravel::queue::__Dependency>::resolve(<Self as ::laravel::queue::Callback>::NAME).await?;
            });
            arguments.push(quote!(#binding));
        } else {
            let expected = match kind {
                Kind::Catch => {
                    "`catch` takes an `&laravel::Error`, a `&Batch`, `Inject<T>` services and `Section<T>` config sections"
                }
                Kind::Then | Kind::Finally => {
                    "takes a `&Batch`, `Inject<T>` services and `Section<T>` config sections: a callback's data belongs in its fields"
                }
            };
            let message = match kind {
                Kind::Catch => expected.to_owned(),
                Kind::Then | Kind::Finally => format!("`{}` {expected}", kind.name()),
            };
            return Err(syn::Error::new_spanned(&argument.ty, message));
        }
    }

    let output = match &method.sig.output {
        ReturnType::Type(_, output) => output.span(),
        ReturnType::Default => method.sig.ident.span(),
    };
    let result = quote_spanned! {output=> ::laravel::queue::JobResult::into_result(__laravel_output)};

    Ok((
        quote! {
            #(#resolve)*
            let __laravel_output = <#ty>::#name(self, #(#arguments),*).await;
            #result
        },
        batch,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn error(options: &str, input: &str) -> String {
        let options = match syn::parse_str::<Options>(options) {
            Ok(options) => options,
            Err(error) => return error.to_string(),
        };
        expand(options, syn::parse_str(input).unwrap()).unwrap_err().to_string()
    }

    #[test]
    fn invalid_callbacks_have_actionable_errors() {
        for (options, input, expected) in [
            ("", "impl Example {}", "`then`, `catch` or `finally`"),
            ("", "impl Example { fn then(self) {} }", "safe async method"),
            ("", "impl Example { async fn finally(&self) {} }", "consume `self`"),
            (
                "",
                "impl Example { async fn then(self, id: i64) {} }",
                "belongs in its fields",
            ),
            (
                "",
                "impl Example { async fn then(self, error: &Error) {} }",
                "belongs in its fields",
            ),
            (
                "",
                "impl Example { async fn catch(self, a: &Error, b: &Error) {} }",
                "at most one `&laravel::Error`",
            ),
            (
                "",
                "impl Example { async fn then(self, a: &Batch, b: &Batch) {} }",
                "at most one `&Batch`",
            ),
            (
                "",
                "impl<T> Example<T> { async fn then(self) {} }",
                "without generic parameters",
            ),
            (
                "queue = \"x\"",
                "impl Example { async fn then(self) {} }",
                "takes only a name",
            ),
        ] {
            let error = error(options, input);
            assert!(error.contains(expected), "{options} {input}: {error}");
        }
    }

    #[test]
    fn only_catch_methods_without_a_batch_are_chain_callbacks() {
        let expand = |input: &str| {
            expand(Options::default(), syn::parse_str(input).unwrap())
                .unwrap()
                .to_string()
        };

        assert!(expand("impl Example { async fn catch(self, error: &Error) {} }").contains("ChainCatch"));
        assert!(!expand("impl Example { async fn catch(self, batch: &Batch) {} }").contains("ChainCatch"));
    }
}
