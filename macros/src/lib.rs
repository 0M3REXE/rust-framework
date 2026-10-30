//! Laravel Omega's procedural macros. Use them through the `laravel` crate, which
//! re-exports them:
//!
//! - `#[laravel::auth::page]` and `laravel::auth::{Authenticatable, MustVerifyEmail, policy}`
//! - `laravel::embed!`, `#[laravel::once]` and `#[laravel::test]`
//! - `laravel::config::Section`
//! - `#[laravel::console::command]`
//! - `#[laravel::container::singleton]` and `laravel::container::Service`
//! - `laravel::db::{query!, FromRow, Json, Enum}`
//! - `#[laravel::event::listener]` and `laravel::event::Event`
//! - `laravel::mail::Mailable`
//! - `#[laravel::notification]` and `#[laravel::notification::channel]`
//! - `laravel::exceptions::Status`
//! - `#[laravel::http::middleware]`
//! - `#[laravel::queue::job]`, `#[laravel::queue::middleware]` and `#[laravel::queue::callback]`
//! - `laravel::routing::resource!`
//! - `laravel::validation::Validate`

mod auth_page;
mod authenticatable;
mod command;
mod database_enum;
mod debug_handler;
mod event;
mod from_row;
mod job;
mod job_middleware;
mod json;
mod listener;
mod mailable;
mod middleware;
mod migrations;
mod notification;
mod once;
mod policy;
mod query;
mod queue_callback;
mod resource;
mod section;
mod service;
mod status;
mod syntax;
mod testing;
mod validation;

use std::path::{Path, PathBuf};

use proc_macro::TokenStream;
use quote::quote;
use syn::{LitStr, parse_macro_input};

/// Implement `Authenticatable` from a user's `id`, `password`, and `remember_token` fields, or the fields marked `#[auth(id)]`, `#[auth(password)]`, and `#[auth(remember_token)]`.
/// Use through `laravel::auth::Authenticatable`.
#[proc_macro_derive(Authenticatable, attributes(auth))]
pub fn authenticatable(input: TokenStream) -> TokenStream {
    authenticatable::expand(parse_macro_input!(input as syn::DeriveInput))
        .unwrap_or_else(|error| error.to_compile_error())
        .into()
}

/// Implement `MustVerifyEmail` from a user's `email` and `email_verified_at` fields, or the fields marked `#[auth(email)]` and `#[auth(email_verified_at)]`.
/// Use through `laravel::auth::MustVerifyEmail`.
#[proc_macro_derive(MustVerifyEmail, attributes(auth))]
pub fn must_verify_email(input: TokenStream) -> TokenStream {
    authenticatable::expand_must_verify_email(parse_macro_input!(input as syn::DeriveInput))
        .unwrap_or_else(|error| error.to_compile_error())
        .into()
}

/// Mark a handler as a page that authentication sends users to: `#[auth::page(login)]`,
/// `#[auth::page(reset_password)]`, `#[auth::page(home)]`, `#[auth::page(verification_notice)]`, or
/// `#[auth::page(verify_email)]`. Use through `laravel::auth::page`.
#[proc_macro_attribute]
pub fn auth_page(args: TokenStream, input: TokenStream) -> TokenStream {
    let page = parse_macro_input!(args as syn::Ident);
    let function = parse_macro_input!(input as syn::ItemFn);
    auth_page::expand(&page, &function)
        .unwrap_or_else(|error| error.to_compile_error())
        .into()
}

/// Decode a named-field struct by column name. Use through `laravel::db::FromRow`.
#[proc_macro_derive(FromRow, attributes(db))]
pub fn from_row(input: TokenStream) -> TokenStream {
    from_row::expand(parse_macro_input!(input as syn::DeriveInput))
        .unwrap_or_else(|error| error.to_compile_error())
        .into()
}

/// Opt a serializable type into direct JSON binding. Use through `laravel::db::Json`.
#[proc_macro_derive(Json)]
pub fn json(input: TokenStream) -> TokenStream {
    json::expand(parse_macro_input!(input as syn::DeriveInput)).into()
}

/// Bind and decode a fieldless enum as Serde string text. Use through `laravel::db::Enum`.
#[proc_macro_derive(Enum, attributes(serde))]
pub fn database_enum(input: TokenStream) -> TokenStream {
    database_enum::expand(parse_macro_input!(input as syn::DeriveInput))
        .unwrap_or_else(|error| error.to_compile_error())
        .into()
}

/// Bind captured variables in a SQL literal. Use through `laravel::db::query!`.
#[proc_macro]
pub fn query(input: TokenStream) -> TokenStream {
    query::expand(parse_macro_input!(input as query::Input))
        .unwrap_or_else(|error| error.to_compile_error())
        .into()
}

/// Declare typed request input rules. Use through `laravel::validation::Validate`.
#[proc_macro_derive(Validate, attributes(validate, serde))]
pub fn validate(input: TokenStream) -> TokenStream {
    validation::expand(parse_macro_input!(input as syn::DeriveInput))
        .unwrap_or_else(|error| error.to_compile_error())
        .into()
}

/// Adapt an async command's `handle` method to the console runner, or turn an async function
/// into a command: `#[command("mail:send")]`.
#[proc_macro_attribute]
pub fn command(args: TokenStream, input: TokenStream) -> TokenStream {
    let options = parse_macro_input!(args as command::Options);
    match syn::parse::<syn::Item>(input) {
        Ok(syn::Item::Fn(function)) => command::expand_function(options, function),
        Ok(syn::Item::Impl(implementation)) if options.is_empty() => command::expand(implementation),
        Ok(syn::Item::Impl(implementation)) => Err(syn::Error::new_spanned(
            implementation.impl_token,
            "`command` on an impl takes no arguments: name the command with clap's `#[command(name = ..)]` on its struct",
        )),
        Ok(item) => Err(syn::Error::new_spanned(
            item,
            "`command` goes on an async function, or on the impl of a command struct",
        )),
        Err(error) => Err(error),
    }
    .unwrap_or_else(|error| error.to_compile_error())
    .into()
}

/// Register an async event listener for opt-in discovery: `#[listener]`, `#[listener(after_commit)]`,
/// or `#[listener(queued, ..)]` on an async function or a listener struct's impl.
#[proc_macro_attribute]
pub fn listener(args: TokenStream, input: TokenStream) -> TokenStream {
    let args = parse_macro_input!(args as listener::Args);
    listener::expand(args, parse_macro_input!(input as syn::Item))
        .unwrap_or_else(|error| error.to_compile_error())
        .into()
}

/// Build a mail message from a struct's fields: `#[mail(view = "..", subject = "..")]`, with
/// `#[mail(to)]`, `cc`, `bcc`, `reply_to`, and `attach` on fields. Use through `laravel::mail::Mailable`.
#[proc_macro_derive(Mailable, attributes(mail))]
pub fn mailable(input: TokenStream) -> TokenStream {
    mailable::expand(parse_macro_input!(input as syn::DeriveInput))
        .unwrap_or_else(|error| error.to_compile_error())
        .into()
}

/// Give an error type, or each of an enum's variants, a response status: `#[status(402)]`.
/// Use through `laravel::exceptions::Status`.
#[proc_macro_derive(Status, attributes(status))]
pub fn status(input: TokenStream) -> TokenStream {
    status::expand(parse_macro_input!(input as syn::DeriveInput))
        .unwrap_or_else(|error| error.to_compile_error())
        .into()
}

/// Register a module's handlers as a resource on the caller's `route`: `resource!(photos)`.
#[proc_macro]
pub fn resource(input: TokenStream) -> TokenStream {
    resource::expand(parse_macro_input!(input as syn::UseTree))
        .unwrap_or_else(|error| error.to_compile_error())
        .into()
}

/// Check a route handler's arguments, return type and future one at a time, so a mistake points
/// at the part that's wrong. Use through `laravel::routing::debug_handler`.
#[proc_macro_attribute]
pub fn debug_handler(args: TokenStream, input: TokenStream) -> TokenStream {
    if !args.is_empty() {
        return syn::Error::new(proc_macro2::Span::call_site(), "`debug_handler` takes no arguments")
            .to_compile_error()
            .into();
    }
    debug_handler::expand(parse_macro_input!(input as syn::ItemFn))
        .unwrap_or_else(|error| error.to_compile_error())
        .into()
}

/// Make a notification from the impl holding its `mail`, `sms`, and `#[via(Channel)]` methods,
/// and optionally its `channels` method. Use through `laravel::notification`.
#[proc_macro_attribute]
pub fn notification(args: TokenStream, input: TokenStream) -> TokenStream {
    if !args.is_empty() {
        return syn::Error::new(proc_macro2::Span::call_site(), "`notification` takes no arguments")
            .to_compile_error()
            .into();
    }
    notification::expand(parse_macro_input!(input as syn::ItemImpl))
        .unwrap_or_else(|error| error.to_compile_error())
        .into()
}

/// Make a package notification channel from the impl holding its async `send` function:
/// `#[channel]` or `#[channel(name = "slack")]`. Use through `laravel::notification::channel`.
#[proc_macro_attribute]
pub fn notification_channel(args: TokenStream, input: TokenStream) -> TokenStream {
    let options = parse_macro_input!(args as notification::ChannelOptions);
    notification::expand_channel(options, parse_macro_input!(input as syn::ItemImpl))
        .unwrap_or_else(|error| error.to_compile_error())
        .into()
}

/// Make a serializable struct a queued job, from the impl holding its async `handle` method:
/// `#[job]` or `#[job(queue = "podcasts", tries = 3)]`. Use through `laravel::queue::job`.
#[proc_macro_attribute]
pub fn job(args: TokenStream, input: TokenStream) -> TokenStream {
    let options = parse_macro_input!(args as job::Options);
    job::expand(options, parse_macro_input!(input as syn::ItemImpl))
        .unwrap_or_else(|error| error.to_compile_error())
        .into()
}

/// Make an async function or a serializable struct's impl a batch or chain callback:
/// `#[callback]` or `#[callback(name = "..")]`. Function arguments other than `&Batch`,
/// `&Error`, `Inject<T>` and `Section<T>` become captured fields. Use through `laravel::queue::callback`.
#[proc_macro_attribute]
pub fn queue_callback(args: TokenStream, input: TokenStream) -> TokenStream {
    let options = parse_macro_input!(args as queue_callback::Options);
    queue_callback::expand_item(options, parse_macro_input!(input as syn::Item))
        .unwrap_or_else(|error| error.to_compile_error())
        .into()
}

/// Turn an async function into job middleware: a struct named after the function, with the
/// arguments after `next` as its fields. Use through `laravel::queue::middleware`.
#[proc_macro_attribute]
pub fn job_middleware(args: TokenStream, input: TokenStream) -> TokenStream {
    if !args.is_empty() {
        return syn::Error::new(proc_macro2::Span::call_site(), "`middleware` takes no arguments")
            .to_compile_error()
            .into();
    }
    job_middleware::expand(parse_macro_input!(input as syn::ItemFn))
        .unwrap_or_else(|error| error.to_compile_error())
        .into()
}

/// Read a config section from the environment, and register it for discovery.
#[proc_macro_derive(Section, attributes(env, section))]
pub fn section(input: TokenStream) -> TokenStream {
    section::expand(parse_macro_input!(input as syn::DeriveInput))
        .unwrap_or_else(|error| error.to_compile_error())
        .into()
}

/// Register an async function as a service's factory, for discovery: `#[singleton]` or
/// `#[singleton(as = dyn Trait)]`.
#[proc_macro_attribute]
pub fn singleton(args: TokenStream, input: TokenStream) -> TokenStream {
    let contracts = parse_macro_input!(args as service::Contracts);
    service::expand_singleton(contracts, parse_macro_input!(input as syn::ItemFn))
        .unwrap_or_else(|error| error.to_compile_error())
        .into()
}

/// Register a struct as a service built from its resolved fields, for discovery.
#[proc_macro_derive(Service, attributes(service))]
pub fn service(input: TokenStream) -> TokenStream {
    service::expand_derive(parse_macro_input!(input as syn::DeriveInput))
        .unwrap_or_else(|error| error.to_compile_error())
        .into()
}

/// Turn an async function into middleware: a struct named after the function, with the
/// arguments after `next` as its fields.
#[proc_macro_attribute]
pub fn middleware(args: TokenStream, input: TokenStream) -> TokenStream {
    if !args.is_empty() {
        return syn::Error::new(proc_macro2::Span::call_site(), "`middleware` takes no arguments")
            .to_compile_error()
            .into();
    }
    middleware::expand(parse_macro_input!(input as syn::ItemFn))
        .unwrap_or_else(|error| error.to_compile_error())
        .into()
}

/// Make an inherent `impl` block's methods a policy's abilities, running its `before` method at
/// the start of each. Use through `laravel::auth::policy`.
#[proc_macro_attribute]
pub fn policy(args: TokenStream, input: TokenStream) -> TokenStream {
    if !args.is_empty() {
        return syn::Error::new(proc_macro2::Span::call_site(), "`policy` takes no arguments")
            .to_compile_error()
            .into();
    }
    policy::expand(parse_macro_input!(input as syn::ItemImpl))
        .unwrap_or_else(|error| error.to_compile_error())
        .into()
}

/// Remember an async function's result for the rest of the context, keyed by its arguments.
#[proc_macro_attribute]
pub fn once(args: TokenStream, input: TokenStream) -> TokenStream {
    if !args.is_empty() {
        return syn::Error::new(proc_macro2::Span::call_site(), "`once` takes no arguments")
            .to_compile_error()
            .into();
    }
    once::expand(parse_macro_input!(input as syn::ItemFn))
        .unwrap_or_else(|error| error.to_compile_error())
        .into()
}

/// Give an event type `dispatch` and `dispatch_background` methods, and hold it until commit with
/// `#[event(after_commit)]`. Use through `laravel::event::Event`.
///
/// Add `#[event(broadcast(private = "orders.{order_id}"))]` to queue a broadcast of
/// unrestricted public fields. `broadcast_now` publishes immediately instead. Channels
/// support repeated `public`, `private`, and `presence` entries and an optional event `name`.
/// Fields support `#[event(skip)]` and `#[event(rename = "...")]`.
/// Bare `#[event(broadcast)]` lets a manual `laravel::broadcast::Broadcast` implementation
/// choose channels and override the default payload.
#[proc_macro_derive(Event, attributes(event))]
pub fn event(input: TokenStream) -> TokenStream {
    event::expand(parse_macro_input!(input as syn::DeriveInput))
        .unwrap_or_else(|error| error.to_compile_error())
        .into()
}

/// Run a unit test, or boot an application test when it takes an `Application`.
///
/// Application tests use `app::testing::create` by default. Set
/// `app = path::to::factory` to use another factory.
#[proc_macro_attribute]
pub fn test(args: TokenStream, input: TokenStream) -> TokenStream {
    let args = parse_macro_input!(args as testing::Args);
    let function = parse_macro_input!(input as syn::ItemFn);
    testing::expand(args, function)
        .unwrap_or_else(|error| error.to_compile_error())
        .into()
}

/// Compile a directory of migrations into the binary: `laravel::db::migrations!("database/migrations")`.
#[proc_macro]
pub fn migrations(input: TokenStream) -> TokenStream {
    let literal = parse_macro_input!(input as LitStr);
    migrations::expand(&literal)
        .unwrap_or_else(|error| error.to_compile_error())
        .into()
}

/// Embed a directory's files in the binary: `laravel::embed!("resources/views")`.
///
/// The path is relative to the crate's `Cargo.toml`. Files and directories
/// whose names start with a dot, such as `.DS_Store`, are left out.
///
/// Each file is included with `include_bytes!`, so editing one rebuilds
/// the crate. Adding a file doesn't rebuild it, since Cargo can't watch a
/// directory. After adding a file, touch a source file or rebuild.
#[proc_macro]
pub fn embed(input: TokenStream) -> TokenStream {
    let literal = parse_macro_input!(input as LitStr);

    match embed_directory(&literal.value()) {
        Ok(tokens) => tokens.into(),
        Err(message) => syn::Error::new(literal.span(), message).to_compile_error().into(),
    }
}

fn embed_directory(relative: &str) -> Result<proc_macro2::TokenStream, String> {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").map_err(|_| "`CARGO_MANIFEST_DIR` isn't set".to_owned())?;
    let directory = Path::new(&manifest).join(relative);
    if !directory.is_dir() {
        return Err(format!("there's no directory `{}` to embed", directory.display()));
    }

    let mut files = Vec::new();
    collect(&directory, "", &mut files).map_err(|error| format!("`{}` can't be read: {error}", directory.display()))?;
    files.sort();

    let directory = path_string(&directory)?;
    let entries = files
        .iter()
        .map(|(name, path)| path_string(path).map(|path| quote! { (#name, ::core::include_bytes!(#path) as &[u8]) }))
        .collect::<Result<Vec<_>, _>>()?;

    Ok(quote! {
        {
            static FILES: &[(&str, &[u8])] = &[#(#entries),*];
            ::laravel::embed::Embedded::__new(#directory, FILES)
        }
    })
}

fn collect(directory: &Path, prefix: &str, files: &mut Vec<(String, PathBuf)>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(directory)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }

        let relative = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        let path = entry.path();
        if path.is_dir() {
            collect(&path, &relative, files)?;
        } else {
            files.push((relative, path));
        }
    }
    Ok(())
}

fn path_string(path: &Path) -> Result<String, String> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("`{}` isn't valid UTF-8", path.display()))
}
