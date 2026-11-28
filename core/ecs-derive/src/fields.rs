//! Generated expressions shared by struct fields and variant payloads.
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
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
    pub(super) fn new(fields: &Fields) -> syn::Result<Self> {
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
                .map(|i| format_ident!("__tessera_field_{i}"))
                .collect(),
            types: fields.iter().map(|f| f.ty.clone()).collect(),
            names,
        })
    }
    /// Field metadata built once during type registration.
    pub(super) fn schema(&self) -> TokenStream {
        let (t, n) = (&self.types, &self.names);
        quote!(::std::vec![#(__builder.field::<#t>(#n)),*])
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
    ) -> TokenStream {
        let (m, v, t) = (&self.members, &self.vars, &self.types);
        let idx = 0..v.len();
        let callback = quote!(|__input,__member,__child| {
            match __member {
                #(#idx => {
                    #v = ::core::option::Option::Some(__input.item::<#t>(__child)?);
                    ::core::result::Result::Ok(())
                },)*
                _ => ::core::result::Result::Err(
                    #root::ReflectError("invalid target field".into())
                ),
            }
        });
        let visit = if variant {
            quote!(__input.variant_fields(__node,__ordinal,#callback))
        } else {
            quote!(__input.fields(__node,#callback))
        };
        quote!({
            #(let mut #v: ::core::option::Option<#t> = ::core::option::Option::None;)*
            #visit?;
            ::core::result::Result::Ok(#ty {
                #(#m: match #v {
                    ::core::option::Option::Some(value) => value,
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
