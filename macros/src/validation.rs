use proc_macro2::{Span, TokenStream};
use quote::{quote, quote_spanned};
use syn::ext::IdentExt;
use syn::parse::{Parse, ParseStream};
use syn::spanned::Spanned;
use syn::{Attribute, Data, DeriveInput, Expr, Fields, LitInt, LitStr, Token, Type};

use crate::syntax::{is_named, option_inner};

#[derive(Default)]
struct Names {
    rename: Option<String>,
    rename_all: Option<LitStr>,
    aliases: Vec<String>,
    skip: bool,
}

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
        let (nullable, ty) = optional(&field.ty);
        let item = list_item(ty).map(optional);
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
        let has_rules = !parsed.rules.is_empty()
            || parsed.children.is_some()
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
            && list_item(option_inner(ty).unwrap_or(ty)).is_some()
        {
            return Err(syn::Error::new_spanned(
                field,
                format!("`{lookup}` checks one value; check each item of a list with `each({lookup}(..))`"),
            ));
        }
        let presentation = parsed.presentation(&field_name, Scope::Field);
        let rules = parsed.rule_list(ty);
        let nullable = nullable.then(|| quote!(.nullable(#field_name)));
        let aliases = names_field
            .aliases
            .iter()
            .map(|alias| quote!(.alias(#field_name, #alias)));
        let field_rules = quote!(rules.field(#field_name, #rules) #nullable #(#aliases)*);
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

/// The struct's own `#[validate(...)]` settings.
struct Settings {
    /// The `form() -> &'static str` override, from `form = "login"`.
    form: Option<TokenStream>,
    /// Who may submit the input, so the derive implements `ValidatesRequest`.
    authorize: Option<Authorize>,
}

/// Who may submit the input.
enum Authorize {
    /// `public`: anyone.
    Public,
    /// `authorize(PostPolicy::update, route("post"))`: the users the policy method allows, given
    /// the records that the route parameters name.
    Policy { ability: syn::Path, models: Vec<LitStr> },
}

impl Parse for Authorize {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let ability = input.parse()?;
        let mut models = Vec::new();
        while !input.is_empty() {
            input.parse::<Token![,]>()?;
            if input.is_empty() {
                break;
            }
            let source = input.call(syn::Ident::parse_any)?;
            if source != "route" {
                return Err(syn::Error::new_spanned(
                    source,
                    "a policy method's arguments are records that route parameters name, such as `route(\"post\")`",
                ));
            }
            let parameter;
            syn::parenthesized!(parameter in input);
            models.push(parameter.parse()?);
            if !parameter.is_empty() {
                return Err(parameter.error("`route` takes one parameter's name"));
            }
        }

        Ok(Self::Policy { ability, models })
    }
}

impl Authorize {
    /// The `ValidatesRequest` impl that authorizes the input's submitter.
    fn implementation(&self, input: &DeriveInput) -> TokenStream {
        let name = &input.ident;
        let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
        let body = match self {
            Self::Public => quote!(::core::future::ready(::core::result::Result::Ok(true))),
            Self::Policy { ability, models } => {
                let bindings: Vec<_> = (0..models.len())
                    .map(|index| quote::format_ident!("__laravel_model_{index}"))
                    .collect();
                let arguments = match bindings.as_slice() {
                    [] => quote!(()),
                    [model] => quote!(&#model),
                    models => quote!((#(&#models),*)),
                };
                quote! {
                    async move {
                        #(let #bindings = request.model(#models).await?;)*
                        request.authorize(#ability, #arguments).await?;
                        ::core::result::Result::Ok(true)
                    }
                }
            }
        };
        quote! {
            impl #impl_generics ::laravel::validation::ValidatesRequest for #name #ty_generics #where_clause {
                fn authorize(
                    request: &::laravel::http::Request,
                ) -> impl ::core::future::Future<Output = ::laravel::Result<bool>> + ::core::marker::Send {
                    let _ = request;
                    #body
                }
            }
        }
    }
}

fn settings(attrs: &[Attribute]) -> syn::Result<Settings> {
    let mut form = None;
    let mut authorize = None;
    for attr in attrs.iter().filter(|attr| attr.path().is_ident("validate")) {
        let rules_error = || syn::Error::new_spanned(attr, "validation rules belong on input fields");
        let syn::Meta::List(list) = &attr.meta else {
            return Err(rules_error());
        };
        list.parse_nested_meta(|meta| {
            if meta.path.is_ident("public") || meta.path.is_ident("authorize") {
                if authorize.is_some() {
                    return Err(meta.error("the input already says who may submit it"));
                }
                authorize = Some(if meta.path.is_ident("public") {
                    Authorize::Public
                } else {
                    let arguments;
                    syn::parenthesized!(arguments in meta.input);
                    arguments.parse()?
                });
                return Ok(());
            }
            if !meta.path.is_ident("form") {
                return Err(rules_error());
            }
            if form.is_some() {
                return Err(meta.error("the form is already named"));
            }
            let name = meta.value()?.parse::<LitStr>()?;
            if name.value().is_empty() {
                return Err(syn::Error::new_spanned(name, "the form needs a name"));
            }
            form = Some(name);
            Ok(())
        })?;
    }
    let form = form.map(|form| {
        quote! {
            fn form() -> &'static str {
                #form
            }
        }
    });
    Ok(Settings { form, authorize })
}

/// Whether rules check a field or each item of a list field.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    Field,
    Item,
}

/// The value that rules check.
#[derive(Clone, Copy)]
struct Target<'a> {
    scope: Scope,
    field: &'a syn::Field,
    /// The checked value's type, without `Option`.
    ty: &'a Type,
}

impl Target<'_> {
    /// The column a database rule checks unless it names one: the field's Rust name.
    fn column(self) -> syn::Result<String> {
        let ident = self.field.ident.as_ref().expect("named field");
        let column = ident.to_string().trim_start_matches("r#").to_owned();
        check_identifier(&LitStr::new(&column, ident.span())).map_err(|_| {
            syn::Error::new(
                ident.span(),
                format!("`{column}` isn't a column name; name the column, as in `unique(\"table\", \"column\")`"),
            )
        })?;
        Ok(column)
    }
}

/// What validates a field's children.
enum Children {
    /// `nested`: the field's type validates it as an object.
    Nested,
    /// `each`: the item type validates each item of the list.
    Each,
    /// `each(rule, ...)`: these rules validate each item of the list.
    Values(Vec<Entry>),
}

enum Entry {
    Builtin(syn::Ident, TokenStream, bool),
    Custom(Expr),
    NamedCustom(syn::Ident, Expr),
    Children(Span, Children),
    Label(LitStr),
    Messages(Vec<MessageEntry>),
}

impl Entry {
    /// Parse comma-separated entries whose rules check `target`.
    fn parse_list(input: ParseStream<'_>, target: Target<'_>) -> syn::Result<Vec<Self>> {
        let mut entries = Vec::new();
        while !input.is_empty() {
            entries.push(Self::parse(input, target)?);
            if input.is_empty() {
                break;
            }
            input.parse::<Token![,]>()?;
        }
        Ok(entries)
    }

    fn parse(input: ParseStream<'_>, target: Target<'_>) -> syn::Result<Self> {
        let lookahead = input.fork();
        if let Ok(ident) = lookahead.call(syn::Ident::parse_any)
            && !lookahead.peek(Token![::])
        {
            let ident = ident.unraw();
            let name = ident.to_string();
            if let Some((kind, implicit)) = builtin(&name) {
                input.call(syn::Ident::parse_any)?;
                let tokens = kind.parse(&ident, input, target)?;
                return Ok(Self::Builtin(ident, tokens, implicit));
            }
            if let Some(entry) = Self::parse_setting(&ident, input, target)? {
                return Ok(entry);
            }
            if lookahead.peek(Token![=]) && !lookahead.peek(Token![==]) {
                if DECODING_MESSAGES.contains(&name.as_str())
                    || ["form", "public", "authorize"].contains(&name.as_str())
                {
                    return Err(syn::Error::new_spanned(
                        ident,
                        format!("`{name}` is reserved and cannot name a custom validation rule"),
                    ));
                }
                input.call(syn::Ident::parse_any)?;
                input.parse::<Token![=]>()?;
                return Ok(Self::NamedCustom(ident, input.parse()?));
            }
            if let Some(alternative) = rule_alternative(&name)
                && (name == "in" || !lookahead.peek(syn::token::Paren))
            {
                return Err(syn::Error::new(
                    ident.span(),
                    format!("unknown validation rule `{name}`; {alternative}"),
                ));
            }
        }
        let expression: Expr = input.parse()?;
        if let Some(name) = unknown_rule_name(&expression) {
            return Err(unknown_rule(name));
        }
        if let Expr::Assign(assign) = &expression {
            return Err(match unknown_rule_name(&assign.left) {
                Some(name) => unknown_rule(name),
                None => syn::Error::new_spanned(
                    expression,
                    "custom rules must be Rust expressions, such as `Slug::new()`",
                ),
            });
        }
        Ok(Self::Custom(expression))
    }

    fn parse_setting(ident: &syn::Ident, input: ParseStream<'_>, target: Target<'_>) -> syn::Result<Option<Self>> {
        let usage = |message: &str| syn::Error::new(ident.span(), message);
        let bare = |input: ParseStream<'_>| input.is_empty() || input.peek(Token![,]);
        let entry = match ident.to_string().as_str() {
            "nested" | "each" if target.scope == Scope::Item => {
                return Err(syn::Error::new_spanned(
                    target.field,
                    "use a validated item struct for nested `each` rules",
                ));
            }
            "nested" => {
                input.call(syn::Ident::parse_any)?;
                if !bare(input) {
                    return Err(usage("`nested` takes no arguments"));
                }
                Self::Children(ident.span(), Children::Nested)
            }
            "each" => {
                input.call(syn::Ident::parse_any)?;
                if !bare(input) && !input.peek(syn::token::Paren) {
                    return Err(usage("expected `each` or `each(rule, ...)`"));
                }
                let item = list_item(target.ty)
                    .ok_or_else(|| syn::Error::new_spanned(target.field, "`each` requires a `Vec` field"))?;
                if bare(input) {
                    return Ok(Some(Self::Children(ident.span(), Children::Each)));
                }
                let content;
                syn::parenthesized!(content in input);
                let items = Target {
                    scope: Scope::Item,
                    ty: optional(item).1,
                    ..target
                };
                Self::Children(ident.span(), Children::Values(Self::parse_list(&content, items)?))
            }
            "label" => {
                input.call(syn::Ident::parse_any)?;
                let expected = "expected `label = \"...\"`";
                input.parse::<Token![=]>().map_err(|_| usage(expected))?;
                Self::Label(
                    input
                        .parse()
                        .map_err(|error: syn::Error| syn::Error::new(error.span(), expected))?,
                )
            }
            "messages" => {
                input.call(syn::Ident::parse_any)?;
                if !input.peek(syn::token::Paren) {
                    return Err(usage("expected `messages(rule = \"...\", ...)`"));
                }
                let content;
                syn::parenthesized!(content in input);
                let messages = content.parse_terminated(MessageEntry::parse, Token![,])?;
                Self::Messages(messages.into_iter().collect())
            }
            _ => return Ok(None),
        };
        Ok(Some(entry))
    }
}

fn unknown_rule_name(expression: &Expr) -> Option<&syn::Ident> {
    let Expr::Path(path) = expression else {
        return None;
    };
    let ident = path.path.get_ident()?;
    (path.qself.is_none() && ident.to_string().starts_with(|c: char| c.is_ascii_lowercase())).then_some(ident)
}

fn unknown_rule(ident: &syn::Ident) -> syn::Error {
    let name = ident.to_string();
    let help = match closest(&name, BUILTINS.iter().map(|(name, ..)| *name).chain(SETTINGS)) {
        Some(candidate) => format!("did you mean `{candidate}`?"),
        None => "custom rules are types or expressions, such as `Slug` or `Slug::new()`".to_owned(),
    };
    syn::Error::new(ident.span(), format!("unknown validation rule `{name}`; {help}"))
}

fn rule_alternative(name: &str) -> Option<&'static str> {
    Some(match name {
        "min" => "use `min_length`, `min_items` or `min_value`",
        "max" => "use `max_length`, `max_items` or `max_value`",
        "in" => "use `one_of`",
        "not_in" => "use `not_one_of`",
        "nullable" => "declare the field as `Option<T>`",
        "integer" | "numeric" => "declare the field with a numeric type, such as `u32` or `f64`",
        "boolean" => "declare the field as `bool`",
        "array" => "declare the field as a `Vec` or map",
        _ => return None,
    })
}

fn closest<'a>(name: &str, candidates: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    candidates
        .map(|candidate| (distance(name, candidate), candidate))
        .filter(|(distance, candidate)| *distance <= (candidate.len() / 3).max(1))
        .min_by_key(|(distance, _)| *distance)
        .map(|(_, candidate)| candidate)
}

fn distance(left: &str, right: &str) -> usize {
    let (left, right): (Vec<char>, Vec<char>) = (left.chars().collect(), right.chars().collect());
    let mut rows = vec![(0..=right.len()).collect::<Vec<_>>()];
    for i in 1..=left.len() {
        let mut row = vec![i; right.len() + 1];
        for j in 1..=right.len() {
            let substitution = rows[i - 1][j - 1] + usize::from(left[i - 1] != right[j - 1]);
            row[j] = substitution.min(rows[i - 1][j] + 1).min(row[j - 1] + 1);
            if i > 1 && j > 1 && left[i - 1] == right[j - 2] && left[i - 2] == right[j - 1] {
                row[j] = row[j].min(rows[i - 2][j - 2] + 1);
            }
        }
        rows.push(row);
    }
    rows[left.len()][right.len()]
}

fn numeric_literal(input: ParseStream<'_>) -> syn::Result<Expr> {
    let expression: Expr = input.parse()?;
    let value = match &expression {
        Expr::Unary(unary) if matches!(unary.op, syn::UnOp::Neg(_)) => unary.expr.as_ref(),
        value => value,
    };
    if let Expr::Lit(literal) = value {
        match &literal.lit {
            syn::Lit::Int(value) => {
                if value.suffix().is_empty() {
                    let negative = matches!(expression, Expr::Unary(_));
                    let suffix = if negative { "i128" } else { "u128" };
                    let value = LitInt::new(&format!("{}{suffix}", value.base10_digits()), value.span());
                    return syn::parse2(if negative { quote!(-#value) } else { quote!(#value) });
                }
                return Ok(expression);
            }
            syn::Lit::Float(value) if value.base10_parse::<f64>()?.is_finite() => return Ok(expression),
            _ => {}
        }
    }
    Err(syn::Error::new_spanned(expression, "expected a finite numeric literal"))
}

#[derive(Clone, Copy)]
enum Arguments {
    Bare,
    Uuid,
    Pattern,
    DateFormats,
    Count,
    Range,
    Conditional,
    Reference,
    References,
    Choices,
    Values,
    Schemes,
    Number,
    Bounds,
    Places,
    Lookup,
    UniqueLookup,
}

impl Arguments {
    fn usage(self, name: &str) -> String {
        match self {
            Self::Bare => format!("`{name}` takes no arguments"),
            Self::Uuid => format!("expected `{name}` or `{name} = 7`"),
            Self::Pattern => format!("expected `{name} = r\"...\"`"),
            Self::DateFormats => format!("expected `{name}(\"%Y-%m-%d\", ...)`"),
            Self::Count | Self::Number => format!("expected `{name} = 10`"),
            Self::Range => format!("expected `{name}(2, 4)`"),
            Self::Conditional => format!("expected `{name}(\"other_field\", value)`"),
            Self::Reference => format!("expected `{name}(\"other_field\")`"),
            Self::References => format!("expected `{name}(\"other_field\", ...)`"),
            Self::Choices => format!("expected `{name}(\"value\", ...)`"),
            Self::Values => format!("expected `{name}(value, ...)`"),
            Self::Schemes => format!("expected `{name}` or `{name}(\"https\", ...)`"),
            Self::Bounds => format!("expected `{name}(1, 10)`"),
            Self::Places => format!("expected `{name}(2)` or `{name}(2, 4)`"),
            Self::Lookup => format!("expected `{name}(\"table\")` or `{name}(\"table\", \"column\")`"),
            Self::UniqueLookup => format!(
                "expected `{name}(\"table\")`, `{name}(\"table\", \"column\")`, and optionally `ignore = user`, `ignore = user(\"column\")`, or `ignore = route(\"parameter\", \"column\")`"
            ),
        }
    }

    fn parse(self, ident: &syn::Ident, input: ParseStream<'_>, target: Target<'_>) -> syn::Result<TokenStream> {
        let rule = quote!(::laravel::validation::Rule);
        let usage = |span| syn::Error::new(span, self.usage(&ident.to_string()));
        let fix = |error: syn::Error| usage(error.span());
        let span = input
            .cursor()
            .group(proc_macro2::Delimiter::Parenthesis)
            .map_or_else(|| input.span(), |(_, group, _)| group.join());
        Ok(match (self, Shape::parse(input)?) {
            (Self::Bare, Shape::Bare) => quote!(#rule::#ident()),
            (Self::Bare, _) => return Err(usage(span)),
            (Self::Uuid, Shape::Bare) => quote!(#rule::uuid(::core::option::Option::None)),
            (Self::Uuid, Shape::Assigned) => {
                let version: LitInt = input.parse().map_err(fix)?;
                let version: u8 = version.base10_parse().map_err(fix)?;
                if version > 8 {
                    return Err(syn::Error::new(ident.span(), "expected UUID version 0 through 8"));
                }
                quote!(#rule::uuid(#version))
            }
            (Self::Pattern, Shape::Assigned) => {
                let pattern: LitStr = input.parse().map_err(fix)?;
                regex::Regex::new(&pattern.value())
                    .map_err(|error| syn::Error::new_spanned(&pattern, error.to_string()))?;
                quote!({
                    static RULE: ::std::sync::LazyLock<::laravel::validation::Rule> =
                        ::std::sync::LazyLock::new(|| {
                            #rule::#ident(#pattern).expect("validation pattern checked at compile time")
                        });
                    RULE.clone()
                })
            }
            (Self::Count, Shape::Assigned) => {
                let count: LitInt = input.parse().map_err(fix)?;
                let count: usize = count.base10_parse().map_err(fix)?;
                quote!(#rule::#ident(#count))
            }
            (Self::Number, Shape::Assigned) => {
                let value = numeric_literal(input)?;
                quote!(#rule::#ident(#value))
            }
            (Self::Schemes, Shape::Bare) => quote!(#rule::url(["http", "https"])),
            (Self::Schemes, Shape::Listed(content)) => {
                let schemes = strings(&content).map_err(fix)?;
                if schemes.is_empty() {
                    return Err(usage(span));
                }
                schemes.iter().try_for_each(check_scheme)?;
                quote!(#rule::url([#(#schemes),*]))
            }
            (Self::DateFormats, Shape::Listed(content)) => {
                let formats = strings(&content).map_err(fix)?;
                if formats.is_empty() {
                    return Err(usage(span));
                }
                formats.iter().try_for_each(check_date_format)?;
                quote!({
                    static RULE: ::std::sync::LazyLock<::laravel::validation::Rule> =
                        ::std::sync::LazyLock::new(|| {
                            #rule::date_format([#(#formats),*]).expect("date formats checked at compile time")
                        });
                    RULE.clone()
                })
            }
            (Self::Reference, Shape::Listed(content)) => {
                let [other] = strings(&content).map_err(fix)?.try_into().map_err(|_| usage(span))?;
                check_reference(&other)?;
                quote!(#rule::#ident(#other))
            }
            (Self::References, Shape::Listed(content)) => {
                let others = strings(&content).map_err(fix)?;
                if others.is_empty() {
                    return Err(usage(span));
                }
                others.iter().try_for_each(check_reference)?;
                quote!(#rule::#ident([#(#others),*]))
            }
            (Self::Choices, Shape::Listed(content)) => {
                let choices = strings(&content).map_err(fix)?;
                if choices.is_empty() {
                    return Err(usage(span));
                }
                quote!(#rule::#ident([#(#choices),*]))
            }
            (Self::Conditional, Shape::Listed(content)) => {
                let whole = |_| usage(span);
                let other: LitStr = content.parse().map_err(whole)?;
                content.parse::<Token![,]>().map_err(whole)?;
                let value: Expr = content.parse().map_err(whole)?;
                content.parse::<Option<Token![,]>>()?;
                if !content.is_empty() {
                    return Err(usage(span));
                }
                check_reference(&other)?;
                quote!(#rule::#ident(#other, #value))
            }
            (Self::Values, Shape::Listed(content)) => {
                let values = content.parse_terminated(Expr::parse, Token![,]).map_err(fix)?;
                if values.is_empty() {
                    return Err(usage(span));
                }
                let values = values.iter();
                quote!(#rule::#ident([#(::laravel::validation::__private::value(#values)),*]))
            }
            (Self::Lookup | Self::UniqueLookup, Shape::Listed(content)) => {
                let table: LitStr = content.parse().map_err(|_| usage(span))?;
                check_identifier(&table)?;
                let mut column = None;
                let mut ignore = None;
                while content.parse::<Option<Token![,]>>()?.is_some() && !content.is_empty() {
                    if column.is_none() && ignore.is_none() && content.peek(LitStr) {
                        let name: LitStr = content.parse()?;
                        check_identifier(&name)?;
                        column = Some(quote!(#name));
                    } else if matches!(self, Self::UniqueLookup) && ignore.is_none() && content.peek(kw::ignore) {
                        ignore = Some(parse_ignore(&content)?);
                    } else {
                        return Err(usage(span));
                    }
                }
                if !content.is_empty() {
                    return Err(usage(span));
                }
                let column = match column {
                    Some(column) => column,
                    None => {
                        let column = target.column()?;
                        quote!(#column)
                    }
                };
                let ty = target.ty;
                // The constructors record their caller, so spanning them with the rule's name points
                // database errors at the field's attribute rather than the derive.
                let at = ident.span();
                match self {
                    Self::UniqueLookup => {
                        let unique = quote_spanned!(at=> ::laravel::validation::Rule::unique::<#ty>(#table, #column));
                        quote!(#rule::from(#unique #ignore))
                    }
                    _ => quote_spanned!(at=> ::laravel::validation::Rule::exists::<#ty>(#table, #column)),
                }
            }
            (Self::Bounds, Shape::Listed(content)) => {
                let bounds: Vec<Expr> = content
                    .parse_terminated(numeric_literal, Token![,])?
                    .into_iter()
                    .collect();
                let [min, max] = bounds.as_slice() else {
                    return Err(usage(span));
                };
                quote!(#rule::between(#min, #max))
            }
            (Self::Range, Shape::Listed(content)) => match counts(&content).map_err(fix)?.as_slice() {
                [min, max] if min <= max => quote!(#rule::#ident(#min, #max)),
                [_, _] => return Err(syn::Error::new(span, "expected inclusive digit bounds with min <= max")),
                _ => return Err(usage(span)),
            },
            (Self::Places, Shape::Listed(content)) => match counts(&content).map_err(fix)?.as_slice() {
                [places] => quote!(#rule::decimal(#places)),
                [min, max] if min <= max => quote!(#rule::decimal_between(#min, #max)),
                [_, _] => {
                    return Err(syn::Error::new(
                        span,
                        "expected inclusive decimal bounds with min <= max",
                    ));
                }
                _ => return Err(usage(span)),
            },
            _ => return Err(usage(ident.span())),
        })
    }
}

/// How a rule's arguments are written: not at all, as `= value`, or as `(a, b)`.
enum Shape<'a> {
    Bare,
    Assigned,
    Listed(syn::parse::ParseBuffer<'a>),
}

impl<'a> Shape<'a> {
    fn parse(input: ParseStream<'a>) -> syn::Result<Self> {
        if input.peek(Token![=]) {
            input.parse::<Token![=]>()?;
            return Ok(Self::Assigned);
        }
        if input.peek(syn::token::Paren) {
            let content;
            syn::parenthesized!(content in input);
            return Ok(Self::Listed(content));
        }
        Ok(Self::Bare)
    }
}

fn strings(input: ParseStream<'_>) -> syn::Result<Vec<LitStr>> {
    Ok(input
        .parse_terminated(<LitStr as Parse>::parse, Token![,])?
        .into_iter()
        .collect())
}

fn counts(input: ParseStream<'_>) -> syn::Result<Vec<usize>> {
    let counts = input.parse_terminated(|input| input.parse::<LitInt>()?.base10_parse::<usize>(), Token![,])?;
    Ok(counts.into_iter().collect())
}

mod kw {
    syn::custom_keyword!(ignore);
}

/// Parse `ignore = user`, `ignore = user("column")`, `ignore = route("parameter")`, or
/// `ignore = route("parameter", "column")` into `Unique` builder calls.
fn parse_ignore(input: ParseStream<'_>) -> syn::Result<TokenStream> {
    let expected = |span| syn::Error::new(span, "expected `user` or `route(\"parameter\")`");
    input.parse::<kw::ignore>()?;
    input.parse::<Token![=]>()?;
    let source = input
        .call(syn::Ident::parse_any)
        .map_err(|error| expected(error.span()))?;
    let mut arguments = Vec::new();
    if input.peek(syn::token::Paren) {
        let content;
        syn::parenthesized!(content in input);
        arguments = strings(&content)?;
    }
    let (ignore, column) = match (source.to_string().as_str(), arguments.as_slice()) {
        ("user", []) => (quote!(.ignore_user()), None),
        ("user", [column]) => (quote!(.ignore_user()), Some(column)),
        ("route", [parameter, rest @ ..]) if rest.len() <= 1 && !parameter.value().is_empty() => {
            (quote!(.ignore_route(#parameter)), rest.first())
        }
        _ => return Err(expected(source.span())),
    };
    let column = column
        .map(|column| {
            check_identifier(column)?;
            Ok::<_, syn::Error>(quote!(.ignore_column(#column)))
        })
        .transpose()?;
    Ok(quote!(#ignore #column))
}

/// Check a table or column name, optionally qualified, as the framework does before querying.
fn check_identifier(name: &LitStr) -> syn::Result<()> {
    let value = name.value();
    let is_identifier = |part: &str| {
        part.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    };
    if value.split('.').count() > 2 || !value.split('.').all(is_identifier) {
        return Err(syn::Error::new_spanned(
            name,
            "expected a table or column name, optionally qualified, such as `users` or `app.users`",
        ));
    }
    Ok(())
}

fn check_scheme(scheme: &LitStr) -> syn::Result<()> {
    let value = scheme.value();
    if !value.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        || !value.bytes().all(|b| b.is_ascii_alphanumeric() || b"+.-".contains(&b))
    {
        return Err(syn::Error::new_spanned(
            scheme,
            "expected a scheme such as `https`, without `://`",
        ));
    }
    Ok(())
}

const SETTINGS: [&str; 4] = ["nested", "each", "label", "messages"];

fn builtin(name: &str) -> Option<(Arguments, bool)> {
    BUILTINS
        .iter()
        .find(|(builtin, ..)| *builtin == name)
        .map(|&(_, arguments, implicit)| (arguments, implicit))
}

/// Each built-in rule's attribute, which is also its `Rule` constructor, its arguments, and
/// whether it's implicit.
const BUILTINS: &[(&str, Arguments, bool)] = {
    use Arguments::*;
    &[
        ("bail", Bare, false),
        ("required", Bare, true),
        ("string", Bare, false),
        ("min_value", Number, false),
        ("max_value", Number, false),
        ("between", Bounds, false),
        ("decimal", Places, false),
        ("multiple_of", Number, false),
        ("gt", Reference, false),
        ("gte", Reference, false),
        ("lt", Reference, false),
        ("lte", Reference, false),
        ("date", Bare, false),
        ("datetime", Bare, false),
        ("timezone", Bare, false),
        ("date_equals", Reference, false),
        ("date_format", DateFormats, false),
        ("after", Reference, false),
        ("after_or_equal", Reference, false),
        ("before", Reference, false),
        ("before_or_equal", Reference, false),
        ("max_length", Count, false),
        ("min_items", Count, false),
        ("max_items", Count, false),
        ("list", Bare, false),
        ("allowed_keys", Choices, false),
        ("required_keys", Choices, false),
        ("contains", Values, false),
        ("doesnt_contain", Values, false),
        ("distinct", Bare, false),
        ("confirmed", Bare, false),
        ("current_password", Bare, false),
        ("unique", UniqueLookup, false),
        ("exists", Lookup, false),
        ("required_if", Conditional, true),
        ("prohibited_if", Conditional, false),
        ("required_with", References, true),
        ("filled", Bare, true),
        ("present", Bare, true),
        ("missing", Bare, true),
        ("prohibited", Bare, false),
        ("accepted", Bare, true),
        ("declined", Bare, true),
        ("ascii", Bare, false),
        ("alpha", Bare, false),
        ("alpha_dash", Bare, false),
        ("alpha_num", Bare, false),
        ("lowercase", Bare, false),
        ("uppercase", Bare, false),
        ("email", Bare, false),
        ("url", Schemes, false),
        ("hex_color", Bare, false),
        ("ip", Bare, false),
        ("ipv4", Bare, false),
        ("ipv6", Bare, false),
        ("mac_address", Bare, false),
        ("json", Bare, false),
        ("uuid", Uuid, false),
        ("ulid", Bare, false),
        ("regex", Pattern, false),
        ("not_regex", Pattern, false),
        ("base64", Bare, false),
        ("min_length", Count, false),
        ("digits", Count, false),
        ("min_digits", Count, false),
        ("max_digits", Count, false),
        ("accepted_if", Conditional, true),
        ("declined_if", Conditional, true),
        ("present_if", Conditional, true),
        ("present_unless", Conditional, true),
        ("missing_if", Conditional, true),
        ("missing_unless", Conditional, true),
        ("required_unless", Conditional, true),
        ("prohibited_unless", Conditional, false),
        ("required_if_accepted", Reference, true),
        ("required_if_declined", Reference, true),
        ("prohibited_if_accepted", Reference, false),
        ("prohibited_if_declined", Reference, false),
        ("same", Reference, false),
        ("different", Reference, false),
        ("required_with_all", References, true),
        ("required_without", References, true),
        ("required_without_all", References, true),
        ("present_with", References, true),
        ("present_with_all", References, true),
        ("missing_with", References, true),
        ("missing_with_all", References, true),
        ("prohibits", References, false),
        ("starts_with", Choices, false),
        ("ends_with", Choices, false),
        ("doesnt_start_with", Choices, false),
        ("doesnt_end_with", Choices, false),
        ("one_of", Choices, false),
        ("not_one_of", Choices, false),
        ("digits_between", Range, false),
        ("file", Bare, false),
        ("image", Bare, false),
        ("mimes", Choices, false),
        ("mime_types", Choices, false),
        ("extensions", Choices, false),
        ("min_kilobytes", Count, false),
        ("max_kilobytes", Count, false),
    ]
};

struct MessageEntry {
    rule: syn::Ident,
    text: LitStr,
}

const DECODING_MESSAGES: [&str; 10] = [
    "array",
    "integer",
    "between",
    "numeric",
    "finite",
    "boolean",
    "character",
    "selected",
    "invalid",
    "max_bytes",
];

impl Parse for MessageEntry {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let rule = input.call(syn::Ident::parse_any)?.unraw();
        let name = rule.to_string();
        let usage = |span| syn::Error::new(span, format!("expected `{name} = \"...\"`"));
        input.parse::<Token![=]>().map_err(|_| usage(rule.span()))?;
        let text = input.parse().map_err(|error: syn::Error| usage(error.span()))?;
        Ok(Self { rule, text })
    }
}

#[derive(Default)]
struct ParsedRules {
    rules: Vec<TokenStream>,
    builtins: std::collections::HashSet<String>,
    custom_names: Vec<String>,
    required_position: usize,
    children: Option<Children>,
    label: Option<LitStr>,
    messages: Vec<MessageEntry>,
}

impl ParsedRules {
    /// Collect a field's or an item's entries.
    fn new(entries: impl IntoIterator<Item = Entry>) -> syn::Result<Self> {
        let mut parsed = Self::default();
        for entry in entries {
            match entry {
                Entry::Builtin(name, tokens, implicit) => {
                    let repeated = matches!(
                        builtin(&name.to_string()),
                        Some((Arguments::Conditional | Arguments::References, _))
                    );
                    if !parsed.builtins.insert(name.to_string()) && !repeated {
                        return Err(syn::Error::new_spanned(name, "duplicate validation rule"));
                    }
                    parsed.rules.push(tokens);
                    if implicit {
                        parsed.required_position = parsed.rules.len();
                    }
                }
                Entry::Custom(expression) => parsed
                    .rules
                    .push(quote!(::laravel::validation::Rule::custom(#expression))),
                Entry::NamedCustom(ident, expression) => {
                    let name = ident.to_string();
                    if parsed.custom_names.contains(&name) {
                        return Err(syn::Error::new_spanned(ident, "duplicate validation rule"));
                    }
                    parsed
                        .rules
                        .push(quote!(::laravel::validation::Rule::custom_named(#name, #expression)));
                    parsed.custom_names.push(name);
                }
                Entry::Label(label) => {
                    if parsed.label.is_some() {
                        return Err(syn::Error::new_spanned(label, "duplicate validation label"));
                    }
                    parsed.label = Some(label);
                }
                Entry::Messages(messages) => {
                    for message in messages {
                        if parsed.messages.iter().any(|existing| existing.rule == message.rule) {
                            return Err(syn::Error::new_spanned(message.rule, "duplicate validation message"));
                        }
                        parsed.messages.push(message);
                    }
                }
                Entry::Children(span, children) => {
                    if parsed.children.is_some() {
                        return Err(syn::Error::new(
                            span,
                            "a field takes one `nested`, `each`, or bare `#[validate]`",
                        ));
                    }
                    parsed.children = Some(children);
                }
            }
        }
        parsed.check_messages()?;
        Ok(parsed)
    }

    fn check_messages(&self) -> syn::Result<()> {
        for message in &self.messages {
            let name = message.rule.to_string();
            let rules = BUILTINS
                .iter()
                .map(|(name, ..)| *name)
                .filter(|name| *name != "bail")
                .chain(DECODING_MESSAGES)
                .chain(self.custom_names.iter().map(String::as_str));
            if !rules.clone().any(|known| known == name) {
                let help = closest(&name, rules).map_or_else(String::new, |known| format!("; did you mean `{known}`?"));
                return Err(syn::Error::new_spanned(
                    &message.rule,
                    format!("unknown validation message `{name}`{help}"),
                ));
            }
        }
        Ok(())
    }

    /// The rules for a value of type `ty` as a list `Rules::field` accepts, with the type check that a `String`
    /// or `Password` needs after the presence rules. An empty list names its type, which Rust can't infer from
    /// no elements.
    fn rule_list(&self, ty: &Type) -> TokenStream {
        let mut rules = self.rules.clone();
        if is_named(ty, "Password") {
            rules.insert(
                self.required_position,
                quote!(::laravel::validation::Rule::custom(
                    ::laravel::validation::__PasswordType
                )),
            );
        } else if is_named(ty, "String") && !self.builtins.contains("string") {
            rules.insert(
                self.required_position,
                quote!(::laravel::validation::Rule::custom(::laravel::validation::__StringType)),
            );
        }
        if rules.is_empty() {
            quote!(::std::iter::empty::<::laravel::validation::Rule>())
        } else {
            quote!([#(#rules),*])
        }
    }

    fn presentation(&self, name: &str, scope: Scope) -> TokenStream {
        let (label_method, message_method) = match scope {
            Scope::Field => (quote!(label), quote!(message)),
            Scope::Item => (quote!(item_label), quote!(item_message)),
        };
        let label = self.label.as_ref().map(|label| quote!(.#label_method(#name, #label)));
        let messages = self.messages.iter().map(|message| {
            let rule = message.rule.to_string();
            let text = &message.text;
            quote!(.#message_method(#name, #rule, #text))
        });
        quote!(#label #(#messages)*)
    }
}

fn check_date_format(format: &LitStr) -> syn::Result<()> {
    let value = format.value();
    let check = || -> Result<(), jiff::Error> {
        let sample = jiff::fmt::strtime::format(&value, jiff::Timestamp::UNIX_EPOCH)?;
        let parsed = jiff::fmt::strtime::BrokenDownTime::parse(&value, &sample)?;
        let has_date = parsed.year().is_some()
            || parsed.iso_week_year().is_some()
            || parsed.month().is_some()
            || parsed.day().is_some()
            || parsed.day_of_year().is_some()
            || parsed.iso_week().is_some()
            || parsed.weekday().is_some();
        if !has_date && parsed.hour().is_none() {
            return Err(jiff::Error::from_args(format_args!(
                "expected a complete date or a time with an hour"
            )));
        }
        let time = parsed.to_time()?;
        let mut normalized = if has_date {
            jiff::fmt::strtime::BrokenDownTime::from(jiff::civil::DateTime::from_parts(parsed.to_date()?, time))
        } else {
            jiff::fmt::strtime::BrokenDownTime::from(time)
        };
        normalized.set_offset(parsed.offset());
        if has_date && parsed.offset().is_some() {
            parsed.to_timestamp()?;
        }
        if normalized.to_string(&value)? != sample {
            return Err(jiff::Error::from_args(format_args!(
                "date format cannot reproduce its parsed text"
            )));
        }
        Ok(())
    };
    check().map_err(|error| syn::Error::new_spanned(format, error.to_string()))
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

/// Whether the type is an `Option`, and the type it holds.
fn optional(ty: &Type) -> (bool, &Type) {
    option_inner(ty).map_or((false, ty), |inner| (true, inner))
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

fn names(attrs: &[Attribute]) -> syn::Result<Names> {
    let mut names = Names::default();
    for attr in attrs.iter().filter(|attr| attr.path().is_ident("serde")) {
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("rename") || meta.path.is_ident("rename_all") {
                let mut value = None;
                if meta.input.peek(Token![=]) {
                    value = Some(meta.value()?.parse::<LitStr>()?);
                } else {
                    meta.parse_nested_meta(|meta| {
                        let text = meta.value()?.parse::<LitStr>()?;
                        if meta.path.is_ident("deserialize") {
                            value = Some(text);
                        }
                        Ok(())
                    })?;
                }
                if let Some(value) = value {
                    if meta.path.is_ident("rename") {
                        names.rename = Some(value.value());
                    } else {
                        names.rename_all = Some(value);
                    }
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
                    "`Validate` can't infer input rules for this serde transformation; implement `Validate` manually",
                ));
            } else if meta.input.peek(Token![=]) {
                let _: Expr = meta.value()?.parse()?;
            } else if meta.input.peek(syn::token::Paren) {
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

fn rename(name: &str, case: Option<&LitStr>) -> syn::Result<String> {
    let Some(case) = case else {
        return Ok(name.to_owned());
    };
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
    Ok(match case.value().as_str() {
        "snake_case" | "lowercase" => name.to_owned(),
        "UPPERCASE" => name.to_ascii_uppercase(),
        "PascalCase" => pascal(),
        "camelCase" => {
            let value = pascal();
            let mut chars = value.chars();
            chars
                .next()
                .map(|first| first.to_ascii_lowercase().to_string() + chars.as_str())
                .unwrap_or_default()
        }
        "SCREAMING_SNAKE_CASE" => name.to_ascii_uppercase(),
        "kebab-case" => name.replace('_', "-"),
        "SCREAMING-KEBAB-CASE" => name.to_ascii_uppercase().replace('_', "-"),
        _ => {
            return Err(syn::Error::new(case.span(), "unsupported serde rename_all convention"));
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_rules_are_paths_and_expressions_including_names_starting_with_builtins() {
        let result = expand(syn::parse_quote!(
            struct Input {
                #[validate(ascii::Identifier, Slug, slug(50), rules::slug, Slug::new().max_length(5), unique_slug("users"))]
                name: String,
            }
        ))
        .unwrap()
        .to_string();
        for expected in [
            "Rule :: custom (ascii :: Identifier)",
            "Rule :: custom (Slug)",
            "Rule :: custom (slug (50))",
            "Rule :: custom (rules :: slug)",
            "Rule :: custom (Slug :: new () . max_length (5))",
            "Rule :: custom (unique_slug (\"users\"))",
        ] {
            assert!(result.contains(expected), "{expected}");
        }
    }

    #[test]
    fn named_custom_rules_bind_messages_in_either_order_and_across_attributes() {
        for attributes in [
            quote!(#[validate(required, phone = PhoneNumberRule, messages(phone = "Invalid phone."))]),
            quote!(#[validate(required, messages(phone = "Invalid phone."), phone = PhoneNumberRule)]),
            quote!(#[validate(required, messages(phone = "Invalid phone."))] #[validate(phone = PhoneNumberRule)]),
            quote!(#[validate(required, phone = PhoneNumberRule)] #[validate(messages(phone = "Invalid phone."))]),
        ] {
            let result = expand(syn::parse2(quote!(struct Input { #attributes value: String })).unwrap())
                .unwrap()
                .to_string();
            assert!(
                result.contains("Rule :: custom_named (\"phone\" , PhoneNumberRule)"),
                "{result}"
            );
            assert!(
                result.contains(". message (\"value\" , \"phone\" , \"Invalid phone.\")"),
                "{result}"
            );
        }
        let result = expand(syn::parse_quote!(
            struct Input {
                #[validate(phone = rules::phone().region("US"), max_lenght = CustomRule, min = CustomRule)]
                value: String,
            }
        ))
        .unwrap()
        .to_string();
        assert!(result.contains("Rule :: custom_named (\"phone\" , rules :: phone () . region (\"US\"))"));
        assert!(result.contains("Rule :: custom_named (\"max_lenght\" , CustomRule)"));
        assert!(result.contains("Rule :: custom_named (\"min\" , CustomRule)"));
    }

    #[test]
    fn named_custom_rules_and_messages_have_independent_field_and_item_scopes() {
        for entries in [
            quote!(phone = ItemPhone, messages(phone = "Invalid item.")),
            quote!(messages(phone = "Invalid item."), phone = ItemPhone),
        ] {
            let result = expand(
                syn::parse2(quote!(
                    struct Input {
                        #[validate(messages(phone = "Invalid list."), phone = ListPhone, each(#entries))]
                        values: Vec<String>,
                    }
                ))
                .unwrap(),
            )
            .unwrap()
            .to_string();
            assert!(result.contains("Rule :: custom_named (\"phone\" , ListPhone)"));
            assert!(result.contains("Rule :: custom_named (\"phone\" , ItemPhone)"));
            assert!(result.contains(". message (\"values\" , \"phone\" , \"Invalid list.\")"));
            assert!(result.contains(". item_message (\"values\" , \"phone\" , \"Invalid item.\")"));
        }
        for (attributes, expected) in [
            (
                quote!(#[validate(phone = Phone, each(messages(phone = "Invalid.")))]),
                "unknown validation message `phone`",
            ),
            (
                quote!(#[validate(messages(phone = "Invalid."), each(phone = Phone))]),
                "unknown validation message `phone`",
            ),
            (
                quote!(#[validate(phone = Phone, phone = OtherPhone)]),
                "duplicate validation rule",
            ),
            (
                quote!(#[validate(phone = Phone)] #[validate(phone = OtherPhone)]),
                "duplicate validation rule",
            ),
            (
                quote!(#[validate(each(phone = Phone, phone = OtherPhone))]),
                "duplicate validation rule",
            ),
            (
                quote!(#[validate(messages(phoen = "Invalid."))] #[validate(phone = Phone)]),
                "unknown validation message `phoen`; did you mean `phone`?",
            ),
            (
                quote!(#[validate(each(messages(phoen = "Invalid."), phone = Phone))]),
                "unknown validation message `phoen`; did you mean `phone`?",
            ),
            (
                quote!(#[validate(phone = Phone, messages(phone = "a", phone = "b"))]),
                "duplicate validation message",
            ),
        ] {
            let error = expand(syn::parse2(quote!(struct Input { #attributes values: Vec<String> })).unwrap())
                .err()
                .map(|error| error.to_string());
            assert_eq!(error.as_deref(), Some(expected), "{attributes}");
        }
    }

    #[test]
    fn named_custom_rules_cannot_use_reserved_names() {
        for name in BUILTINS
            .iter()
            .map(|(name, ..)| *name)
            .chain(DECODING_MESSAGES)
            .chain(SETTINGS)
            .chain(["form", "public", "authorize"])
        {
            for spelling in [name.to_owned(), format!("r#{name}")] {
                let ident: syn::Ident = syn::parse_str(&spelling).unwrap();
                let result = expand(syn::parse_quote!(
                    struct Input {
                        #[validate(#ident = CustomRule)]
                        value: String,
                    }
                ));
                assert!(result.is_err(), "{spelling}");
            }
        }
    }

    #[test]
    fn database_rules_bind_the_field_type_and_default_to_the_rust_field_name() {
        let result = expand(syn::parse_quote!(
            #[serde(rename_all = "camelCase")]
            struct Input {
                #[validate(unique("users", ignore = user))]
                email_address: Option<String>,
                #[validate(unique("teams", "name", ignore = route("team")))]
                name: String,
                #[validate(unique("teams", "slug", ignore = route("team", "slug")))]
                slug: String,
                #[validate(unique("users", "handle", ignore = user("uuid")))]
                handle: String,
                #[validate(each(exists("app.tags", "id")))]
                tag_ids: Vec<Option<i64>>,
            }
        ))
        .unwrap()
        .to_string();
        for expected in [
            "Rule :: unique :: < String > (\"users\" , \"email_address\") . ignore_user ()",
            "Rule :: unique :: < String > (\"teams\" , \"name\") . ignore_route (\"team\")",
            "Rule :: exists :: < i64 > (\"app.tags\" , \"id\")",
            "Rule :: unique :: < String > (\"teams\" , \"slug\") . ignore_route (\"team\") . ignore_column (\"slug\")",
            "Rule :: unique :: < String > (\"users\" , \"handle\") . ignore_user () . ignore_column (\"uuid\")",
        ] {
            assert!(result.contains(expected), "{expected} in {result}");
        }
    }

    #[test]
    fn database_rules_need_a_column_name_the_database_accepts() {
        let error = expand(syn::parse_quote!(
            struct Input {
                #[validate(unique("cafes"))]
                café: String,
            }
        ))
        .err()
        .map(|error| error.to_string());

        assert_eq!(
            error.as_deref(),
            Some("`café` isn't a column name; name the column, as in `unique(\"table\", \"column\")`")
        );
        assert!(
            expand(syn::parse_quote!(
                struct Input {
                    #[validate(unique("cafes", "name"))]
                    café: String,
                }
            ))
            .is_ok(),
            "an explicit column doesn't need the field's name"
        );
    }

    #[test]
    fn database_rules_on_a_list_point_to_each() {
        for (attribute, ty, expected) in [
            (
                quote!(#[validate(exists("tags", "id"))]),
                quote!(Vec<i64>),
                "`exists` checks one value; check each item of a list with `each(exists(..))`",
            ),
            (
                quote!(#[validate(required, unique("tags", "name"))]),
                quote!(Option<Vec<String>>),
                "`unique` checks one value; check each item of a list with `each(unique(..))`",
            ),
        ] {
            let error = expand(syn::parse2(quote!(struct Input { #attribute value: #ty })).unwrap())
                .err()
                .map(|error| error.to_string());

            assert_eq!(error.as_deref(), Some(expected));
        }
    }

    #[test]
    fn serialize_only_renames_keep_the_deserialize_name() {
        let result = expand(syn::parse_quote!(
            #[serde(rename_all(deserialize = "camelCase"))]
            #[serde(rename_all(serialize = "SCREAMING_SNAKE_CASE"))]
            struct Input {
                #[serde(rename(deserialize = "mail"))]
                #[serde(rename(serialize = "email_address"))]
                #[validate(required)]
                email: String,
                #[validate(required)]
                first_name: String,
            }
        ))
        .unwrap()
        .to_string();

        assert!(result.contains(". field (\"mail\""), "{result}");
        assert!(result.contains(". field (\"firstName\""), "{result}");
    }

    #[test]
    fn misuse_names_the_expected_syntax_or_the_intended_rule() {
        for (attribute, expected) in [
            (
                quote!(#[validate(requird)]),
                "unknown validation rule `requird`; did you mean `required`?",
            ),
            (
                quote!(#[validate(emial)]),
                "unknown validation rule `emial`; did you mean `email`?",
            ),
            (
                quote!(#[validate(max_lenght)]),
                "unknown validation rule `max_lenght`; did you mean `max_length`?",
            ),
            (
                quote!(#[validate(min)]),
                "unknown validation rule `min`; use `min_length`, `min_items` or `min_value`",
            ),
            (
                quote!(#[validate(in("a"))]),
                "unknown validation rule `in`; use `one_of`",
            ),
            (
                quote!(#[validate(nullable)]),
                "unknown validation rule `nullable`; declare the field as `Option<T>`",
            ),
            (
                quote!(#[validate(unique)]),
                "expected `unique(\"table\")`, `unique(\"table\", \"column\")`, and optionally `ignore = user`, `ignore = user(\"column\")`, or `ignore = route(\"parameter\", \"column\")`",
            ),
            (
                quote!(#[validate(exists("users", ignore = user))]),
                "expected `exists(\"table\")` or `exists(\"table\", \"column\")`",
            ),
            (
                quote!(#[validate(unique("users; DROP TABLE users"))]),
                "expected a table or column name, optionally qualified, such as `users` or `app.users`",
            ),
            (
                quote!(#[validate(unique("users", ignore = request))]),
                "expected `user` or `route(\"parameter\")`",
            ),
            (
                quote!(#[validate(unique("users", ignore = user("")))]),
                "expected a table or column name, optionally qualified, such as `users` or `app.users`",
            ),
            (
                quote!(#[validate(unique("users", 5))]),
                "expected `unique(\"table\")`, `unique(\"table\", \"column\")`, and optionally `ignore = user`, `ignore = user(\"column\")`, or `ignore = route(\"parameter\", \"column\")`",
            ),
            (
                quote!(#[validate(foo)]),
                "unknown validation rule `foo`; custom rules are types or expressions, such as `Slug` or `Slug::new()`",
            ),
            (
                quote!(#[validate(Slug::RULE = 3)]),
                "custom rules must be Rust expressions, such as `Slug::new()`",
            ),
            (quote!(#[validate(max_length)]), "expected `max_length = 10`"),
            (quote!(#[validate(max_length = "10")]), "expected `max_length = 10`"),
            (quote!(#[validate(max_length(10))]), "expected `max_length = 10`"),
            (
                quote!(#[validate(required_if("delivery"))]),
                "expected `required_if(\"other_field\", value)`",
            ),
            (
                quote!(#[validate(required_if(delivery, "ship"))]),
                "expected `required_if(\"other_field\", value)`",
            ),
            (quote!(#[validate(same("a", "b"))]), "expected `same(\"other_field\")`"),
            (quote!(#[validate(one_of = "a")]), "expected `one_of(\"value\", ...)`"),
            (quote!(#[validate(between(1))]), "expected `between(1, 10)`"),
            (
                quote!(#[validate(digits_between(2))]),
                "expected `digits_between(2, 4)`",
            ),
            (
                quote!(#[validate(decimal(1, 2, 3))]),
                "expected `decimal(2)` or `decimal(2, 4)`",
            ),
            (quote!(#[validate(email("dns"))]), "`email` takes no arguments"),
            (quote!(#[validate(uuid(7))]), "expected `uuid` or `uuid = 7`"),
            (
                quote!(#[validate(url = "https")]),
                "expected `url` or `url(\"https\", ...)`",
            ),
            (quote!(#[validate(regex)]), "expected `regex = r\"...\"`"),
            (quote!(#[validate(nested(Address))]), "`nested` takes no arguments"),
            (quote!(#[validate(each = "a")]), "expected `each` or `each(rule, ...)`"),
            (quote!(#[validate(label("x"))]), "expected `label = \"...\"`"),
            (quote!(#[validate(label = 3)]), "expected `label = \"...\"`"),
            (
                quote!(#[validate(messages)]),
                "expected `messages(rule = \"...\", ...)`",
            ),
            (quote!(#[validate(messages(required))]), "expected `required = \"...\"`"),
            (
                quote!(#[validate(messages(requird = "a"))]),
                "unknown validation message `requird`; did you mean `required`?",
            ),
            (
                quote!(#[validate(messages(bail = "a"))]),
                "unknown validation message `bail`",
            ),
        ] {
            let error = expand(syn::parse2(quote!(struct Input { #attribute value: String })).unwrap()).err();
            assert_eq!(
                error.map(|error| error.to_string()).as_deref(),
                Some(expected),
                "{attribute}"
            );
        }
    }

    #[test]
    fn date_formats_are_checked_at_compile_time_and_date_references_reject_wildcards() {
        let result = expand(syn::parse_quote!(
            struct Input {
                #[validate(timezone)]
                zone: String,
                #[validate(date_equals("starts_at"))]
                ends_at: String,
                #[validate(
                    date_format("%d/%m/%Y", "%Y-%m-%dT%H:%M", "%H:%M",),
                    messages(date_format = "Use :format.")
                )]
                text: String,
                #[validate(each(timezone, date_equals("date"), date_format("%F")))]
                values: Vec<String>,
            }
        ))
        .unwrap()
        .to_string();
        assert!(result.contains("Rule :: timezone ()"));
        assert!(result.contains("Rule :: date_equals"));
        assert!(result.contains("Rule :: date_format"));
        for attribute in [
            quote!(#[validate(date_format())]),
            quote!(#[validate(date_format("%"))]),
            quote!(#[validate(date_format("%K"))]),
            quote!(#[validate(date_format("%Y-%m"))]),
            quote!(#[validate(date_format("%m %H"))]),
            quote!(#[validate(date_format("%M"))]),
            quote!(#[validate(date_format("literal"))]),
            quote!(#[validate(date_format("%Z"))]),
            quote!(#[validate(date_format = "%F")]),
            quote!(#[validate(date_equals("items.*.date"))]),
            quote!(#[validate(date_equals(""))]),
            quote!(#[validate(timezone("US"))]),
        ] {
            assert!(expand(syn::parse2(quote!(struct Input { #attribute value: String })).unwrap()).is_err());
        }
    }

    #[test]
    fn collection_shape_rules_use_literal_keys_and_validate_declarations() {
        let result = expand(syn::parse_quote!(
            struct Input {
                #[validate(list, each(required))]
                tags: Vec<String>,
                #[validate(
                    allowed_keys("theme", "a.b", "*", "", "x,y"),
                    required_keys("theme"),
                    messages(allowed_keys = "Unexpected :unexpected.", required_keys = "Missing keys.")
                )]
                preferences: std::collections::BTreeMap<String, String>,
                #[validate(each(list, required_keys("0")))]
                groups: Vec<Vec<String>>,
                #[validate(list::Custom)]
                name: String,
            }
        ))
        .unwrap()
        .to_string();
        for expected in [
            "Rule :: list ()",
            "Rule :: allowed_keys",
            "Rule :: required_keys",
            "list :: Custom",
        ] {
            assert!(result.contains(expected));
        }
        for attribute in [
            quote!(#[validate(list())]),
            quote!(#[validate(list = true)]),
            quote!(#[validate(allowed_keys())]),
            quote!(#[validate(required_keys())]),
            quote!(#[validate(allowed_keys(0))]),
            quote!(#[validate(required_keys = "theme")]),
            quote!(#[validate(each(required_keys()))]),
            quote!(#[validate(list, list)]),
        ] {
            assert!(expand(syn::parse2(quote!(struct Input { #attribute value: Vec<String> })).unwrap()).is_err());
        }
    }

    #[test]
    fn collection_membership_accepts_typed_values_and_rejects_empty_declarations() {
        let result = expand(syn::parse_quote!(
            struct Input {
                #[validate(contains("editor", "reviewer"), doesnt_contain("admin"))]
                roles: Vec<String>,
                #[validate(contains(1, -2, 1.0, true, serde_json::Value::Null,))]
                values: Vec<serde_json::Value>,
                #[validate(each(contains("a"), messages(contains = "Missing a.")))]
                groups: Vec<serde_json::Value>,
                #[validate(contains::Custom)]
                name: String,
            }
        ))
        .unwrap()
        .to_string();
        assert!(result.contains("Rule :: contains"));
        assert!(result.contains("Rule :: doesnt_contain"));
        assert!(result.contains("Rule :: custom (contains :: Custom)"));
        for attribute in [
            quote!(#[validate(contains())]),
            quote!(#[validate(doesnt_contain())]),
            quote!(#[validate(contains)]),
            quote!(#[validate(doesnt_contain = "admin")]),
            quote!(#[validate(each(contains()))]),
            quote!(#[validate(contains("a"), contains("b"))]),
        ] {
            assert!(expand(syn::parse2(quote!(struct Input { #attribute value: Vec<String> })).unwrap()).is_err());
        }
    }

    #[test]
    fn patterns_are_checked_at_compile_time_and_cached_in_generated_rules() {
        let result = expand(
            syn::parse2(quote!(
                struct Input {
                    #[validate(uuid = 7)]
                    id: uuid::Uuid,
                    #[validate(regex = r"\A[A-Z]+\z", not_regex = "ADMIN", messages(regex = "Bad code."))]
                    code: String,
                    #[validate(each(uuid = 0, regex = "a|b", messages(not_regex = "Bad entry.")))]
                    ids: Vec<String>,
                }
            ))
            .unwrap(),
        )
        .unwrap()
        .to_string();
        assert!(result.contains("Rule :: uuid (7u8)"));
        assert!(result.contains("Rule :: uuid (0u8)"));
        assert_eq!(result.matches("static RULE").count(), 3);
        assert!(result.contains("LazyLock"));
        assert!(result.contains("RULE . clone ()"));
        for attribute in [
            quote!(#[validate(uuid = 9)]),
            quote!(#[validate(uuid = -1)]),
            quote!(#[validate(uuid = "7")]),
            quote!(#[validate(regex)]),
            quote!(#[validate(regex = "[")]),
            quote!(#[validate(not_regex = "(?=admin)")]),
            quote!(#[validate(regex = r"(a)\1")]),
            quote!(#[validate(regex = PATTERN)]),
            quote!(#[validate(each(regex = "["))]),
        ] {
            assert!(expand(syn::parse2(quote!(struct Input { #attribute value: String })).unwrap()).is_err());
        }
    }

    #[test]
    fn rejects_rules_it_cannot_apply_reliably() {
        for input in [
            quote!(
                struct Input {
                    #[validate(accepted, accepted)]
                    value: bool,
                }
            ),
            quote!(
                struct Input {
                    #[validate(present_with())]
                    value: Option<String>,
                }
            ),
            quote!(
                struct Input {
                    #[validate(missing_if("items.*.name", "x"))]
                    value: Option<String>,
                }
            ),
            quote!(
                struct Input {
                    #[validate(same("other", "another"))]
                    value: Option<String>,
                }
            ),
            quote!(
                struct Input {
                    #[validate(gt(1))]
                    value: u32,
                }
            ),
            quote!(
                struct Input {
                    #[validate(date("Y-m-d"))]
                    value: String,
                }
            ),
            quote!(
                struct Input {
                    #[validate(datetime("rfc3339"))]
                    value: String,
                }
            ),
            quote!(
                struct Input {
                    #[validate(decimal())]
                    value: String,
                }
            ),
            quote!(
                struct Input {
                    #[validate(decimal(4, 2))]
                    value: String,
                }
            ),
            quote!(
                struct Input {
                    #[validate(decimal(1, 2, 3))]
                    value: String,
                }
            ),
            quote!(
                struct Input {
                    #[validate(decimal(-1))]
                    value: String,
                }
            ),
            quote!(
                struct Input {
                    #[validate(multiple_of = "0.01")]
                    value: String,
                }
            ),
            quote!(
                struct Input {
                    #[validate(after(""))]
                    value: String,
                }
            ),
            quote!(
                struct Input {
                    #[validate(after_or_equal("entries.*.starts_on"))]
                    value: String,
                }
            ),
            quote!(
                struct Input {
                    #[validate(before(2024))]
                    value: String,
                }
            ),
            quote!(
                struct Input {
                    #[validate(before_or_equal("first", "second"))]
                    value: String,
                }
            ),
            quote!(
                struct Input {
                    #[validate(gte("items.*.minimum"))]
                    value: u32,
                }
            ),
            quote!(
                struct Input {
                    #[validate(lt())]
                    value: u32,
                }
            ),
            quote!(
                struct Input {
                    #[validate(lte("first", "second"))]
                    value: u32,
                }
            ),
            quote!(
                struct Input {
                    #[validate(min_value = "1")]
                    value: u32,
                }
            ),
            quote!(
                struct Input {
                    #[validate(max_value = true)]
                    value: u32,
                }
            ),
            quote!(
                struct Input {
                    #[validate(min_value = 1e400)]
                    value: f64,
                }
            ),
            quote!(
                struct Input {
                    #[validate(between(1))]
                    value: u32,
                }
            ),
            quote!(
                struct Input {
                    #[validate(between(1, 2, 3))]
                    value: u32,
                }
            ),
            quote!(
                struct Input {
                    #[validate(between("1", 2))]
                    value: u32,
                }
            ),
            quote!(
                struct Input {
                    #[validate(url())]
                    value: String,
                }
            ),
            quote!(
                struct Input {
                    #[validate(url(""))]
                    value: String,
                }
            ),
            quote!(
                struct Input {
                    #[validate(url("https://"))]
                    value: String,
                }
            ),
            quote!(
                struct Input {
                    #[validate(url("1http"))]
                    value: String,
                }
            ),
            quote!(
                struct Input {
                    #[validate(url("http", "http scheme"))]
                    value: String,
                }
            ),
            quote!(
                struct Input {
                    #[validate(email("dns"))]
                    value: String,
                }
            ),
            quote!(
                struct Input {
                    #[validate(one_of())]
                    value: String,
                }
            ),
            quote!(
                struct Input {
                    #[validate(digits_between(4, 2))]
                    value: String,
                }
            ),
            quote!(
                struct Input {
                    #[validate(min_length = -1)]
                    value: String,
                }
            ),
            quote!(
                struct Input {
                    #[validate(present_if("other", "a", "b"))]
                    value: Option<String>,
                }
            ),
            quote!(
                struct Input {
                    #[validate(messages(one_of = "a", one_of = "b"))]
                    value: String,
                }
            ),
            quote!(
                struct Input {
                    #[validate(bail, bail)]
                    name: String,
                }
            ),
            quote!(
                struct Input {
                    #[validate(each(bail, bail))]
                    names: Vec<String>,
                }
            ),
            quote!(
                struct Input {
                    #[validate(messages(bail = "No."))]
                    name: String,
                }
            ),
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
