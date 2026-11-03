//! `create!` and `update!`: struct syntax for a model's create and update builders.

use proc_macro2::{Delimiter, Span, TokenStream, TokenTree};
use quote::{quote, quote_spanned};
use syn::ext::IdentExt;
use syn::parse::{ParseStream, Parser};
use syn::spanned::Spanned;
use syn::{Expr, Ident, Member, Path, Token};

/// Which macro a literal is in.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Write {
    Create,
    Update,
}

/// `Post { title: "Hello", ..input }`, `user.posts() { .. }`, or, in `update!`, `post { .. }`.
struct Literal {
    target: Target,
    fields: Vec<Field>,
    /// The `..input` that fills the columns before the fields set theirs.
    rest: Option<Expr>,
}

enum Target {
    /// A model type, whose `create` starts the builder.
    Model(Path),
    /// A relationship query, such as `user.posts()`, or the model that `update!` changes.
    Expr(Expr),
}

struct Field {
    ident: Ident,
    value: Value,
}

enum Value {
    Expr(Expr),
    /// `body`, for `body: body`.
    Shorthand,
    /// `views += 1`.
    Add(Expr),
    /// `views -= 1`.
    Subtract(Expr),
    /// `user: User { .. }`, a related model to create.
    Create(Box<Literal>),
    /// `posts: [Post { .. }, ..]`, related models to create.
    CreateMany(Vec<Literal>),
}

pub(crate) fn expand_create(input: TokenStream) -> syn::Result<TokenStream> {
    let tokens: Vec<TokenTree> = input.clone().into_iter().collect();
    if let [TokenTree::Group(group)] = tokens.as_slice()
        && group.delimiter() == Delimiter::Bracket
    {
        let creates = items(group.stream())
            .into_iter()
            .map(|item| literal(item, Write::Create).map(|literal| create(&literal, true)))
            .collect::<syn::Result<Vec<_>>>()?;
        if creates.is_empty() {
            return Err(syn::Error::new(
                group.span(),
                "list at least one create, such as `[Post { title: \"One\" }]`",
            ));
        }
        return Ok(quote!(::laravel::model::__create_many([#(#creates),*])));
    }

    Ok(create(&literal(input, Write::Create)?, true))
}

pub(crate) fn expand_update(input: TokenStream) -> syn::Result<TokenStream> {
    let literal = literal(input, Write::Update)?;
    let Target::Expr(model) = &literal.target else {
        unreachable!("`update!` parses its target as an expression")
    };
    // The values are read before `update` borrows the model mutably, so they can read the model...
    let mut values = Vec::new();
    let mut calls = Vec::new();
    if let Some(rest) = &literal.rest {
        let local = Ident::new("__laravel_fill", Span::mixed_site());
        values.push(quote!(let #local = #rest;));
        calls.push(quote!(.fill(#local)));
    }
    for (index, Field { ident, value }) in literal.fields.iter().enumerate() {
        let local = Ident::new(&format!("__laravel_{index}"), Span::mixed_site());
        let value = match value {
            Value::Expr(value) => quote!(#value),
            Value::Shorthand => quote!(#ident),
            Value::Add(amount) => quote!(::laravel::model::Increment(#amount)),
            Value::Subtract(amount) => quote!(::laravel::model::Decrement(#amount)),
            Value::Create(_) | Value::CreateMany(_) => unreachable!("`update!` parses no creates"),
        };
        values.push(quote!(let #local = #value;));
        calls.push(quote!(.#ident(#local)));
    }

    Ok(quote!({ #(#values)* #model.update() #(#calls)* }))
}

/// The builder calls of a create literal. `checked` adds the compile-time check for required
/// columns, which only applies to a model type without `..input`.
fn create(literal: &Literal, checked: bool) -> TokenStream {
    let start = match &literal.target {
        Target::Model(path) => quote_spanned!(path.span()=> #path::create()),
        Target::Expr(relation) => quote!(#relation.create()),
    };
    let fill = literal.rest.as_ref().map(|rest| quote!(.fill(#rest)));
    let setters = literal.fields.iter().map(|Field { ident, value }| match value {
        Value::Expr(value) => quote!(.#ident(#value)),
        Value::Shorthand => quote!(.#ident(#ident)),
        Value::Create(related) => {
            let related = create(related, false);
            quote!(.#ident(#related))
        }
        Value::CreateMany(related) => {
            let related = related.iter().map(|related| create(related, false));
            quote!(.#ident([#(#related),*]))
        }
        Value::Add(_) | Value::Subtract(_) => unreachable!("`create!` parses no arithmetic"),
    });
    let check = match &literal.target {
        Target::Model(path) if checked && literal.rest.is_none() && !names_self(path) => {
            let listed = literal.fields.iter().map(|field| field.ident.unraw().to_string());
            Some(quote_spanned! {path.span()=>
                const _: () = ::laravel::model::__require_columns(
                    <#path as ::laravel::model::Model>::META.name,
                    #path::__REQUIRED,
                    &[#(#listed),*],
                );
            })
        }
        _ => None,
    };

    quote!({ #check #start #fill #(#setters)* })
}

/// Whether `path` starts with `Self`, which a constant inside a function body can't name.
fn names_self(path: &Path) -> bool {
    path.segments.first().is_some_and(|segment| segment.ident == "Self")
}

/// The comma-separated items of a list, as token streams.
fn items(tokens: TokenStream) -> Vec<TokenStream> {
    let mut items = Vec::new();
    let mut item = Vec::new();
    for token in tokens {
        match &token {
            TokenTree::Punct(punct) if punct.as_char() == ',' => items.push(std::mem::take(&mut item)),
            _ => item.push(token),
        }
    }
    if !item.is_empty() {
        items.push(item);
    }

    items.into_iter().map(TokenStream::from_iter).collect()
}

/// A literal: a target, then the fields in braces.
fn literal(input: TokenStream, write: Write) -> syn::Result<Literal> {
    let mut tokens: Vec<TokenTree> = input.into_iter().collect();
    let span = tokens.first().map_or_else(Span::call_site, TokenTree::span);
    let expected = || {
        let message = match write {
            Write::Create => {
                "expected a model and its fields, such as `Post { title: \"Hello\" }`, or a relationship and its \
                 fields, such as `user.posts() { title: \"Hello\" }`"
            }
            Write::Update => "expected a model and the fields to change, such as `post { title: \"Hello\" }`",
        };
        syn::Error::new(span, message)
    };
    let fields = match tokens.pop() {
        Some(TokenTree::Group(group)) if group.delimiter() == Delimiter::Brace && !tokens.is_empty() => group,
        _ => return Err(expected()),
    };
    let target: TokenStream = tokens.into_iter().collect();
    let target = match write {
        Write::Create => match syn::parse2::<Path>(target.clone()) {
            Ok(path) => Target::Model(path),
            Err(_) => Target::Expr(postfix(syn::parse2(target)?)),
        },
        Write::Update => Target::Expr(postfix(syn::parse2(target)?)),
    };
    let (fields, rest) = (|input: ParseStream| parse_fields(input, write)).parse2(fields.stream())?;

    Ok(Literal { target, fields, rest })
}

/// `expr` in parentheses, unless a method call can follow it as it is.
fn postfix(expr: Expr) -> Expr {
    match expr {
        Expr::Path(_) | Expr::Field(_) | Expr::MethodCall(_) | Expr::Call(_) | Expr::Index(_) | Expr::Paren(_) => expr,
        expr => syn::parse_quote!((#expr)),
    }
}

fn parse_fields(input: ParseStream, write: Write) -> syn::Result<(Vec<Field>, Option<Expr>)> {
    let mut fields: Vec<Field> = Vec::new();
    let mut rest = None;
    while !input.is_empty() {
        if input.peek(Token![..]) {
            input.parse::<Token![..]>()?;
            rest = Some(input.parse()?);
            if !input.is_empty() {
                return Err(input.error("`..input` comes after the other fields"));
            }
            break;
        }

        let ident: Ident = input
            .parse()
            .map_err(|error| syn::Error::new(error.span(), "expected a field name, such as `title`"))?;
        let value = if input.peek(Token![+=]) || input.peek(Token![-=]) {
            arithmetic(input, write)?
        } else if input.peek(Token![:]) {
            input.parse::<Token![:]>()?;
            let value: Expr = input.parse()?;
            match write {
                Write::Create => related(value)?,
                Write::Update => Value::Expr(value),
            }
        } else {
            Value::Shorthand
        };
        if fields.iter().any(|field| field.ident == ident) {
            return Err(syn::Error::new(
                ident.span(),
                format!("`{}` is given twice", ident.unraw()),
            ));
        }
        fields.push(Field { ident, value });
        if !input.is_empty() {
            input.parse::<Token![,]>()?;
        }
    }

    Ok((fields, rest))
}

/// `+= amount` or `-= amount`, which only an update takes.
fn arithmetic(input: ParseStream, write: Write) -> syn::Result<Value> {
    let add = input.peek(Token![+=]);
    let operator = if add {
        input.parse::<Token![+=]>()?.span()
    } else {
        input.parse::<Token![-=]>()?.span()
    };
    if write == Write::Create {
        return Err(syn::Error::new(
            operator,
            "`+=` and `-=` only work in `update!`; give the column its value, such as `views: 1`",
        ));
    }
    let amount = input.parse()?;

    Ok(if add {
        Value::Add(amount)
    } else {
        Value::Subtract(amount)
    })
}

/// A create field's value: a struct literal or a list of them is a related model to create.
fn related(value: Expr) -> syn::Result<Value> {
    Ok(match value {
        Expr::Struct(literal) => Value::Create(Box::new(struct_literal(literal)?)),
        Expr::Array(array)
            if !array.elems.is_empty() && array.elems.iter().all(|element| matches!(element, Expr::Struct(_))) =>
        {
            let literals = array.elems.into_iter().map(|element| match element {
                Expr::Struct(literal) => struct_literal(literal),
                _ => unreachable!("every element is a struct literal"),
            });
            Value::CreateMany(literals.collect::<syn::Result<_>>()?)
        }
        value => Value::Expr(value),
    })
}

/// A nested `Post { .. }`, which syn parsed as a struct literal.
fn struct_literal(literal: syn::ExprStruct) -> syn::Result<Literal> {
    let mut fields = Vec::new();
    for field in literal.fields {
        let Member::Named(ident) = field.member else {
            return Err(syn::Error::new_spanned(
                field.member,
                "expected a field name, such as `title`",
            ));
        };
        let value = match field.colon_token {
            Some(_) => related(field.expr)?,
            None => Value::Shorthand,
        };
        fields.push(Field { ident, value });
    }

    Ok(Literal {
        target: Target::Model(literal.path),
        fields,
        rest: literal.rest.map(|rest| *rest),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_expand_to_builder_calls_with_the_fill_first() {
        let expanded = expand_create(quote!(Post {
            title: "Hello",
            body,
            ..input
        }))
        .unwrap();
        assert_eq!(
            expanded.to_string(),
            quote!({ Post::create().fill(input).title("Hello").body(body) }).to_string()
        );
    }

    #[test]
    fn updates_expand_to_builder_calls_with_arithmetic() {
        let expanded = expand_update(quote!(post { views += 1, likes -= 2, title, ..input })).unwrap();
        assert_eq!(
            expanded.to_string(),
            quote!({
                let __laravel_fill = input;
                let __laravel_0 = ::laravel::model::Increment(1);
                let __laravel_1 = ::laravel::model::Decrement(2);
                let __laravel_2 = title;
                post.update()
                    .fill(__laravel_fill)
                    .views(__laravel_0)
                    .likes(__laravel_1)
                    .title(__laravel_2)
            })
            .to_string()
        );
    }

    #[test]
    fn invalid_writes_have_actionable_errors() {
        for (write, input, message) in [
            (Write::Create, quote!(), "expected a model and its fields"),
            (Write::Create, quote!(Post), "expected a model and its fields"),
            (
                Write::Create,
                quote!({ title: "Hello" }),
                "expected a model and its fields",
            ),
            (Write::Create, quote!([]), "list at least one create"),
            (
                Write::Create,
                quote!(Post { ..input, title: "Hello" }),
                "`..input` comes after the other fields",
            ),
            (Write::Create, quote!(Post { views += 1 }), "only work in `update!`"),
            (
                Write::Create,
                quote!(Post { title: "a", title: "b" }),
                "`title` is given twice",
            ),
            (Write::Create, quote!(Post { 0: "a" }), "expected a field name"),
            (
                Write::Create,
                quote!(Post { user: User { 0: "a" } }),
                "expected a field name",
            ),
            (Write::Create, quote!(Post { title "a" }), "expected `,`"),
            (Write::Update, quote!(post), "expected a model and the fields to change"),
            (
                Write::Update,
                quote!(post { views += 1, views: 2 }),
                "`views` is given twice",
            ),
        ] {
            let error = match write {
                Write::Create => expand_create(input.clone()),
                Write::Update => expand_update(input.clone()),
            }
            .err()
            .unwrap_or_else(|| panic!("{input} expands"))
            .to_string();
            assert!(error.contains(message), "{input}: {error}");
        }
    }
}
