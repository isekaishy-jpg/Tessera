//! Derives for Tessera component storage policies and safe field reflection.
use proc_macro::TokenStream;
use proc_macro2::TokenStream as Tokens;
use quote::{format_ident, quote};
use syn::{DeriveInput, LitStr, parse_macro_input, parse_quote};

mod fields;
mod generics;
mod reflection;

/// Resolve the published crate even if a consumer renamed its Cargo dependency.
fn ecs() -> syn::Result<Tokens> {
    let found = proc_macro_crate::crate_name("tessera-ecs")
        .map_err(|e| syn::Error::new(proc_macro2::Span::call_site(), e.to_string()))?;
    let name = match found {
        proc_macro_crate::FoundCrate::Itself => format_ident!("tessera_ecs"),
        proc_macro_crate::FoundCrate::Name(name) => format_ident!("{}", name),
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
    let store = storage.map(|s| quote!(const STORAGE:#root::Storage=#root::Storage::#s;));
    let reflect = reflected.then(|| {
        quote!(
            const REFLECT: ::core::option::Option<#root::reflect::RegisterComponent<Self>> =
                ::core::option::Option::Some(#root::reflect::RegisterComponent::AUTO);
        )
    });
    Ok(quote!(impl #ig #root::Component for #name #tg #wc {#store #reflect}))
}

/// Generate a typed schema, checked field projections and logical wire operations.
#[proc_macro_derive(Reflect, attributes(reflect))]
pub fn reflect(tokens: TokenStream) -> TokenStream {
    let input = parse_macro_input!(tokens as DeriveInput);
    reflection::expand(input)
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

/// Optional stable wire name for a type, member or variant.
fn wire_name(attrs: &[syn::Attribute]) -> syn::Result<Option<LitStr>> {
    Ok(reflect_options(attrs, false)?.0)
}

/// Default wire spelling of a named member, independent of Rust keyword escaping.
fn implicit_name(id: &syn::Ident) -> String {
    id.to_string().trim_start_matches("r#").to_owned()
}

/// Parse the wire name and, at type scope, an override for inferred where predicates.
fn reflect_options(
    attrs: &[syn::Attribute],
    type_scope: bool,
) -> syn::Result<(Option<LitStr>, Option<LitStr>)> {
    let mut name = None;
    let mut bounds = None;
    for a in attrs.iter().filter(|a| a.path().is_ident("reflect")) {
        a.parse_nested_meta(|m| {
            if type_scope && m.path.is_ident("bound") && bounds.is_none() {
                bounds = Some(m.value()?.parse()?);
                return Ok(());
            }
            if !m.path.is_ident("name") || name.is_some() {
                return Err(m.error("unknown or repeated reflect attribute"));
            }
            let lit: LitStr = m.value()?.parse()?;
            if lit.value().is_empty() {
                return Err(m.error("empty wire name"));
            }
            name = Some(lit);
            Ok(())
        })?;
    }
    Ok((name, bounds))
}
