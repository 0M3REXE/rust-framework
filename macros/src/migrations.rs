use std::path::{Path, PathBuf};

use proc_macro2::{Span, TokenStream};
use quote::{format_ident, quote};
use syn::{FnArg, Ident, Item, ItemFn, LitStr, Type};

/// Include each `.rs` file in the directory as a module, and wrap its `migrate` in a step whose
/// kind follows the function's parameter.
pub(crate) fn expand(literal: &LitStr) -> syn::Result<TokenStream> {
    let error = |message: String| syn::Error::new(literal.span(), message);
    let manifest = std::env::var("CARGO_MANIFEST_DIR").map_err(|_| error("`CARGO_MANIFEST_DIR` isn't set".into()))?;
    let files = files(&Path::new(&manifest).join(literal.value())).map_err(error)?;

    let mut modules = Vec::new();
    let mut migrations = Vec::new();
    let mut unparsed = false;
    for (index, (name, path)) in files.iter().enumerate() {
        let module = format_ident!("__migration_{index}");
        let path = path
            .to_str()
            .ok_or_else(|| error(format!("`{}` isn't valid UTF-8", path.display())))?;

        // Once included, the compiler reports a file that doesn't parse at its real location.
        let text = std::fs::read_to_string(path).ok();
        let Some(source) = text.as_deref().and_then(|text| syn::parse_file(text).ok()) else {
            unparsed = true;
            modules.push(quote! { #[path = #path] mod #module; });
            continue;
        };

        let migrate = migrate(name, &source.items).map_err(error)?;
        let (step, wrapper) = step(name, migrate, &module)?;

        modules.push(quote! {
            mod #module {
                #[path = #path]
                mod source;
                #wrapper
            }
        });
        let checksum = checksum(text.as_deref().unwrap_or_default());
        migrations.push(quote! { ::laravel::db::__Migration::__new(#name, #checksum, #step) });
    }

    if unparsed {
        return Ok(quote! {{
            #(#modules)*
            ::laravel::db::Migrations::default()
        }});
    }

    Ok(quote! {{
        #(#modules)*
        ::laravel::db::Migrations::__new(::std::vec![#(#migrations),*])
    }})
}

/// A 64-bit FNV-1a hash of the file, so tests can tell when a migration changed.
fn checksum(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// The directory's `.rs` files, by name, in name order. Subdirectories and dotfiles are left out.
fn files(directory: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    let unreadable = |error: std::io::Error| format!("`{}` can't be read: {error}", directory.display());
    if !directory.is_dir() {
        return Err(format!("there's no migrations directory `{}`", directory.display()));
    }

    let mut files = Vec::new();
    for entry in std::fs::read_dir(directory).map_err(unreadable)? {
        let path = entry.map_err(unreadable)?.path();
        if !path.is_file() || path.extension().is_none_or(|extension| extension != "rs") {
            continue;
        }
        let name = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .ok_or_else(|| format!("migration `{}` isn't named in valid UTF-8", path.display()))?;
        if !name.starts_with('.') {
            files.push((name.to_owned(), path.clone()));
        }
    }
    files.sort();

    Ok(files)
}

/// The migration's `migrate` function. A file written with `up` and `down` gets the fix in its error.
fn migrate<'a>(name: &str, items: &'a [Item]) -> Result<&'a ItemFn, String> {
    let fix = match (function(items, "up").is_some(), function(items, "down").is_some()) {
        (true, true) => Some("rename `up` to `migrate` and delete `down`"),
        (true, false) => Some("rename `up` to `migrate`"),
        (false, true) => Some("delete `down`"),
        (false, false) => None,
    };
    if let Some(fix) = fix {
        return Err(format!("migrations only run forward, so {fix} in migration `{name}`"));
    }

    function(items, "migrate").ok_or_else(|| format!("migration `{name}` has no top-level `pub async fn migrate`"))
}

fn function<'a>(items: &'a [Item], name: &str) -> Option<&'a ItemFn> {
    items.iter().find_map(|item| match item {
        Item::Fn(function) if function.sig.ident == name => Some(function),
        _ => None,
    })
}

/// The step for `migrate`, and the wrapper function that boxes its future.
/// `&mut AnyTransaction<'_>` runs it in a transaction, and `&AnyConnection` runs it without one.
fn step(name: &str, function: &ItemFn, module: &Ident) -> syn::Result<(TokenStream, TokenStream)> {
    let ident = &function.sig.ident;
    let parameter = match (function.sig.inputs.len(), function.sig.inputs.first()) {
        (1, Some(FnArg::Typed(parameter))) => Some(&*parameter.ty),
        _ => None,
    };
    let handle = match parameter {
        Some(Type::Reference(reference)) => match &*reference.elem {
            Type::Path(path) => path
                .path
                .segments
                .last()
                .map(|segment| (segment.ident.to_string(), reference.mutability.is_some())),
            _ => None,
        },
        _ => None,
    };
    let transaction = match handle.as_ref().map(|(name, mutable)| (name.as_str(), *mutable)) {
        Some(("AnyTransaction", true)) => true,
        Some(("AnyConnection", false)) => false,
        _ => {
            return Err(syn::Error::new(
                Span::call_site(),
                format!("`{ident}` in migration `{name}` must take `&mut AnyTransaction<'_>` or `&AnyConnection`"),
            ));
        }
    };

    Ok(if transaction {
        (
            quote! { ::laravel::db::__Step::Transaction(#module::#ident) },
            quote! {
                pub fn #ident<'a>(tx: &'a mut ::laravel::db::AnyTransaction<'_>) -> ::laravel::db::__StepFuture<'a> {
                    ::std::boxed::Box::pin(source::#ident(tx))
                }
            },
        )
    } else {
        (
            quote! { ::laravel::db::__Step::Connection(#module::#ident) },
            quote! {
                pub fn #ident(db: &::laravel::db::AnyConnection) -> ::laravel::db::__StepFuture<'_> {
                    ::std::boxed::Box::pin(source::#ident(db))
                }
            },
        )
    })
}
