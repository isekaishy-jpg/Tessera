//! Generated expressions shared by struct fields and variant payloads.

use super::generics::Locals;
use super::implicit_name;
use super::info::{DefaultValue, Options, Position, Tables};
use proc_macro2::TokenStream;
use quote::quote;
use syn::{Fields, Ident, Member, Type};

/// A compound type's fields in declaration order.
pub(super) struct Members {
    /// Rust field names or tuple indices.
    pub(super) members: Vec<Member>,
    /// Bindings used in patterns and staged decoding.
    pub(super) vars: Vec<Ident>,
    /// Concrete Rust types.
    pub(super) types: Vec<Type>,
    /// Names used in schema matching.
    names: Vec<String>,
    /// Each field's reflect attributes and docs.
    options: Vec<Options>,
}

impl Members {
    /// Parse each field's attributes and reject a stable-name collision at its declaration.
    pub(super) fn new(fields: &Fields, locals: &Locals) -> syn::Result<Self> {
        let mut names = Vec::new();
        let mut options = Vec::new();
        for (i, f) in fields.iter().enumerate() {
            let parsed = Options::parse(&f.attrs, Position::Field)?;
            let name = parsed.name.as_ref().map_or_else(
                || {
                    f.ident
                        .as_ref()
                        .map_or_else(|| i.to_string(), implicit_name)
                },
                |n| n.value(),
            );
            if names.contains(&name) {
                return Err(syn::Error::new_spanned(f, "duplicate field name"));
            }
            names.push(name);
            options.push(parsed);
        }
        Ok(Self {
            members: fields.members().collect(),
            vars: (0..names.len())
                .map(|i| locals.ident(&format!("field_{i}")))
                .collect(),
            types: fields.iter().map(|f| f.ty.clone()).collect(),
            names,
            options,
        })
    }

    /// Each field's annotation entry, in field order.
    pub(super) fn info(&self, tables: &mut Tables<'_>) -> Vec<TokenStream> {
        self.options.iter().map(|o| tables.member(o)).collect()
    }

    /// Field metadata built once during type registration.
    pub(super) fn schema(&self, locals: &Locals) -> TokenStream {
        let builder = locals.ident("builder");
        let (t, n) = (&self.types, &self.names);
        quote!(::std::vec![#(#builder.field::<#t>(#n)),*])
    }

    /// Match every field by reference under Rust's ordinary match ergonomics.
    pub(super) fn pattern(&self, ty: &TokenStream) -> TokenStream {
        let (m, v) = (&self.members, &self.vars);
        quote!(#ty { #(#m: #v),* })
    }

    /// The declared default expression of field `i`, if it declares one.
    fn declared(&self, i: usize) -> Option<TokenStream> {
        let t = &self.types[i];
        self.options[i]
            .default
            .as_ref()
            .map(|default| match default {
                DefaultValue::Trait => quote!(<#t as ::core::default::Default>::default()),
                DefaultValue::Path(path) => quote!(#path()),
            })
    }

    /// The value field `i` takes when absent: its declared default, else its type's `missing()`.
    fn absent(&self, i: usize, root: &TokenStream) -> TokenStream {
        let t = &self.types[i];
        match self.declared(i) {
            Some(value) => quote!(::core::result::Result::Ok::<#t, #root::ReflectError>(#value)),
            None => quote!(<#t as #root::Reflect>::missing()),
        }
    }

    /// Statements that store each declared default in the node annotations, for the generated
    /// `declared_defaults`. `variant` is the variant ordinal of a payload.
    pub(super) fn declared_defaults(
        &self,
        items: &TokenStream,
        variant: Option<usize>,
        locals: &Locals,
    ) -> Vec<TokenStream> {
        let [info, schema, node, value] = locals.names(["info", "schema", "node", "value"]);
        let variant = match variant {
            Some(v) => quote!(::core::option::Option::Some(#v)),
            None => quote!(::core::option::Option::None),
        };
        (0..self.types.len())
            .filter_map(|i| {
                let t = &self.types[i];
                let expr = self.declared(i)?;
                Some(quote!(#items::__internal::member_default(
                    #info, #schema, #node, #variant, #i, &{ let #value: #t = #expr; #value }
                );))
            })
            .collect()
    }

    /// Reconstruct a value after all matching source fields have been read. Each member decodes
    /// through `Decoder::member` with its absent value.
    pub(super) fn decode(
        &self,
        ty: &TokenStream,
        root: &TokenStream,
        variant: bool,
        locals: &Locals,
    ) -> TokenStream {
        let [input, member, child, node, ordinal, value] =
            locals.names(["input", "member", "child", "node", "ordinal", "value"]);
        let (m, v, t) = (&self.members, &self.vars, &self.types);
        let idx = 0..v.len();
        let absent: Vec<_> = (0..v.len()).map(|i| self.absent(i, root)).collect();
        let callback = quote!(|#input, #member, #child| {
            match #member {
                #(#idx => {
                    #v = ::core::option::Option::Some(
                        #input.member::<#t>(#child, || #absent)?
                    );
                    ::core::result::Result::Ok(())
                },)*
                _ => ::core::result::Result::Err(
                    #root::ReflectError("invalid target field".into())
                ),
            }
        });
        let visit = if variant {
            quote!(#input.variant_fields(#node, #ordinal, #callback))
        } else {
            quote!(#input.fields(#node, #callback))
        };
        quote!({
            #(let mut #v: ::core::option::Option<#t> = ::core::option::Option::None;)*
            #visit?;
            ::core::result::Result::Ok(#ty {
                #(#m: match #v {
                    ::core::option::Option::Some(#value) => #value,
                    ::core::option::Option::None => (#absent)?,
                }),*
            })
        })
    }

    /// Construct defaults for an added compound field: each member's absent value.
    pub(super) fn default_value(&self, ty: &TokenStream, root: &TokenStream) -> TokenStream {
        let m = &self.members;
        let absent = (0..m.len()).map(|i| self.absent(i, root));
        quote!(::core::result::Result::Ok(#ty { #(#m: (#absent)?),* }))
    }
}
