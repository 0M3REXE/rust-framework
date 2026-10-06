use proc_macro2::TokenStream;
use quote::quote;
use syn::{Attribute, Data, DeriveInput, Expr, Fields, LitInt, LitStr, Token, Type};

#[derive(Default)]
struct Names {
    rename: Option<String>,
    rename_all: Option<String>,
    aliases: Vec<String>,
    skip: bool,
}

pub(crate) fn expand(mut input: DeriveInput) -> syn::Result<TokenStream> {
    if let Some(attr) = input.attrs.iter().find(|attr| attr.path().is_ident("validate")) {
        return Err(syn::Error::new_spanned(attr, "validation rules belong on input fields"));
    }
    let container = names(&input.attrs)?;
    let Data::Struct(data) = &input.data else {
        return Err(syn::Error::new_spanned(
            &input,
            "Validate requires a struct with named fields",
        ));
    };
    let Fields::Named(fields) = &data.fields else {
        return Err(syn::Error::new_spanned(
            &input,
            "Validate requires a struct with named fields",
        ));
    };
    let mut declarations = Vec::new();
    for field in &fields.named {
        let names_field = names(&field.attrs)?;
        let (nullable, ty) = inner(&field.ty);
        let mut parsed = ParsedRules::default();
        for attr in field.attrs.iter().filter(|attr| attr.path().is_ident("validate")) {
            if matches!(&attr.meta, syn::Meta::Path(_)) {
                let entry = if list_item(ty).is_some() {
                    Entry::Each(None)
                } else {
                    Entry::Nested
                };
                parsed.extend([entry])?;
            } else {
                parsed
                    .extend(attr.parse_args_with(syn::punctuated::Punctuated::<Entry, Token![,]>::parse_terminated)?)?;
            }
        }
        let has_rules = !parsed.rules.is_empty()
            || parsed.each.is_some()
            || parsed.nested
            || parsed.label.is_some()
            || !parsed.messages.is_empty();
        if names_field.skip {
            if has_rules {
                return Err(syn::Error::new_spanned(
                    field,
                    "a skipped input field cannot have validation rules",
                ));
            }
            continue;
        }
        let ident = field.ident.as_ref().expect("named field");
        let original = ident.to_string().trim_start_matches("r#").to_owned();
        let field_name = match names_field.rename {
            Some(name) => name,
            None => rename(&original, container.rename_all.as_deref())?,
        };
        if field_name.contains('.') || names_field.aliases.iter().any(|alias| alias.contains('.')) {
            return Err(syn::Error::new_spanned(
                field,
                "literal dotted input names are not supported by Validate",
            ));
        }
        parsed.infer_string(ty);
        if parsed.nested && parsed.each.is_some() {
            return Err(syn::Error::new_spanned(
                field,
                "use nested for an object or each for a list, not both",
            ));
        }
        let nested = if parsed.nested {
            add_bound(ty, &input.ident, &mut input.generics);
            quote!(.nested::<#ty>(#field_name))
        } else {
            quote!()
        };
        let each = if let Some(entries) = parsed.each.take() {
            let item = list_item(ty).ok_or_else(|| syn::Error::new_spanned(field, "each requires a Vec field"))?;
            let (nullable_item, item) = inner(item);
            let each = match entries {
                None => {
                    add_bound(item, &input.ident, &mut input.generics);
                    quote!(.each::<#item>(#field_name))
                }
                Some(entries) => {
                    let mut entries = ParsedRules::default().with_entries(entries)?;
                    if entries.each.is_some() || entries.nested {
                        return Err(syn::Error::new_spanned(
                            field,
                            "use a validated item struct for nested each rules",
                        ));
                    }
                    entries.infer_string(item);
                    let presentation = entries.presentation(&field_name, true);
                    let rules = entries.rules;
                    quote!(.each_value(#field_name, [#(#rules),*]) #presentation)
                }
            };
            let nullable_item = nullable_item.then(|| quote!(.nullable_items(#field_name)));
            quote!(#each #nullable_item)
        } else {
            quote!()
        };
        let presentation = parsed.presentation(&field_name, false);
        let rules = parsed.rules;
        let nullable = nullable.then(|| quote!(.nullable(#field_name)));
        let aliases = names_field
            .aliases
            .iter()
            .map(|alias| quote!(.alias(#field_name, #alias)));
        declarations.push(quote! {
            .field(#field_name, [#(#rules),*]) #nullable #(#aliases)* #nested #each #presentation
        });
    }
    let name = &input.ident;
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
    Ok(quote! {
        impl #impl_generics ::laravel::validation::Validate for #name #ty_generics #where_clause {
            fn rules() -> ::laravel::validation::Rules {
                ::laravel::validation::Rules::new() #(#declarations)*
            }
        }
    })
}

enum Entry {
    Bail,
    Required,
    String,
    MaxLength(usize),
    MinItems(usize),
    MaxItems(usize),
    Distinct,
    Confirmed,
    Nested,
    Conditional(syn::Ident, LitStr, Expr),
    RequiredWith(Vec<LitStr>),
    Custom(Expr),
    Each(Option<Vec<Entry>>),
    Label(LitStr),
    Messages(Vec<MessageEntry>),
}

impl syn::parse::Parse for Entry {
    fn parse(input: syn::parse::ParseStream<'_>) -> syn::Result<Self> {
        let lookahead = input.fork();
        if let Ok(ident) = lookahead.parse::<syn::Ident>() {
            let bare = lookahead.is_empty() || lookahead.peek(Token![,]);
            match ident.to_string().as_str() {
                "bail" | "required" | "string" | "distinct" | "confirmed" | "nested" if bare => {
                    let _: syn::Ident = input.parse()?;
                    return Ok(match ident.to_string().as_str() {
                        "bail" => Self::Bail,
                        "required" => Self::Required,
                        "string" => Self::String,
                        "distinct" => Self::Distinct,
                        "confirmed" => Self::Confirmed,
                        _ => Self::Nested,
                    });
                }
                "max_length" | "min_items" | "max_items" if lookahead.peek(Token![=]) => {
                    let _: syn::Ident = input.parse()?;
                    let _: Token![=] = input.parse()?;
                    let count: LitInt = input.parse()?;
                    let count = count.base10_parse()?;
                    return Ok(match ident.to_string().as_str() {
                        "max_length" => Self::MaxLength(count),
                        "min_items" => Self::MinItems(count),
                        _ => Self::MaxItems(count),
                    });
                }
                "required_if" | "prohibited_if" if lookahead.peek(syn::token::Paren) => {
                    let ident: syn::Ident = input.parse()?;
                    let content;
                    syn::parenthesized!(content in input);
                    let other: LitStr = content.parse()?;
                    let _: Token![,] = content.parse()?;
                    let value: Expr = content.parse()?;
                    if content.peek(Token![,]) {
                        let _: Token![,] = content.parse()?;
                    }
                    if !content.is_empty() {
                        return Err(content.error("expected one comparison value"));
                    }
                    return Ok(Self::Conditional(ident, other, value));
                }
                "required_with" if lookahead.peek(syn::token::Paren) => {
                    let _: syn::Ident = input.parse()?;
                    let content;
                    syn::parenthesized!(content in input);
                    let others = content.parse_terminated(|input| input.parse::<LitStr>(), Token![,])?;
                    if others.is_empty() {
                        return Err(content.error("required_with needs at least one field"));
                    }
                    return Ok(Self::RequiredWith(others.into_iter().collect()));
                }
                "label" if lookahead.peek(Token![=]) => {
                    let _: syn::Ident = input.parse()?;
                    let _: Token![=] = input.parse()?;
                    return Ok(Self::Label(input.parse()?));
                }
                "messages" if lookahead.peek(syn::token::Paren) => {
                    let _: syn::Ident = input.parse()?;
                    let content;
                    syn::parenthesized!(content in input);
                    let messages = content.parse_terminated(MessageEntry::parse, Token![,])?;
                    return Ok(Self::Messages(messages.into_iter().collect()));
                }
                "each" if bare || lookahead.peek(syn::token::Paren) => {
                    let _: syn::Ident = input.parse()?;
                    if bare {
                        return Ok(Self::Each(None));
                    }
                    let content;
                    syn::parenthesized!(content in input);
                    let entries = content.parse_terminated(Entry::parse, Token![,])?;
                    return Ok(Self::Each(Some(entries.into_iter().collect())));
                }
                _ => {}
            }
        }
        let expression: Expr = input.parse()?;
        if matches!(expression, Expr::Assign(_)) {
            return Err(syn::Error::new_spanned(
                expression,
                "custom rules must be Rust expressions, such as Slug::new()",
            ));
        }
        Ok(Self::Custom(expression))
    }
}

struct MessageEntry {
    rule: syn::Ident,
    text: LitStr,
}

impl syn::parse::Parse for MessageEntry {
    fn parse(input: syn::parse::ParseStream<'_>) -> syn::Result<Self> {
        let rule: syn::Ident = input.parse()?;
        if !matches!(
            rule.to_string().as_str(),
            "required"
                | "string"
                | "max_length"
                | "min_items"
                | "max_items"
                | "distinct"
                | "required_if"
                | "required_with"
                | "prohibited_if"
                | "confirmed"
                | "array"
                | "integer"
                | "between"
                | "numeric"
                | "finite"
                | "boolean"
                | "character"
                | "prohibited"
                | "selected"
                | "invalid"
        ) {
            return Err(syn::Error::new_spanned(rule, "unknown built-in validation message"));
        }
        let _: Token![=] = input.parse()?;
        Ok(Self {
            rule,
            text: input.parse()?,
        })
    }
}

#[derive(Default)]
struct ParsedRules {
    rules: Vec<TokenStream>,
    bail: bool,
    required: bool,
    required_position: usize,
    string: bool,
    max_length: bool,
    min_items: bool,
    max_items: bool,
    distinct: bool,
    confirmed: bool,
    nested: bool,
    each: Option<Option<Vec<Entry>>>,
    label: Option<LitStr>,
    messages: Vec<MessageEntry>,
}

impl ParsedRules {
    fn presentation(&self, name: &str, item: bool) -> TokenStream {
        let label_method = if item { quote!(item_label) } else { quote!(label) };
        let message_method = if item { quote!(item_message) } else { quote!(message) };
        let label = self.label.as_ref().map(|label| quote!(.#label_method(#name, #label)));
        let messages = self.messages.iter().map(|message| {
            let rule = message.rule.to_string();
            let text = &message.text;
            quote!(.#message_method(#name, #rule, #text))
        });
        quote!(#label #(#messages)*)
    }

    fn with_entries(mut self, entries: impl IntoIterator<Item = Entry>) -> syn::Result<Self> {
        self.extend(entries)?;
        Ok(self)
    }

    fn extend(&mut self, entries: impl IntoIterator<Item = Entry>) -> syn::Result<()> {
        for entry in entries {
            match entry {
                Entry::Bail => {
                    unique(&mut self.bail, "bail")?;
                    self.rules.push(quote!(::laravel::validation::Rule::Bail));
                }
                Entry::Required => {
                    unique(&mut self.required, "required")?;
                    self.required_position = self.rules.len() + 1;
                    self.rules.push(quote!(::laravel::validation::Rule::Required));
                }
                Entry::String => {
                    unique(&mut self.string, "string")?;
                    self.rules.push(quote!(::laravel::validation::Rule::String));
                }
                Entry::MaxLength(max) => {
                    unique(&mut self.max_length, "max_length")?;
                    self.rules.push(quote!(::laravel::validation::Rule::MaxLength(#max)));
                }
                Entry::MinItems(min) => {
                    unique(&mut self.min_items, "min_items")?;
                    self.rules.push(quote!(::laravel::validation::Rule::MinItems(#min)));
                }
                Entry::MaxItems(max) => {
                    unique(&mut self.max_items, "max_items")?;
                    self.rules.push(quote!(::laravel::validation::Rule::MaxItems(#max)));
                }
                Entry::Distinct => {
                    unique(&mut self.distinct, "distinct")?;
                    self.rules.push(quote!(::laravel::validation::Rule::Distinct));
                }
                Entry::Confirmed => {
                    unique(&mut self.confirmed, "confirmed")?;
                    self.rules.push(quote!(::laravel::validation::Rule::Confirmed));
                }
                Entry::Nested => unique(&mut self.nested, "nested")?,
                Entry::Conditional(rule, other, value) => {
                    check_reference(&other)?;
                    self.rules
                        .push(quote!(::laravel::validation::Rule::#rule(#other, #value)));
                    if rule == "required_if" {
                        self.required_position = self.rules.len();
                    }
                }
                Entry::RequiredWith(others) => {
                    for other in &others {
                        check_reference(other)?;
                    }
                    self.rules
                        .push(quote!(::laravel::validation::Rule::required_with([#(#others),*])));
                    self.required_position = self.rules.len();
                }
                Entry::Custom(expression) => self
                    .rules
                    .push(quote!(::laravel::validation::Rule::custom(#expression))),
                Entry::Label(label) => {
                    if self.label.is_some() {
                        return Err(syn::Error::new_spanned(label, "duplicate validation label"));
                    }
                    self.label = Some(label);
                }
                Entry::Messages(messages) => {
                    for message in messages {
                        if self.messages.iter().any(|existing| existing.rule == message.rule) {
                            return Err(syn::Error::new_spanned(message.rule, "duplicate validation message"));
                        }
                        self.messages.push(message);
                    }
                }
                Entry::Each(entries) => {
                    if self.each.is_some() {
                        return Err(syn::Error::new(proc_macro2::Span::call_site(), "duplicate each rule"));
                    }
                    self.each = Some(entries);
                }
            }
        }
        Ok(())
    }

    fn infer_string(&mut self, ty: &Type) {
        if matches!(ty, Type::Path(path) if path.path.segments.last().is_some_and(|segment| segment.ident == "String"))
            && !self.string
        {
            self.rules
                .insert(self.required_position, quote!(::laravel::validation::Rule::String));
        }
    }
}

fn unique(seen: &mut bool, name: &str) -> syn::Result<()> {
    if *seen {
        return Err(syn::Error::new(
            proc_macro2::Span::call_site(),
            format!("duplicate {name} rule"),
        ));
    }
    *seen = true;
    Ok(())
}

fn check_reference(name: &LitStr) -> syn::Result<()> {
    let value = name.value();
    if value
        .split('.')
        .any(|segment| segment.is_empty() || segment.contains('*'))
    {
        return Err(syn::Error::new_spanned(
            name,
            "use a concrete input path relative to the current object",
        ));
    }
    Ok(())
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

fn list_item(ty: &Type) -> Option<&Type> {
    if let Type::Path(path) = ty
        && let Some(segment) = path.path.segments.last()
        && segment.ident == "Vec"
        && let syn::PathArguments::AngleBracketed(arguments) = &segment.arguments
        && let Some(syn::GenericArgument::Type(ty)) = arguments.args.first()
    {
        return Some(ty);
    }
    None
}

fn inner(ty: &Type) -> (bool, &Type) {
    if let Type::Path(path) = ty
        && let Some(segment) = path.path.segments.last()
        && segment.ident == "Option"
        && let syn::PathArguments::AngleBracketed(arguments) = &segment.arguments
        && let Some(syn::GenericArgument::Type(ty)) = arguments.args.first()
    {
        return (true, ty);
    }
    (false, ty)
}

fn names(attrs: &[Attribute]) -> syn::Result<Names> {
    let mut names = Names::default();
    for attr in attrs.iter().filter(|attr| attr.path().is_ident("serde")) {
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("rename") || meta.path.is_ident("rename_all") {
                let mut value = None;
                if meta.input.peek(Token![=]) {
                    value = Some(meta.value()?.parse::<LitStr>()?.value());
                } else {
                    meta.parse_nested_meta(|meta| {
                        let text = meta.value()?.parse::<LitStr>()?.value();
                        if meta.path.is_ident("deserialize") {
                            value = Some(text);
                        }
                        Ok(())
                    })?;
                }
                if meta.path.is_ident("rename") {
                    names.rename = value;
                } else {
                    names.rename_all = value;
                }
            } else if meta.path.is_ident("alias") {
                names.aliases.push(meta.value()?.parse::<LitStr>()?.value());
            } else if meta.path.is_ident("skip") || meta.path.is_ident("skip_deserializing") {
                names.skip = true;
            } else if ["flatten", "deserialize_with", "with", "from", "try_from", "transparent"]
                .iter()
                .any(|name| meta.path.is_ident(name))
            {
                return Err(meta.error(
                    "Validate cannot infer input rules for this serde transformation; implement Validate manually",
                ));
            } else if meta.input.peek(Token![=]) {
                let _: Expr = meta.value()?.parse()?;
            } else if meta.input.peek(syn::token::Paren) {
                // Serde's bound syntax doesn't change the submitted field names.
                meta.parse_nested_meta(|meta| {
                    let _: Expr = meta.value()?.parse()?;
                    Ok(())
                })?;
            }
            Ok(())
        })?;
    }
    Ok(names)
}

fn rename(name: &str, case: Option<&str>) -> syn::Result<String> {
    let pascal = || {
        name.split('_')
            .map(|part| {
                let mut chars = part.chars();
                chars
                    .next()
                    .map(|first| first.to_ascii_uppercase().to_string() + chars.as_str())
                    .unwrap_or_default()
            })
            .collect::<String>()
    };
    Ok(match case {
        None | Some("snake_case") | Some("lowercase") => name.to_owned(),
        Some("UPPERCASE") => name.to_ascii_uppercase(),
        Some("PascalCase") => pascal(),
        Some("camelCase") => {
            let value = pascal();
            let mut chars = value.chars();
            chars
                .next()
                .map(|first| first.to_ascii_lowercase().to_string() + chars.as_str())
                .unwrap_or_default()
        }
        Some("SCREAMING_SNAKE_CASE") => name.to_ascii_uppercase(),
        Some("kebab-case") => name.replace('_', "-"),
        Some("SCREAMING-KEBAB-CASE") => name.to_ascii_uppercase().replace('_', "-"),
        Some(_) => {
            return Err(syn::Error::new(
                proc_macro2::Span::call_site(),
                "unsupported serde rename_all convention",
            ));
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_rules_it_cannot_apply_reliably() {
        for input in [
            quote!(struct Input { #[validate(bail, bail)] name: String }),
            quote!(struct Input { #[validate(each(bail, bail))] names: Vec<String> }),
            quote!(struct Input { #[validate(messages(bail = "No."))] name: String }),
            quote!(
                struct Input {
                    #[validate(label = "a", label = "b")]
                    name: String,
                }
            ),
            quote!(
                struct Input {
                    #[validate(messages(required = "a", required = "b"))]
                    name: String,
                }
            ),
            quote!(
                struct Input {
                    #[validate(messages(unknown = "a"))]
                    name: String,
                }
            ),
            quote!(
                struct Input {
                    #[validate(messages(required = 3))]
                    name: String,
                }
            ),
            quote!(
                struct Input {
                    #[validate(label = "a")]
                    #[validate(label = "b")]
                    name: String,
                }
            ),
            quote!(
                struct Input {
                    #[validate(messages(required = "a"))]
                    #[validate(messages(required = "b"))]
                    name: String,
                }
            ),
            quote!(
                struct Input {
                    #[validate(each(messages(typo = "a")))]
                    tags: Vec<String>,
                }
            ),
            quote!(
                struct Input {
                    #[validate(each(label = "a", label = "b"))]
                    tags: Vec<String>,
                }
            ),
            quote!(
                struct Input {
                    #[serde(skip)]
                    #[validate(label = "a")]
                    name: String,
                }
            ),
            quote!(
                enum Input {
                    One,
                }
            ),
            quote!(
                struct Input(String);
            ),
            quote!(
                struct Input {
                    #[validate(email = 3)]
                    email: String,
                }
            ),
            quote!(
                struct Input {
                    #[validate(required, required)]
                    name: String,
                }
            ),
            quote!(
                struct Input {
                    #[validate(max_length = -1)]
                    name: String,
                }
            ),
            quote!(
                struct Input {
                    #[validate(each)]
                    value: String,
                }
            ),
            quote!(
                struct Input {
                    #[validate(each, each)]
                    values: Vec<Item>,
                }
            ),
            quote!(
                struct Input {
                    #[validate(each(required, required))]
                    values: Vec<String>,
                }
            ),
            quote!(
                struct Input {
                    #[validate(each(each))]
                    values: Vec<Vec<String>>,
                }
            ),
            quote!(
                struct Input {
                    #[serde(skip)]
                    #[validate(each)]
                    values: Vec<Item>,
                }
            ),
            quote!(
                struct Input {
                    #[validate(nested, each)]
                    values: Vec<Item>,
                }
            ),
            quote!(
                struct Input {
                    #[validate(nested, nested)]
                    value: Item,
                }
            ),
            quote!(
                struct Input {
                    #[validate]
                    #[validate]
                    value: Item,
                }
            ),
            quote!(
                struct Input {
                    #[validate]
                    #[validate(nested)]
                    value: Item,
                }
            ),
            quote!(
                struct Input {
                    #[validate]
                    #[validate(each)]
                    values: Vec<Item>,
                }
            ),
            quote!(
                struct Input {
                    #[serde(skip)]
                    #[validate]
                    value: Item,
                }
            ),
            quote!(
                struct Input {
                    #[validate(each(nested))]
                    values: Vec<Item>,
                }
            ),
            quote!(
                struct Input {
                    #[validate(required_if("mode"))]
                    value: Option<String>,
                }
            ),
            quote!(
                struct Input {
                    #[validate(required_if("mode", "a", "b"))]
                    value: Option<String>,
                }
            ),
            quote!(
                struct Input {
                    #[validate(required_with())]
                    value: Option<String>,
                }
            ),
            quote!(
                struct Input {
                    #[validate(required_with("items.*.name"))]
                    value: Option<String>,
                }
            ),
            quote!(
                struct Input {
                    #[validate(min_items = -1)]
                    values: Vec<String>,
                }
            ),
            quote!(
                struct Input {
                    #[validate(distinct, distinct)]
                    values: Vec<String>,
                }
            ),
            quote!(
                struct Input {
                    #[serde(skip)]
                    #[validate(nested)]
                    value: Item,
                }
            ),
            quote!(
                struct Input {
                    #[serde(flatten)]
                    fields: Fields,
                }
            ),
            quote!(
                struct Input {
                    #[serde(deserialize_with = "custom")]
                    name: String,
                }
            ),
            quote!(
                struct Input {
                    #[serde(skip)]
                    #[validate(required)]
                    name: String,
                }
            ),
        ] {
            assert!(expand(syn::parse2(input).unwrap()).is_err());
        }
    }
}
