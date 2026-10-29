use std::collections::HashSet;

use proc_macro2::TokenStream;
use quote::quote;
use syn::ext::IdentExt;
use syn::{Data, DeriveInput, Fields, Ident, LitStr};

pub(crate) fn expand(mailable: DeriveInput) -> syn::Result<TokenStream> {
    let options = Options::parse(&mailable)?;
    let name = &mailable.ident;
    let fields = match &mailable.data {
        Data::Struct(data) if matches!(data.fields, Fields::Named(_) | Fields::Unit) => &data.fields,
        _ => {
            return Err(syn::Error::new_spanned(
                name,
                "`Mailable` goes on a struct with named fields, or a unit struct",
            ));
        }
    };

    let mut inserts = Vec::new();
    let mut recipients = Vec::new();
    let mut attachments = Vec::new();
    let mut names = HashSet::new();
    for field in fields {
        let ident = field.ident.as_ref().expect("the struct has named fields");
        names.insert(ident.unraw().to_string());
        let role = Role::parse(field)?;
        if let Role::Attach = role {
            attachments.push(quote!(.attach(self.#ident)));
            continue;
        }

        let key = ident.unraw().to_string();
        inserts.push(quote!(data.insert(#key, &self.#ident);));
        if let Role::Recipient(method) = role {
            recipients.push(quote!(.#method(&self.#ident)));
        }
    }

    let data = if inserts.is_empty() {
        quote!(::laravel::view::ViewData::new())
    } else {
        quote! {{
            let mut data = ::laravel::view::ViewData::new();
            #(#inserts)*
            data
        }}
    };
    let words = words(&name.unraw().to_string());
    let subject = subject(options.subject, &words, &names, name)?;
    let body = match (options.view, options.text) {
        (view, None) => {
            let view =
                view.unwrap_or_else(|| LitStr::new(&format!("mail.{}", words.join("-").to_lowercase()), name.span()));
            quote!(let message = message.view(::laravel::view::view(#view, #data));)
        }
        (None, Some(text)) => quote!(let message = message.text(::laravel::view::view(#text, #data));),
        (Some(view), Some(text)) => quote! {
            let data = #data;
            let message = message
                .view(::laravel::view::view(#view, ::std::clone::Clone::clone(&data)))
                .text(::laravel::view::view(#text, data));
        },
    };
    let (impl_generics, type_generics, where_clause) = mailable.generics.split_for_impl();

    Ok(quote! {
        #[automatically_derived]
        impl #impl_generics ::laravel::mail::Mailable for #name #type_generics #where_clause {
            fn build(self) -> ::laravel::Result<::laravel::mail::Message> {
                let message = ::laravel::mail::Message::new().subject(#subject) #(#recipients)*;
                #body
                ::std::result::Result::Ok(message #(#attachments)*)
            }
        }
    })
}

#[derive(Default)]
struct Options {
    view: Option<LitStr>,
    text: Option<LitStr>,
    subject: Option<LitStr>,
}

impl Options {
    fn parse(mailable: &DeriveInput) -> syn::Result<Self> {
        let mut options = Self::default();
        for attribute in mailable
            .attrs
            .iter()
            .filter(|attribute| attribute.path().is_ident("mail"))
        {
            attribute.parse_nested_meta(|meta| {
                let slot = if meta.path.is_ident("view") {
                    &mut options.view
                } else if meta.path.is_ident("text") {
                    &mut options.text
                } else if meta.path.is_ident("subject") {
                    &mut options.subject
                } else {
                    return Err(meta.error("expected `view`, `text`, or `subject`"));
                };
                if slot.is_some() {
                    return Err(meta.error("duplicate mail option"));
                }
                *slot = Some(meta.value()?.parse()?);
                Ok(())
            })?;
        }

        Ok(options)
    }
}

/// What a field adds to the message besides its view data.
enum Role {
    Data,
    Recipient(Ident),
    Attach,
}

impl Role {
    fn parse(field: &syn::Field) -> syn::Result<Self> {
        let mut role = Self::Data;
        for attribute in field.attrs.iter().filter(|attribute| attribute.path().is_ident("mail")) {
            attribute.parse_nested_meta(|meta| {
                if !matches!(role, Self::Data) {
                    return Err(meta.error("give a field one mail option"));
                }
                role = match meta.path.get_ident() {
                    Some(ident) if ["to", "cc", "bcc", "reply_to"].iter().any(|name| ident == name) => {
                        Self::Recipient(ident.clone())
                    }
                    Some(ident) if ident == "attach" => Self::Attach,
                    _ => return Err(meta.error("expected `to`, `cc`, `bcc`, `reply_to`, or `attach`")),
                };
                Ok(())
            })?;
        }

        Ok(role)
    }
}

/// The subject: the given one with its `{field}` placeholders filled in, or the struct's name as
/// words, such as `Order Shipped`.
fn subject(
    subject: Option<LitStr>,
    words: &[String],
    fields: &HashSet<String>,
    name: &Ident,
) -> syn::Result<TokenStream> {
    let Some(subject) = subject else {
        let subject = words.join(" ");
        return Ok(quote!(#subject));
    };

    let mut arguments = Vec::new();
    let mut seen = HashSet::new();
    for placeholder in placeholders(&subject.value()) {
        if placeholder.is_empty() || placeholder.starts_with(|c: char| c.is_ascii_digit()) {
            return Err(syn::Error::new_spanned(
                &subject,
                "name a field in each subject placeholder, such as `{order_id}`",
            ));
        }
        if !fields.contains(placeholder) {
            return Err(syn::Error::new_spanned(
                &subject,
                format!("`{name}` has no field `{placeholder}` for the subject"),
            ));
        }
        if seen.insert(placeholder) {
            let ident = Ident::new_raw(placeholder, subject.span());
            let argument = Ident::new(placeholder, subject.span());
            arguments.push(quote!(#argument = self.#ident));
        }
    }

    Ok(quote!(::std::format!(#subject, #(#arguments),*)))
}

/// The argument names in a format string's placeholders, such as `total` in `{total:.2}`.
fn placeholders(format: &str) -> Vec<&str> {
    let mut names = Vec::new();
    let mut rest = format;
    while let Some(start) = rest.find(['{', '}']) {
        let brace = rest.as_bytes()[start];
        if rest[start + 1..].starts_with(brace as char) {
            rest = &rest[start + 2..];
            continue;
        }
        rest = &rest[start + 1..];
        if brace == b'{' {
            let end = rest.find('}').unwrap_or(rest.len());
            let name = rest[..end].split(':').next().unwrap_or_default();
            names.push(name.trim());
            rest = &rest[end..];
        }
    }

    names
}

/// A type's name split into words: `OrderShipped` is `Order` and `Shipped`, and `HTTPError` is
/// `HTTP` and `Error`.
fn words(name: &str) -> Vec<String> {
    let characters: Vec<char> = name.chars().collect();
    let mut words: Vec<String> = Vec::new();
    for (index, &character) in characters.iter().enumerate() {
        if character == '_' {
            words.push(String::new());
            continue;
        }
        let previous = index.checked_sub(1).map(|index| characters[index]);
        let next = characters.get(index + 1);
        let starts_word = character.is_uppercase()
            && previous.is_some_and(|previous| {
                previous.is_lowercase()
                    || previous.is_ascii_digit()
                    || (previous.is_uppercase() && next.is_some_and(|next| next.is_lowercase()))
            });
        match words.last_mut() {
            Some(word) if !starts_word => word.push(character),
            _ => words.push(character.to_string()),
        }
    }
    words.retain(|word| !word.is_empty());

    words
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_split_into_words_at_case_changes() {
        for (name, expected) in [
            ("OrderShipped", vec!["Order", "Shipped"]),
            ("HTTPError", vec!["HTTP", "Error"]),
            ("Step2Done", vec!["Step2", "Done"]),
            ("Welcome", vec!["Welcome"]),
            ("Password_Reset", vec!["Password", "Reset"]),
        ] {
            assert_eq!(words(name), expected, "{name}");
        }
    }

    #[test]
    fn placeholders_skip_escaped_braces_and_format_specs() {
        assert_eq!(placeholders("{{literal}} #{id} for {total:.2} }}"), vec!["id", "total"]);
        assert_eq!(placeholders("{} and {0}"), vec!["", "0"]);
    }

    #[test]
    fn invalid_mailables_have_actionable_errors() {
        for (input, message) in [
            ("struct Example(u64);", "named fields, or a unit struct"),
            ("enum Example { A }", "named fields, or a unit struct"),
            (
                "#[mail(layout = \"x\")] struct Example;",
                "expected `view`, `text`, or `subject`",
            ),
            (
                "#[mail(view = \"a\", view = \"b\")] struct Example;",
                "duplicate mail option",
            ),
            (
                "#[mail(subject = \"#{id}\")] struct Example { order: u64 }",
                "has no field `id`",
            ),
            ("#[mail(subject = \"#{}\")] struct Example { id: u64 }", "name a field"),
            ("struct Example { #[mail(from)] user: u64 }", "expected `to`, `cc`"),
            ("struct Example { #[mail(to, cc)] user: u64 }", "one mail option"),
        ] {
            let error = expand(syn::parse_str(input).unwrap()).unwrap_err();
            assert!(error.to_string().contains(message), "{input}: {error}");
        }
    }
}
