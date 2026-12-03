//! The `Component` derive for Tessera component storage policies.

use proc_macro::TokenStream;
use proc_macro_crate::{FoundCrate, crate_name};
use proc_macro2::{Span, TokenStream as Tokens};
use quote::{format_ident, quote};
use syn::{DeriveInput, LitStr, parse_macro_input, parse_quote};

/// The path to `tessera-ecs` from the expanding crate, even under a renamed dependency.
fn ecs() -> syn::Result<Tokens> {
    let found =
        crate_name("tessera-ecs").map_err(|e| syn::Error::new(Span::call_site(), e.to_string()))?;
    let name = match found {
        FoundCrate::Itself => format_ident!("tessera_ecs"),
        FoundCrate::Name(name) => format_ident!("{}", name),
    };
    Ok(quote!(::#name))
}

/// Generate a Component implementation, optionally binding reflection and entity remapping.
#[proc_macro_derive(Component, attributes(component))]
pub fn component(tokens: TokenStream) -> TokenStream {
    let input = parse_macro_input!(tokens as DeriveInput);
    component_impl(input)
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

/// Validate only the two supported component policy attributes.
fn component_impl(mut input: DeriveInput) -> syn::Result<Tokens> {
    let root = ecs()?;
    let mut storage = None;
    let mut reflected = false;
    for attr in input
        .attrs
        .iter()
        .filter(|a| a.path().is_ident("component"))
    {
        attr.parse_nested_meta(|m| {
            if m.path.is_ident("reflect") && !reflected {
                reflected = true;
                Ok(())
            } else if m.path.is_ident("storage") && storage.is_none() {
                let lit: LitStr = m.value()?.parse()?;
                storage = Some(match lit.value().as_str() {
                    "dense" => quote!(Dense),
                    "sparse" => quote!(Sparse),
                    "toggle" => quote!(Toggle),
                    _ => {
                        return Err(syn::Error::new(
                            lit.span(),
                            "expected dense, sparse or toggle",
                        ));
                    }
                });
                Ok(())
            } else {
                Err(m.error("unknown or repeated component attribute"))
            }
        })?;
    }
    let name = &input.ident;
    let bounds = input.generics.make_where_clause();
    bounds.predicates.push(
        parse_quote!(Self: ::core::clone::Clone + ::core::marker::Send
            + ::core::marker::Sync + 'static),
    );
    if reflected {
        bounds.predicates.push(parse_quote!(Self: #root::Reflect));
    }
    let (ig, tg, wc) = input.generics.split_for_impl();
    let store = storage.map(|s| quote!(const STORAGE: #root::Storage = #root::Storage::#s;));
    let reflect = reflected.then(|| {
        quote!(
            const REFLECT: ::core::option::Option<#root::reflect::RegisterComponent<Self>> =
                ::core::option::Option::Some(#root::reflect::RegisterComponent::AUTO);
        )
    });
    Ok(quote!(impl #ig #root::Component for #name #tg #wc { #store #reflect }))
}
