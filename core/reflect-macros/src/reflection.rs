//! Generate typed logical projections and compiler-checked offsets for fixed record leaves.

use super::fields::Members;
use super::generics::{self, Locals};
use super::info::{Options, Position, Tables};
use super::{implicit_name, paths};
use proc_macro2::TokenStream;
use quote::quote;
use syn::{Data, DataEnum, DeriveInput};

/// Expressions inserted in the Reflect implementation.
struct Methods {
    /// Schema description.
    schema: TokenStream,
    /// Physical leaf lookup for fixed-size struct members.
    native: TokenStream,
    /// Logical encoder.
    encode: TokenStream,
    /// Typed constructor.
    decode: TokenStream,
    /// Initial value for an added field.
    missing: TokenStream,
    /// Immutable traversal.
    read: TokenStream,
    /// Exclusive traversal.
    write: TokenStream,
    /// Entity-handle visitor.
    remap: TokenStream,
    /// Variant-name access when reflecting an enum.
    leaf: TokenStream,
    /// Statements storing each declared member default.
    defaults: Vec<TokenStream>,
}

/// Expand a struct or enum while preserving its generic constraints.
pub(super) fn expand(mut input: DeriveInput) -> syn::Result<TokenStream> {
    let (root, items) = paths()?;
    let locals = Locals::new(&input.generics);
    let options = Options::parse(&input.attrs, Position::Type)?;
    generics::add_bounds(&mut input, &root, options.bound.as_ref())?;
    let name = &input.ident;
    let script = options.script_name(name);
    let stable = options
        .name
        .as_ref()
        .map(|s| quote!(fn stable_name() -> &'static ::core::primitive::str { #s }));
    let [builder, out, source, node, step, map] =
        locals.names(["builder", "out", "input", "node", "step", "map"]);
    let (ig, tg, wc) = input.generics.split_for_impl();
    let mut tables = Tables::new(&items, &locals);
    let (methods, members, variants) = match &input.data {
        Data::Struct(s) => {
            let fields = Members::new(&s.fields, &locals)?;
            let members = fields.info(&mut tables);
            (
                structure(&root, &items, &fields, &locals),
                members,
                Vec::new(),
            )
        }
        Data::Enum(e) => {
            let (methods, variants) = enumeration(&root, &items, e, &locals, &mut tables)?;
            (methods, Vec::new(), variants)
        }
        Data::Union(_) => {
            return Err(syn::Error::new_spanned(
                name,
                "unions cannot derive Reflect",
            ));
        }
    };
    let info = tables.finish(&script, &options, members, variants);
    let Methods {
        schema,
        native,
        encode,
        decode,
        missing,
        read,
        write,
        remap,
        leaf,
        defaults,
    } = methods;
    let defaults = (!defaults.is_empty()).then(|| {
        let [info, schema, node] = locals.names(["info", "schema", "node"]);
        quote!(
            fn declared_defaults(
                #info: &mut #items::NodeInfo,
                #schema: &#items::Schema,
                #node: ::core::primitive::usize,
            ) {
                #(#defaults)*
            }
        )
    });
    Ok(quote!(
        impl #ig #root::Reflect for #name #tg #wc {
            #stable
            #info
            #defaults
            #native
            fn describe(#builder: &mut #items::SchemaBuilder) -> #items::Kind {
                #schema
            }

            fn encode(
                &self,
                #out: &mut #items::Encoder<'_>,
            ) -> #items::Result<()> {
                #encode
            }

            fn decode(
                #source: &mut #items::Decoder<'_, '_>,
                #node: ::core::primitive::usize,
            ) -> #items::Result<Self> {
                #decode
            }

            fn missing() -> #items::Result<Self> {
                #missing
            }

            fn child(
                &self,
                #step: &#items::PathStep,
            ) -> ::core::option::Option<&dyn #root::Reflect> {
                #read
            }

            fn child_mut(
                &mut self,
                #step: &#items::PathStep,
            ) -> ::core::option::Option<&mut dyn #root::Reflect> {
                #write
            }

            fn remap(
                &mut self,
                #map: &dyn ::core::ops::Fn(#root::Entity) -> #root::Entity,
            ) -> #items::Result<()> {
                #items::EntityMapper::apply(self, #map)
            }

            fn remap_with(
                &mut self,
                #map: &#items::EntityMapper<'_>,
            ) -> #items::Result<()> {
                #remap
                ::core::result::Result::Ok(())
            }
            #leaf
        }
    ))
}

/// Struct fields can be projected directly without binding unrelated members.
fn structure(
    root: &TokenStream,
    items: &TokenStream,
    fields: &Members,
    locals: &Locals,
) -> Methods {
    let [step, out, map, path, head, rest, field, base] = locals.names([
        "step", "out", "map", "path", "head", "rest", "field", "base",
    ]);
    let members = &fields.members;
    let schema = fields.schema(locals);
    let ty = quote!(Self);
    let access = |mutable: bool| {
        let indices = 0..members.len();
        let borrow = if mutable { quote!(&mut) } else { quote!(&) };
        quote!(match #step {
            #(#items::PathStep::Field(#indices) =>
                ::core::option::Option::Some(#borrow self.#members),)*
            _ => ::core::option::Option::None,
        })
    };
    let indices = 0..members.len();
    let types = &fields.types;
    Methods {
        native: quote!(
            fn native_field(
                #path: &[#items::PathStep],
            ) -> ::core::option::Option<#items::NativeField> {
                let (#head, #rest) = #path.split_first()?;
                match #head {
                    #(#items::PathStep::Field(#indices) => {
                        let mut #field = <#types as #root::Reflect>::native_field(#rest)?;
                        let #base = ::core::mem::offset_of!(Self, #members);
                        #field.offset = #base.checked_add(#field.offset)?;
                        ::core::option::Option::Some(#field)
                    },)*
                    _ => ::core::option::Option::None,
                }
            }
        ),
        schema: quote!(#items::Kind::Struct(#schema)),
        encode: quote!(#(#out.item(&self.#members)?;)* ::core::result::Result::Ok(())),
        decode: fields.decode(&ty, root, false, locals),
        missing: fields.default_value(&ty, root),
        read: access(false),
        write: access(true),
        remap: quote!(#(#map.visit(&mut self.#members)?;)*),
        leaf: quote!(),
        defaults: fields.declared_defaults(items, None, locals),
    }
}

/// Variant payloads share field generation with structs. Also returns each variant's annotation
/// entry, in variant order.
fn enumeration(
    root: &TokenStream,
    items: &TokenStream,
    data: &DataEnum,
    locals: &Locals,
    tables: &mut Tables<'_>,
) -> syn::Result<(Methods, Vec<TokenStream>)> {
    let [
        step,
        out,
        source,
        node,
        map,
        variant,
        ordinal,
        index,
        value,
        key,
    ] = locals.names([
        "step", "out", "input", "node", "map", "variant", "ordinal", "index", "value", "key",
    ]);
    if data.variants.is_empty() {
        return Err(syn::Error::new_spanned(data.enum_token, "empty enum"));
    }
    let mut names = Vec::new();
    let mut legacy = Vec::new();
    let mut schemas = Vec::new();
    let mut enc = Vec::new();
    let mut dec = Vec::new();
    let mut access = Vec::new();
    let mut moving = Vec::new();
    let mut leaves = Vec::new();
    let mut assign = Vec::new();
    let mut defaults = None;
    let mut declared = Vec::new();
    let mut infos = Vec::new();
    for (i, v) in data.variants.iter().enumerate() {
        let ident = &v.ident;
        let options = Options::parse(&v.attrs, Position::Variant)?;
        let name = if let Some(explicit) = &options.name {
            explicit.value()
        } else {
            let wire = implicit_name(ident);
            let previous = ident.to_string();
            if wire != previous {
                legacy.push(quote!((#previous, #i)));
            }
            wire
        };
        if names.contains(&name) {
            return Err(syn::Error::new_spanned(ident, "duplicate variant name"));
        }
        names.push(name.clone());
        let members = Members::new(&v.fields, locals)?;
        let field_info = members.info(tables);
        declared.extend(members.declared_defaults(items, Some(i), locals));
        infos.push(tables.variant(&options, field_info));
        let ty = quote!(Self::#ident);
        let pattern = members.pattern(&ty);
        let fields = members.schema(locals);
        let vars = &members.vars;
        schemas.push(quote!(#items::Variant { name: #name.to_owned(), fields: #fields }));
        enc.push(quote!(#pattern => {
            #out.count(#i)?;
            #(#out.item(#vars)?;)*
            ::core::result::Result::Ok(())
        }));
        let construct = members.decode(&ty, root, true, locals);
        dec.push(quote!(#i => #construct));
        let indices = 0..vars.len();
        access.push(
            quote!((#pattern, #items::PathStep::Variant(#i, #index)) => match #index {
                #(#indices => ::core::option::Option::Some(#vars),)*
                _ => ::core::option::Option::None,
            }),
        );
        moving.push(quote!(#pattern => { #(#map.visit(#vars)?;)* }));
        leaves.push(quote!(
            Self::#ident { .. } => ::core::option::Option::Some(#root::Value::Enum(#name))
        ));
        if vars.is_empty() {
            assign.push(quote!(#name => {
                *self = Self::#ident {};
                true
            }));
        }
        if i == 0 {
            defaults = Some(members.default_value(&ty, root));
        }
    }
    let access = quote!(match (self, #step) {
        #(#access,)*
        _ => ::core::option::Option::None,
    });
    let aliases = (!legacy.is_empty()).then(|| {
        quote!(
            fn legacy_variant_names() -> &'static [
                (&'static ::core::primitive::str, ::core::primitive::usize)
            ] {
                &[#(#legacy),*]
            }
        )
    });
    let methods = Methods {
        native: quote!(),
        schema: quote!(#items::Kind::Enum(::std::vec![#(#schemas),*])),
        encode: quote!(match self { #(#enc),* }),
        decode: quote!({
            let (#variant, #ordinal) = #source.variant(#node)?;
            match #variant {
                #(#dec,)*
                _ => ::core::result::Result::Err(#root::ReflectError("invalid enum index".into())),
            }
        }),
        missing: defaults.unwrap(),
        read: access.clone(),
        write: access,
        remap: quote!(match self { #(#moving),* };),
        leaf: quote!(
            #aliases
            fn leaf(&self) -> ::core::option::Option<#root::Value<'_>> {
                match self { #(#leaves),* }
            }

            fn assign(&mut self, #value: #root::Value<'_>) -> ::core::primitive::bool {
                let #root::Value::Enum(#key) = #value else {
                    return false;
                };
                match #key {
                    #(#assign,)*
                    _ => false,
                }
            }
        ),
        defaults: declared,
    };
    Ok((methods, infos))
}
