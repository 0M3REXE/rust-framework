use proc_macro2::TokenStream;
use quote::{quote, quote_spanned};
use syn::spanned::Spanned;
use syn::{Data, DeriveInput, Field, Fields, Ident};

/// The fields `Authenticatable` reads, each found by `#[auth(..)]` or else by its name.
#[derive(Clone, Copy, PartialEq)]
enum Role {
    Id,
    Password,
    RememberToken,
}

impl Role {
    const ALL: [Self; 3] = [Self::Id, Self::Password, Self::RememberToken];

    fn name(self) -> &'static str {
        match self {
            Self::Id => "id",
            Self::Password => "password",
            Self::RememberToken => "remember_token",
        }
    }
}

pub(crate) fn expand(user: DeriveInput) -> syn::Result<TokenStream> {
    let name = &user.ident;
    let fields = match &user.data {
        Data::Struct(data) => match &data.fields {
            Fields::Named(fields) => &fields.named,
            _ => {
                return Err(syn::Error::new_spanned(
                    name,
                    "`Authenticatable` requires a struct with named fields",
                ));
            }
        },
        _ => {
            return Err(syn::Error::new_spanned(
                name,
                "`Authenticatable` requires a struct with named fields",
            ));
        }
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

    let find = |role: Role| -> Option<&Field> {
        marked
            .iter()
            .find(|(other, _)| *other == role)
            .map(|(_, field)| *field)
            .or_else(|| {
                fields
                    .iter()
                    .find(|field| field.ident.as_ref().is_some_and(|ident| ident == role.name()))
            })
    };

    let Some(id) = find(Role::Id) else {
        return Err(syn::Error::new_spanned(
            name,
            "`Authenticatable` needs the user's ID: add an `id` field, or mark the ID field with `#[auth(id)]`",
        ));
    };
    let Some(password) = find(Role::Password) else {
        return Err(syn::Error::new_spanned(
            name,
            "`Authenticatable` needs the user's password hash: add a `password` field, or mark the hash field \
             with `#[auth(password)]`",
        ));
    };

    let Some(remember_token) = find(Role::RememberToken) else {
        return Err(syn::Error::new_spanned(
            name,
            "`Authenticatable` needs the user's remember token: add a `remember_token` field, or mark the token \
             field with `#[auth(remember_token)]`",
        ));
    };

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

/// The roles a field's `#[auth(..)]` attributes give it.
fn roles(field: &Field) -> syn::Result<Vec<Role>> {
    let mut roles = Vec::new();
    for attribute in field.attrs.iter().filter(|attribute| attribute.path().is_ident("auth")) {
        attribute.parse_nested_meta(|meta| {
            let Some(role) = Role::ALL.into_iter().find(|role| meta.path.is_ident(role.name())) else {
                return Err(meta.error("expected `id`, `password`, or `remember_token`"));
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
