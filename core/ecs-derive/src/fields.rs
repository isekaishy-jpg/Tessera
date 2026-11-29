//! Generated expressions shared by struct fields and variant payloads.
use super::generics::Locals;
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
}
impl Members {
    /// Parse stable names and reject a collision at its declaration.
    pub(super) fn new(fields: &Fields, locals: &Locals) -> syn::Result<Self> {
        let mut names = Vec::new();
        for (i, f) in fields.iter().enumerate() {
            let name = super::wire_name(&f.attrs)?
                .map(|n| n.value())
                .unwrap_or_else(|| {
                    f.ident.as_ref().map_or_else(
                        || i.to_string(),
                        |id| id.to_string().trim_start_matches("r#").to_owned(),
                    )
                });
            if names.contains(&name) {
                return Err(syn::Error::new_spanned(f, "duplicate field name"));
            }
            names.push(name);
        }
        Ok(Self {
            members: fields.members().collect(),
            vars: (0..names.len())
                .map(|i| locals.ident(&format!("field_{i}")))
                .collect(),
            types: fields.iter().map(|f| f.ty.clone()).collect(),
            names,
        })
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
        quote!(#ty {#(#m:#v),*})
    }
    /// Reconstruct a value after all matching source fields have been read.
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
        let callback = quote!(|#input,#member,#child| {
            match #member {
                #(#idx => {
                    #v = ::core::option::Option::Some(#input.item::<#t>(#child)?);
                    ::core::result::Result::Ok(())
                },)*
                _ => ::core::result::Result::Err(
                    #root::ReflectError("invalid target field".into())
                ),
            }
        });
        let visit = if variant {
            quote!(#input.variant_fields(#node,#ordinal,#callback))
        } else {
            quote!(#input.fields(#node,#callback))
        };
        quote!({
            #(let mut #v: ::core::option::Option<#t> = ::core::option::Option::None;)*
            #visit?;
            ::core::result::Result::Ok(#ty {
                #(#m: match #v {
                    ::core::option::Option::Some(#value) => #value,
                    ::core::option::Option::None => <#t as #root::Reflect>::missing()?,
                }),*
            })
        })
    }
    /// Construct defaults for an added compound field.
    pub(super) fn default_value(&self, ty: &TokenStream, root: &TokenStream) -> TokenStream {
        let (m, t) = (&self.members, &self.types);
        quote!(::core::result::Result::Ok(#ty {#(#m:<#t as #root::Reflect>::missing()?),*}))
    }
}
