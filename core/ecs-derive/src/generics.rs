//! Derive-time field obligations and identifiers for generated bindings.
use proc_macro2::{Ident, Span, TokenStream, TokenTree};
use quote::{ToTokens, format_ident};
use std::collections::HashSet;
use syn::{
    Data, DeriveInput, GenericArgument, GenericParam, Generics, PathArguments, Type, parse_quote,
};

/// Private binding prefix disjoint from the input's complete generic namespace.
pub(super) struct Locals(String);

impl Locals {
    /// Choose a prefix that remains fresh even when the input already uses our usual prefix.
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
        while parameters
            .iter()
            .any(|id| id.trim_start_matches("r#").starts_with(&prefix))
        {
            prefix.push('_');
        }
        Self(prefix)
    }

    /// Name one generated argument, local or staged field.
    pub(super) fn ident(&self, role: &str) -> Ident {
        format_ident!("{}{role}", self.0, span = Span::mixed_site())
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

/// Associated types have their own obligations even if the owning parameter is reflected.
struct Projection<'a> {
    /// Type parameters declared by this derive input.
    parameters: &'a HashSet<Ident>,
    /// A qualified associated type or a path rooted at a type parameter was seen.
    found: bool,
}

impl<'ast> syn::visit::Visit<'ast> for Projection<'_> {
    fn visit_type_path(&mut self, path: &'ast syn::TypePath) {
        self.found |= path.qself.is_some()
            || (path.path.segments.len() > 1
                && self.parameters.contains(&path.path.segments[0].ident));
        if !self.found {
            syn::visit::visit_type_path(self, path);
        }
    }
}

/// Infer reflection on generic fields. A recursive field uses the impl we are defining.
pub(super) fn add_bounds(input: &mut DeriveInput, root: &TokenStream) {
    let params: HashSet<_> = input
        .generics
        .type_params()
        .map(|p| p.ident.clone())
        .collect();
    if params.is_empty() && input.generics.lifetimes().next().is_none() {
        return;
    }
    let fields: Vec<_> = match &input.data {
        Data::Struct(data) => data.fields.iter().map(|f| &f.ty).collect(),
        Data::Enum(data) => data
            .variants
            .iter()
            .flat_map(|v| &v.fields)
            .map(|f| &f.ty)
            .collect(),
        Data::Union(_) => return,
    };
    let direct: HashSet<_> = fields
        .iter()
        .filter_map(|ty| {
            let Type::Path(p) = ty else { return None };
            let id = p.path.get_ident()?;
            params.contains(id).then_some(id.clone())
        })
        .collect();
    let item = &input.ident;
    let bounds = input.generics.make_where_clause();
    bounds
        .predicates
        .push(parse_quote!(Self: ::core::marker::Send + ::core::marker::Sync + 'static));
    for ty in fields {
        let tokens = ty.to_token_stream();
        if !mentions(tokens.clone(), &|id| params.contains(id))
            || mentions(tokens.clone(), &|id| id == "Self" || id == item)
        {
            continue;
        }
        // A direct payload already has to implement Reflect. Using an indirect recursive
        // family as an additional prerequisite can make otherwise finite impl resolution cycle.
        let plain = matches!(ty, Type::Path(p) if p.path.get_ident().is_some());
        let mut projection = Projection {
            parameters: &params,
            found: false,
        };
        syn::visit::Visit::visit_type(&mut projection, ty);
        if plain
            || projection.found
            || flat_arguments(ty)
            || mentions(tokens, &|id| params.contains(id) && !direct.contains(id))
        {
            bounds.predicates.push(parse_quote!(#ty: #root::Reflect));
        }
    }
}
