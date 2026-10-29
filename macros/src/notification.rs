use proc_macro2::TokenStream;
use quote::{ToTokens, quote};
use syn::{FnArg, ImplItem, ImplItemFn, ItemImpl, Type, Visibility};

/// The methods `#[notification]` turns into trait impls, in the order their channels are listed.
const CHANNELS: [(&str, &str, &str); 2] = [("mail", "Mail", "ToMail"), ("sms", "Sms", "ToSms")];

pub(crate) fn expand(mut implementation: ItemImpl) -> syn::Result<TokenStream> {
    if implementation.trait_.is_some() {
        return Err(syn::Error::new_spanned(
            &implementation,
            "`notification` goes on an inherent impl, such as `impl InvoicePaid { .. }`",
        ));
    }

    let mut messages = Vec::new();
    let mut channels = None;
    let mut notifiable: Option<TokenStream> = None;
    let mut remaining = Vec::new();
    for item in std::mem::take(&mut implementation.items) {
        let ImplItem::Fn(mut method) = item else {
            remaining.push(item);
            continue;
        };
        let name = method.sig.ident.to_string();
        let channel = CHANNELS.iter().find(|(method, ..)| *method == name);
        if channel.is_none() && name != "channels" {
            remaining.push(ImplItem::Fn(method));
            continue;
        }

        let ty = notifiable_of(&method)?;
        match &notifiable {
            None => notifiable = Some(ty.to_token_stream()),
            Some(existing) if existing.to_string() == ty.to_token_stream().to_string() => {}
            Some(existing) => {
                return Err(syn::Error::new_spanned(
                    ty,
                    format!(
                        "every method takes the same notifiable, `&{existing}`; write another `#[notification]` impl for each notifiable type"
                    ),
                ));
            }
        }
        method.vis = Visibility::Inherited;
        match channel {
            Some(channel) => messages.push((*channel, method)),
            None => channels = Some(method),
        }
    }

    messages.sort_by_key(|((name, ..), _)| CHANNELS.iter().position(|(method, ..)| method == name));
    let Some(notifiable) = notifiable.filter(|_| !messages.is_empty()) else {
        return Err(syn::Error::new_spanned(
            &implementation.self_ty,
            "a notification needs a `mail` method, an `sms` method, or both",
        ));
    };

    let mut inherent = remaining;
    let ty = implementation.self_ty.to_token_stream();
    let (impl_generics, _, where_clause) = implementation.generics.split_for_impl();
    let (impl_generics, where_clause) = (impl_generics.to_token_stream(), where_clause.to_token_stream());
    let conditions: Vec<TokenStream> = implementation
        .attrs
        .iter()
        .filter(|attribute| attribute.path().is_ident("cfg") || attribute.path().is_ident("cfg_attr"))
        .map(ToTokens::to_token_stream)
        .collect();
    let listed: Vec<TokenStream> = messages
        .iter()
        .map(|((_, channel, _), _)| {
            let channel = syn::Ident::new(channel, proc_macro2::Span::call_site());
            quote!(::laravel::notification::#channel)
        })
        .collect();
    let listed = match listed.as_slice() {
        [channel] => quote!(#channel),
        channels => quote!((#(#channels),*)),
    };
    let traits: Vec<TokenStream> = messages
        .into_iter()
        .map(|((name, _, to), mut method)| {
            let to = syn::Ident::new(to, proc_macro2::Span::call_site());
            // `sms` may return anything that converts into a message, so it stays on the type
            // under a private name and the trait method converts its result...
            let method = if name == "sms" {
                let renamed = syn::Ident::new("__laravel_sms", method.sig.ident.span());
                method.sig.ident = renamed.clone();
                // The trait fixes the `Result`, so a body that can't fail mustn't trip the lint...
                method
                    .attrs
                    .push(syn::parse_quote!(#[allow(clippy::unnecessary_wraps)]));
                method.attrs.push(syn::parse_quote!(#[doc(hidden)]));
                inherent.push(ImplItem::Fn(method));
                quote! {
                    fn sms(&self, notifiable: &#notifiable) -> ::laravel::Result<::laravel::sms::Message> {
                        Self::#renamed(self, notifiable).map(::core::convert::Into::into)
                    }
                }
            } else {
                quote!(#method)
            };
            quote! {
                #(#conditions)*
                #[allow(refining_impl_trait)]
                impl #impl_generics ::laravel::notification::#to<#notifiable> for #ty #where_clause {
                    #method
                }
            }
        })
        .collect();
    let remaining = (!inherent.is_empty()).then(|| {
        implementation.items = inherent;
        quote!(#implementation)
    });

    Ok(quote! {
        #remaining

        #(#conditions)*
        impl #impl_generics ::laravel::notification::Notification<#notifiable> for #ty #where_clause {
            type Channels = #listed;

            #channels
        }

        #(#traits)*
    })
}

/// The notifiable type that a `mail`, `sms`, or `channels` method takes as `&N`, after `&self`...
fn notifiable_of(method: &ImplItemFn) -> syn::Result<&Type> {
    let name = &method.sig.ident;
    if let Some(asyncness) = &method.sig.asyncness {
        return Err(syn::Error::new_spanned(
            asyncness,
            format!("`{name}` can't be async; load what it needs before you send the notification"),
        ));
    }
    let mut inputs = method.sig.inputs.iter();
    let receiver = matches!(
        inputs.next(),
        Some(FnArg::Receiver(receiver)) if receiver.reference.is_some() && receiver.mutability.is_none()
    );
    let notifiable = match inputs.next() {
        Some(FnArg::Typed(argument)) => match &*argument.ty {
            Type::Reference(reference) if reference.mutability.is_none() => Some(&*reference.elem),
            _ => None,
        },
        _ => None,
    };

    match notifiable {
        Some(notifiable) if receiver => Ok(notifiable),
        _ => Err(syn::Error::new_spanned(
            &method.sig,
            format!("`{name}` takes `&self` and the notifiable, as in `fn {name}(&self, user: &User)`"),
        )),
    }
}
