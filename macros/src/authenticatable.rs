use proc_macro2::TokenStream;
use quote::{quote, quote_spanned};
use syn::punctuated::Punctuated;
use syn::spanned::Spanned;
use syn::token::Comma;
use syn::{Data, DeriveInput, Field, Fields, Ident};

/// The fields `Authenticatable` and `MustVerifyEmail` read, each found by `#[auth(..)]` or else by
/// its name. Both derives share the attribute, so each accepts the other's roles.
#[derive(Clone, Copy, PartialEq)]
enum Role {
    Id,
    Password,
    RememberToken,
    Email,
    EmailVerifiedAt,
}

impl Role {
    const ALL: [Self; 5] = [
        Self::Id,
        Self::Password,
        Self::RememberToken,
        Self::Email,
        Self::EmailVerifiedAt,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Id => "id",
            Self::Password => "password",
            Self::RememberToken => "remember_token",
            Self::Email => "email",
            Self::EmailVerifiedAt => "email_verified_at",
        }
    }

    /// What a derive needs the field for, and how to point at the field that holds it.
    fn description(self) -> (&'static str, &'static str) {
        match self {
            Self::Id => ("the user's ID", "the ID field"),
            Self::Password => ("the user's password hash", "the hash field"),
            Self::RememberToken => ("the user's remember token", "the token field"),
            Self::Email => ("the user's email address", "the address field"),
            Self::EmailVerifiedAt => ("when the user verified their email", "the field"),
        }
    }
}

/// A user struct's fields, and the roles `#[auth(..)]` gives them.
struct UserFields<'a> {
    derive: &'static str,
    user: &'a Ident,
    fields: &'a Punctuated<Field, Comma>,
    marked: Vec<(Role, &'a Field)>,
}

impl<'a> UserFields<'a> {
    fn of(user: &'a DeriveInput, derive: &'static str) -> syn::Result<Self> {
        let named = match &user.data {
            Data::Struct(data) => match &data.fields {
                Fields::Named(fields) => Some(&fields.named),
                _ => None,
            },
            _ => None,
        };
        let Some(fields) = named else {
            return Err(syn::Error::new_spanned(
                &user.ident,
                format!("`{derive}` requires a struct with named fields"),
            ));
        };

        let mut marked: Vec<(Role, &Field)> = Vec::new();
        for field in fields {
            for role in roles(field)? {
                if marked.iter().any(|(other, _)| *other == role) {
                    return Err(syn::Error::new_spanned(
                        field,
                        format!("only one field can be `#[auth({})]`", role.name()),
                    ));
                }
                marked.push((role, field));
            }
        }

        Ok(Self {
            derive,
            user: &user.ident,
            fields,
            marked,
        })
    }

    /// The field marked with the role, or else the field named after it.
    fn require(&self, role: Role) -> syn::Result<&'a Field> {
        let field = self
            .marked
            .iter()
            .find(|(other, _)| *other == role)
            .map(|(_, field)| *field)
            .or_else(|| {
                self.fields
                    .iter()
                    .find(|field| field.ident.as_ref().is_some_and(|ident| ident == role.name()))
            });

        field.ok_or_else(|| {
            let name = role.name();
            let article = if name.starts_with(['a', 'e', 'i', 'o', 'u']) {
                "an"
            } else {
                "a"
            };
            let (need, field) = role.description();
            syn::Error::new_spanned(
                self.user,
                format!(
                    "`{}` needs {need}: add {article} `{name}` field, or mark {field} with `#[auth({name})]`",
                    self.derive
                ),
            )
        })
    }
}

pub(crate) fn expand(user: DeriveInput) -> syn::Result<TokenStream> {
    let name = &user.ident;
    let fields = UserFields::of(&user, "Authenticatable")?;

    let id = fields.require(Role::Id)?;
    let password = fields.require(Role::Password)?;
    let remember_token = fields.require(Role::RememberToken)?;

    let id_type = &id.ty;
    let id = field_name(id);
    let password = {
        let field = field_name(password);
        quote_spanned!(password.ty.span()=> ::laravel::auth::__private::PasswordField::password(&self.#field))
    };
    let remember_token = {
        let field = field_name(remember_token);
        quote_spanned!(remember_token.ty.span()=>
            ::laravel::auth::__private::RememberTokenField::remember_token(&self.#field)
        )
    };
    let (impl_generics, type_generics, where_clause) = user.generics.split_for_impl();

    Ok(quote! {
        #[automatically_derived]
        impl #impl_generics ::laravel::auth::Authenticatable for #name #type_generics #where_clause {
            type Id = #id_type;

            fn auth_id(&self) -> #id_type {
                ::std::clone::Clone::clone(&self.#id)
            }

            fn auth_password(&self) -> ::std::option::Option<&::laravel::hash::PasswordHash> {
                #password
            }

            fn remember_token(&self) -> ::std::option::Option<&str> {
                #remember_token
            }
        }
    })
}

pub(crate) fn expand_must_verify_email(user: DeriveInput) -> syn::Result<TokenStream> {
    let name = &user.ident;
    let fields = UserFields::of(&user, "MustVerifyEmail")?;

    let email = fields.require(Role::Email)?;
    let verified_at = fields.require(Role::EmailVerifiedAt)?;

    let email = {
        let field = field_name(email);
        quote_spanned!(email.ty.span()=> ::core::convert::AsRef::<str>::as_ref(&self.#field))
    };
    let verified = {
        let field = field_name(verified_at);
        quote_spanned!(verified_at.ty.span()=>
            ::laravel::auth::__private::EmailVerifiedField::verified(&self.#field)
        )
    };
    if !user.generics.params.is_empty() {
        return Err(syn::Error::new_spanned(
            &user.generics,
            "`MustVerifyEmail` registers the user type with the session guard, so it can't be derived for a \
             generic struct",
        ));
    }

    Ok(quote! {
        #[automatically_derived]
        impl ::laravel::auth::MustVerifyEmail for #name {
            fn email_for_verification(&self) -> &str {
                #email
            }

            fn has_verified_email(&self) -> bool {
                #verified
            }
        }

        #[automatically_derived]
        impl ::laravel::auth::__private::DerivedMustVerifyEmail for #name {}

        ::laravel::auth::__inventory::submit! {
            ::laravel::auth::__VerifiedUser {
                user: ::core::any::TypeId::of::<#name>,
                verified: |user| {
                    ::core::option::Option::is_some_and(
                        <dyn ::core::any::Any>::downcast_ref::<#name>(user),
                        <#name as ::laravel::auth::MustVerifyEmail>::has_verified_email,
                    )
                },
            }
        }
    })
}

/// The roles a field's `#[auth(..)]` attributes give it.
fn roles(field: &Field) -> syn::Result<Vec<Role>> {
    let mut roles = Vec::new();
    for attribute in field.attrs.iter().filter(|attribute| attribute.path().is_ident("auth")) {
        attribute.parse_nested_meta(|meta| {
            let Some(role) = Role::ALL.into_iter().find(|role| meta.path.is_ident(role.name())) else {
                return Err(meta.error("expected `id`, `password`, `remember_token`, `email`, or `email_verified_at`"));
            };
            roles.push(role);
            Ok(())
        })?;
    }

    Ok(roles)
}

fn field_name(field: &Field) -> &Ident {
    field.ident.as_ref().expect("named fields have names")
}
