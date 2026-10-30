//! Laravel Omega's procedural macros. Use them through the `laravel` crate, which re-exports
//! and documents them:
//!
//! - `#[laravel::auth::page]` and `laravel::auth::{Authenticatable, MustVerifyEmail, policy}`
//! - `laravel::embed!`, `#[laravel::once]` and `#[laravel::test]`
//! - `laravel::config::Section` and `#[laravel::config::section]`
//! - `#[laravel::console::command]`
//! - `#[laravel::container::singleton]` and `laravel::container::Service`
//! - `laravel::db::{query!, migrations!, FromRow, Json, Enum}`
//! - `#[laravel::event::listener]` and `laravel::event::Event`
//! - `#[laravel::feature::flag]`
//! - `laravel::mail::Mailable`
//! - `#[laravel::model::model]`, `laravel::model::Fill`, and `laravel::model::{create!, update!}`
//! - `#[laravel::notification]` and `#[laravel::notification::channel]`
//! - `laravel::exceptions::Status`
//! - `#[laravel::http::middleware]`
//! - `#[laravel::queue::job]`, `#[laravel::queue::middleware]` and `#[laravel::queue::callback]`
//! - `laravel::routing::{resource!, debug_handler}`
//! - `#[laravel::schedule::tasks]`
//! - `laravel::slack::markdown!` and `#[laravel::slack::action]`
//! - `laravel::validation::Validate`

mod auth_page;
mod authenticatable;
mod binding;
mod command;
mod debug_handler;
mod embed;
mod event;
mod feature;
mod fill;
mod from_row;
mod job;
mod job_middleware;
mod listener;
mod mailable;
mod middleware;
mod migrations;
mod model;
mod notification;
mod once;
mod policy;
mod query;
mod queue;
mod queue_callback;
mod relation;
mod resource;
mod schedule;
mod section;
mod service;
mod slack;
mod status;
mod syntax;
mod testing;
mod validation;
mod write;

use proc_macro::TokenStream;
use syn::parse::Parse;

/// Parse a macro's input and expand it, turning either step's error into a compile error.
fn expand<T: Parse>(
    input: TokenStream,
    expand: impl FnOnce(T) -> syn::Result<proc_macro2::TokenStream>,
) -> TokenStream {
    syn::parse(input)
        .and_then(expand)
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

fn no_arguments(name: &str, args: TokenStream) -> syn::Result<()> {
    let args = proc_macro2::TokenStream::from(args);
    if args.is_empty() {
        return Ok(());
    }

    Err(syn::Error::new_spanned(args, format!("`{name}` takes no arguments")))
}

#[proc_macro_derive(Authenticatable, attributes(auth))]
pub fn authenticatable(input: TokenStream) -> TokenStream {
    expand(input, authenticatable::expand)
}

#[proc_macro_derive(MustVerifyEmail, attributes(auth))]
pub fn must_verify_email(input: TokenStream) -> TokenStream {
    expand(input, authenticatable::expand_must_verify_email)
}

#[proc_macro_attribute]
pub fn auth_page(args: TokenStream, input: TokenStream) -> TokenStream {
    expand(input, |function| auth_page::expand(syn::parse(args)?, function))
}

#[proc_macro_derive(FromRow, attributes(db))]
pub fn from_row(input: TokenStream) -> TokenStream {
    expand(input, from_row::expand)
}

#[proc_macro_attribute]
pub fn model(args: TokenStream, input: TokenStream) -> TokenStream {
    expand(input, |item| model::expand(syn::parse(args)?, item))
}

#[proc_macro_derive(Fill, attributes(fill, fills))]
pub fn fill(input: TokenStream) -> TokenStream {
    expand(input, fill::expand)
}

#[proc_macro]
pub fn create(input: TokenStream) -> TokenStream {
    write::expand_create(input.into())
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

#[proc_macro]
pub fn update(input: TokenStream) -> TokenStream {
    write::expand_update(input.into())
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

#[proc_macro_derive(Json)]
pub fn json(input: TokenStream) -> TokenStream {
    expand(input, |input| Ok(binding::expand_json(input)))
}

#[proc_macro_derive(Enum)]
pub fn database_enum(input: TokenStream) -> TokenStream {
    expand(input, binding::expand_enum)
}

#[proc_macro]
pub fn query(input: TokenStream) -> TokenStream {
    expand(input, query::expand)
}

#[proc_macro]
pub fn raw(input: TokenStream) -> TokenStream {
    expand(input, query::expand_raw)
}

#[proc_macro]
pub fn migrations(input: TokenStream) -> TokenStream {
    expand(input, migrations::expand)
}

#[proc_macro_derive(Validate, attributes(validate, serde))]
pub fn validate(input: TokenStream) -> TokenStream {
    expand(input, validation::expand)
}

#[proc_macro_attribute]
pub fn command(args: TokenStream, input: TokenStream) -> TokenStream {
    expand(input, |item| command::expand(syn::parse(args)?, item))
}

#[proc_macro_attribute]
pub fn listener(args: TokenStream, input: TokenStream) -> TokenStream {
    expand(input, |item| listener::expand(syn::parse(args)?, item))
}

#[proc_macro_attribute]
pub fn flag(args: TokenStream, input: TokenStream) -> TokenStream {
    expand(input, |function| feature::expand(syn::parse(args)?, function))
}

#[proc_macro_derive(Event, attributes(event))]
pub fn event(input: TokenStream) -> TokenStream {
    expand(input, event::expand)
}

#[proc_macro_derive(Mailable, attributes(mail))]
pub fn mailable(input: TokenStream) -> TokenStream {
    expand(input, mailable::expand)
}

#[proc_macro_derive(Status, attributes(status))]
pub fn status(input: TokenStream) -> TokenStream {
    expand(input, status::expand)
}

#[proc_macro]
pub fn resource(input: TokenStream) -> TokenStream {
    expand(input, resource::expand)
}

#[proc_macro_attribute]
pub fn debug_handler(args: TokenStream, input: TokenStream) -> TokenStream {
    expand(input, |function| {
        no_arguments("debug_handler", args)?;
        debug_handler::expand(function)
    })
}

#[proc_macro_attribute]
pub fn notification(args: TokenStream, input: TokenStream) -> TokenStream {
    expand(input, |implementation| {
        no_arguments("notification", args)?;
        notification::expand(implementation)
    })
}

#[proc_macro_attribute]
pub fn notification_channel(args: TokenStream, input: TokenStream) -> TokenStream {
    expand(input, |implementation| {
        notification::expand_channel(syn::parse(args)?, implementation)
    })
}

#[proc_macro]
pub fn slack_markdown(input: TokenStream) -> TokenStream {
    expand(input, |markdown| Ok(slack::expand_markdown(markdown)))
}

#[proc_macro_attribute]
pub fn slack_action(args: TokenStream, input: TokenStream) -> TokenStream {
    expand(input, |implementation| {
        slack::expand_action(syn::parse(args)?, implementation)
    })
}

#[proc_macro_attribute]
pub fn job(args: TokenStream, input: TokenStream) -> TokenStream {
    expand(input, |implementation| job::expand(syn::parse(args)?, implementation))
}

#[proc_macro_attribute]
pub fn job_middleware(args: TokenStream, input: TokenStream) -> TokenStream {
    expand(input, |function| {
        no_arguments("middleware", args)?;
        job_middleware::expand(function)
    })
}

#[proc_macro_attribute]
pub fn queue_callback(args: TokenStream, input: TokenStream) -> TokenStream {
    expand(input, |item| queue_callback::expand_item(syn::parse(args)?, item))
}

#[proc_macro_derive(Section, attributes(env, section))]
pub fn section(input: TokenStream) -> TokenStream {
    expand(input, section::expand)
}

#[proc_macro_attribute]
pub fn config_section(args: TokenStream, input: TokenStream) -> TokenStream {
    expand(input, |function| {
        no_arguments("section", args)?;
        section::expand_function(function)
    })
}

#[proc_macro_attribute]
pub fn schedule_tasks(args: TokenStream, input: TokenStream) -> TokenStream {
    expand(input, |function| {
        no_arguments("tasks", args)?;
        schedule::expand(function)
    })
}

#[proc_macro_attribute]
pub fn singleton(args: TokenStream, input: TokenStream) -> TokenStream {
    expand(input, |function| service::expand_singleton(args.into(), function))
}

#[proc_macro_derive(Service, attributes(service))]
pub fn service(input: TokenStream) -> TokenStream {
    expand(input, service::expand_derive)
}

#[proc_macro_attribute]
pub fn middleware(args: TokenStream, input: TokenStream) -> TokenStream {
    expand(input, |function| {
        no_arguments("middleware", args)?;
        middleware::expand(function)
    })
}

#[proc_macro_attribute]
pub fn policy(args: TokenStream, input: TokenStream) -> TokenStream {
    expand(input, |implementation| {
        no_arguments("policy", args)?;
        policy::expand(implementation)
    })
}

#[proc_macro_attribute]
pub fn once(args: TokenStream, input: TokenStream) -> TokenStream {
    expand(input, |function| {
        no_arguments("once", args)?;
        once::expand(function)
    })
}

#[proc_macro_attribute]
pub fn test(args: TokenStream, input: TokenStream) -> TokenStream {
    expand(input, |function| testing::expand(syn::parse(args)?, function))
}

#[proc_macro]
pub fn embed(input: TokenStream) -> TokenStream {
    expand(input, embed::expand)
}
