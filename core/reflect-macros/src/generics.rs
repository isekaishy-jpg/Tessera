//! Derive-time field obligations and identifiers for generated bindings.

use super::info::{DefaultValue, Options, Position};
use proc_macro2::{Ident, Span, TokenStream, TokenTree};
use quote::{ToTokens, format_ident};
use std::collections::HashSet;
use syn::punctuated::Punctuated;
use syn::visit::{self, Visit};
use syn::{
    Data, DeriveInput, GenericArgument, GenericParam, Generics, LitStr, PathArguments, Token, Type,
    TypePath, WhereClause, WherePredicate, parse_quote,
};

/// Private binding prefix disjoint from the input's complete generic namespace.
pub(super) struct Locals(String);

impl Locals {
    /// Choose a prefix that remains fresh, in either case, even when the input already uses our
    /// usual prefix.
    pub(super) fn new(generics: &Generics) -> Self {
        let parameters: Vec<_> = generics
            .params
            .iter()
            .map(|param| match param {
                GenericParam::Type(p) => p.ident.to_string(),
                GenericParam::Const(p) => p.ident.to_string(),
                GenericParam::Lifetime(p) => p.lifetime.ident.to_string(),
            })
            .collect();
        let mut prefix = "__tessera_".to_owned();
        while parameters.iter().any(|id| {
            id.trim_start_matches("r#")
                .to_ascii_lowercase()
                .starts_with(&prefix)
        }) {
            prefix.push('_');
        }
        Self(prefix)
    }

    /// Name one generated argument, local or staged field.
    pub(super) fn ident(&self, role: &str) -> Ident {
        format_ident!("{}{role}", self.0, span = Span::mixed_site())
    }

    /// Name one generated static, in upper case.
    pub(super) fn constant(&self, role: &str) -> Ident {
        let prefix = self.0.to_ascii_uppercase();
        format_ident!("{prefix}{role}", span = Span::mixed_site())
    }

    /// Make the identifiers needed by one generated method.
    pub(super) fn names<const N: usize>(&self, roles: [&str; N]) -> [Ident; N] {
        roles.map(|role| self.ident(role))
    }
}

/// Visit identifiers inside field types and type macros without rewriting input syntax.
fn mentions(tokens: TokenStream, test: &impl Fn(&Ident) -> bool) -> bool {
    tokens.into_iter().any(|token| match token {
        TokenTree::Ident(ident) => test(&ident),
        TokenTree::Group(group) => mentions(group.stream(), test),
        _ => false,
    })
}

/// A field such as a map may require additional traits on its immediate type arguments.
fn flat_arguments(ty: &Type) -> bool {
    let Type::Path(path) = ty else { return false };
    let Some(segment) = path.path.segments.last() else {
        return false;
    };
    let PathArguments::AngleBracketed(args) = &segment.arguments else {
        return false;
    };
    args.args.iter().all(|arg| match arg {
        GenericArgument::Type(Type::Path(p)) => p.path.get_ident().is_some(),
        GenericArgument::Const(_) | GenericArgument::Lifetime(_) => true,
        _ => false,
    })
}

/// An associated type can need more than a separately reflected direct payload.
struct Projection<'a> {
    /// Type parameters declared by this derive input.
    parameters: &'a HashSet<Ident>,
    /// The complete independent field must satisfy Reflect.
    found: bool,
}

impl<'ast> Visit<'ast> for Projection<'_> {
    fn visit_type_path(&mut self, path: &'ast TypePath) {
        self.found |= path.qself.is_some()
            || (path.path.segments.len() > 1
                && self.parameters.contains(&path.path.segments[0].ident));
        if !self.found {
            visit::visit_type_path(self, path);
        }
    }
}

/// Standard reflected maps impose key constraints beyond reflection.
fn is_map(id: &Ident) -> bool {
    id == "HashMap" || id == "BTreeMap"
}

/// Collect key and hasher constraints without making a recursive map value an impl prerequisite.
struct ContainerBounds<'a> {
    /// Explicit self recursion also requires reflection on independent sibling types.
    recursive: bool,
    /// Name of the item whose implementation supplies the recursive edge.
    item: &'a Ident,
    /// Type variables from this declaration.
    params: &'a HashSet<Ident>,
    /// Resolved crate exporting Reflect.
    root: &'a TokenStream,
    /// Predicates collected for the generated implementation.
    clause: &'a mut WhereClause,
}

impl<'ast> Visit<'ast> for ContainerBounds<'_> {
    fn visit_type(&mut self, ty: &'ast Type) {
        let tokens = ty.to_token_stream();
        let root = self.root;
        if self.recursive && !mentions(tokens.clone(), &|id| id == "Self" || id == self.item) {
            if mentions(tokens, &|id| self.params.contains(id)) {
                self.clause
                    .predicates
                    .push(parse_quote!(#ty: #root::Reflect));
            }
            return;
        }
        if let Type::Path(path) = ty
            && let Some(last) = path.path.segments.last()
        {
            if last.ident == "Self" || last.ident == *self.item {
                return;
            }
            if is_map(&last.ident)
                && let PathArguments::AngleBracketed(args) = &last.arguments
            {
                let mut types = args.args.iter().filter_map(|a| match a {
                    GenericArgument::Type(t) => Some(t),
                    _ => None,
                });
                if let (Some(key), Some(value)) = (types.next(), types.next()) {
                    let extra = if last.ident == "HashMap" {
                        parse_quote!(#key: ::core::cmp::Eq + ::core::hash::Hash)
                    } else {
                        parse_quote!(#key: ::core::cmp::Ord)
                    };
                    self.clause.predicates.push(extra);
                    self.visit_type(key);
                    self.visit_type(value);
                    if let Some(hasher) = types.next() {
                        self.clause.predicates.push(parse_quote!(#hasher:
                            ::core::hash::BuildHasher + ::core::default::Default
                            + ::core::marker::Send + ::core::marker::Sync + 'static));
                    }
                    return;
                }
            }
        }
        visit::visit_type(self, ty);
    }
}

/// Infer reflection on generic fields. A recursive field uses the impl we are defining.
pub(super) fn add_bounds(
    input: &mut DeriveInput,
    root: &TokenStream,
    explicit: Option<&LitStr>,
) -> syn::Result<()> {
    let params: HashSet<_> = input
        .generics
        .type_params()
        .map(|p| p.ident.clone())
        .collect();
    if params.is_empty() && input.generics.lifetimes().next().is_none() && explicit.is_none() {
        return Ok(());
    }
    let fields: Vec<_> = match &input.data {
        Data::Struct(data) => data.fields.iter().collect(),
        Data::Enum(data) => data.variants.iter().flat_map(|v| &v.fields).collect(),
        Data::Union(_) => return Ok(()),
    };
    let direct: HashSet<_> = fields
        .iter()
        .filter_map(|field| {
            let Type::Path(p) = &field.ty else {
                return None;
            };
            let id = p.path.get_ident()?;
            params.contains(id).then_some(id.clone())
        })
        .collect();
    let item = &input.ident;
    let bounds = input.generics.make_where_clause();
    bounds
        .predicates
        .push(parse_quote!(Self: ::core::marker::Send + ::core::marker::Sync + 'static));
    if let Some(explicit) = explicit {
        let predicates =
            explicit.parse_with(Punctuated::<WherePredicate, Token![,]>::parse_terminated)?;
        bounds.predicates.extend(predicates);
        return Ok(());
    }
    for field in fields {
        let ty = &field.ty;
        let tokens = ty.to_token_stream();
        let recursive = mentions(tokens.clone(), &|id| id == "Self" || id == item);
        let generic = mentions(tokens.clone(), &|id| params.contains(id));
        if !recursive && !generic {
            continue;
        }
        // `#[reflect(default)]` calls the member type's `Default`. A malformed attribute is
        // reported where the members are parsed.
        let trait_default = Options::parse(&field.attrs, Position::Field)
            .is_ok_and(|o| matches!(o.default, Some(DefaultValue::Trait)));
        if generic && trait_default {
            bounds
                .predicates
                .push(parse_quote!(#ty: ::core::default::Default));
        }
        // A direct payload already has to implement Reflect. Using an indirect recursive
        // family as an additional prerequisite can make otherwise finite impl resolution cycle.
        let plain = matches!(ty, Type::Path(p) if p.path.get_ident().is_some());
        let mut projection = Projection {
            parameters: &params,
            found: false,
        };
        projection.visit_type(ty);
        if !recursive
            && (plain
                || projection.found
                || flat_arguments(ty)
                || mentions(tokens, &|id| params.contains(id) && !direct.contains(id)))
        {
            bounds.predicates.push(parse_quote!(#ty: #root::Reflect));
        } else {
            let mut visitor = ContainerBounds {
                recursive,
                item,
                params: &params,
                root,
                clause: bounds,
            };
            visitor.visit_type(ty);
        }
    }
    Ok(())
}
