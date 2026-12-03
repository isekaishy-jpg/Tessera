//! The `Reflect` derive: typed schemas, checked field projections and logical wire operations.

use proc_macro::TokenStream;
use proc_macro_crate::{FoundCrate, crate_name};
use proc_macro2::{Span, TokenStream as Tokens};
use quote::{format_ident, quote};
use syn::{Attribute, DeriveInput, Ident, LitStr, parse_macro_input};

mod fields;
mod generics;
mod reflection;

/// The path to a crate the expanding crate depends on, even under a renamed dependency.
fn crate_path(found: FoundCrate, own: &str) -> Tokens {
    let name = match found {
        FoundCrate::Itself => format_ident!("{own}"),
        FoundCrate::Name(name) => format_ident!("{}", name),
    };
    quote!(::#name)
}

/// The prefixes of the reflection API: `root` for `Reflect`, `Entity`, `Value` and
/// `ReflectError`, `items` for the codec and schema items. A crate that depends on
/// `tessera-reflect` gets it for both; one that reaches reflection only through `tessera-ecs`
/// gets `tessera_ecs` and its `reflect` module.
fn paths() -> syn::Result<(Tokens, Tokens)> {
    if let Ok(reflect) = crate_name("tessera-reflect") {
        let root = crate_path(reflect, "tessera_reflect");
        return Ok((root.clone(), root));
    }
    let ecs = crate_name("tessera-ecs").map_err(|e| {
        syn::Error::new(
            Span::call_site(),
            format!("Reflect needs a tessera-reflect or tessera-ecs dependency: {e}"),
        )
    })?;
    let root = crate_path(ecs, "tessera_ecs");
    Ok((root.clone(), quote!(#root::reflect)))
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
fn wire_name(attrs: &[Attribute]) -> syn::Result<Option<LitStr>> {
    Ok(reflect_options(attrs, false)?.0)
}

/// Default wire spelling of a named member, independent of Rust keyword escaping.
fn implicit_name(id: &Ident) -> String {
    id.to_string().trim_start_matches("r#").to_owned()
}

/// Parse the wire name and, at type scope, an override for inferred where predicates.
fn reflect_options(
    attrs: &[Attribute],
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
