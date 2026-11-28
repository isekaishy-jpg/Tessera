//! Generate typed logical projections and compiler-checked offsets for fixed record leaves.
use super::{ecs, fields::Members, wire_name};
use proc_macro2::TokenStream;
use quote::quote;
use syn::{Data, DeriveInput, parse_quote};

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
}
/// Expand a struct or enum while preserving its generic constraints.
pub(super) fn expand(mut input: DeriveInput) -> syn::Result<TokenStream> {
    let root = ecs()?;
    let name = &input.ident;
    let stable = wire_name(&input.attrs)?.map(|s| quote!(fn stable_name()->&'static str {#s}));
    for param in input.generics.type_params_mut() {
        param.bounds.push(parse_quote!(#root::Reflect));
    }
    let (ig, tg, wc) = input.generics.split_for_impl();
    let methods = match &input.data {
        Data::Struct(s) => structure(&root, &Members::new(&s.fields)?),
        Data::Enum(e) => enumeration(&root, e)?,
        Data::Union(_) => {
            return Err(syn::Error::new_spanned(
                name,
                "unions cannot derive Reflect",
            ));
        }
    };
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
    } = methods;
    Ok(quote!(
        impl #ig #root::Reflect for #name #tg #wc {
            #stable
            #native
            fn describe(__builder: &mut #root::reflect::SchemaBuilder) -> #root::reflect::Kind {
                #schema
            }
            fn encode(&self, __out: &mut #root::reflect::Encoder<'_>)
                -> #root::reflect::Result<()> {
                #encode
            }
            fn decode(__input: &mut #root::reflect::Decoder<'_, '_>, __node: usize)
                -> #root::reflect::Result<Self> { #decode }
            fn missing()->#root::reflect::Result<Self>{#missing}
            fn child(&self,__step:&#root::reflect::PathStep)
                -> ::core::option::Option<&dyn #root::Reflect>{#read}
            fn child_mut(&mut self, __step: &#root::reflect::PathStep)
                -> ::core::option::Option<&mut dyn #root::Reflect> { #write }
            fn remap(&mut self,__map:&dyn ::core::ops::Fn(#root::Entity)->#root::Entity){#remap}
            #leaf
        }
    ))
}
/// Struct fields can be projected directly without binding unrelated members.
fn structure(root: &TokenStream, fields: &Members) -> Methods {
    let members = &fields.members;
    let schema = fields.schema();
    let ty = quote!(Self);
    let access = |mutable: bool| {
        let indices = 0..members.len();
        let borrow = if mutable { quote!(&mut) } else { quote!(&) };
        quote!(match __step{
            #(#root::reflect::PathStep::Field(#indices)=>
                ::core::option::Option::Some(#borrow self.#members),)*
            _=>::core::option::Option::None,
        })
    };
    let indices = 0..members.len();
    let types = &fields.types;
    Methods {
        native: quote!(
            fn native_field(
                path: &[#root::reflect::PathStep],
            ) -> ::core::option::Option<#root::reflect::NativeField> {
                let (head, rest) = path.split_first()?;
                match head {
                    #(#root::reflect::PathStep::Field(#indices) => {
                        let mut field = <#types as #root::Reflect>::native_field(rest)?;
                        let base = ::core::mem::offset_of!(Self, #members);
                        field.offset = base.checked_add(field.offset)?;
                        ::core::option::Option::Some(field)
                    },)*
                    _ => ::core::option::Option::None,
                }
            }
        ),
        schema: quote!(#root::reflect::Kind::Struct(#schema)),
        encode: quote!(#(__out.item(&self.#members)?;)* ::core::result::Result::Ok(())),
        decode: fields.decode(&ty, root, false),
        missing: fields.default_value(&ty, root),
        read: access(false),
        write: access(true),
        remap: quote!(#(#root::Reflect::remap(&mut self.#members,__map);)*),
        leaf: quote!(),
    }
}
/// Variant payloads share field generation with structs.
fn enumeration(root: &TokenStream, data: &syn::DataEnum) -> syn::Result<Methods> {
    if data.variants.is_empty() {
        return Err(syn::Error::new_spanned(data.enum_token, "empty enum"));
    }
    let mut names = Vec::new();
    let mut schemas = Vec::new();
    let mut enc = Vec::new();
    let mut dec = Vec::new();
    let mut access = Vec::new();
    let mut moving = Vec::new();
    let mut leaves = Vec::new();
    let mut assign = Vec::new();
    let mut defaults = None;
    for (i, v) in data.variants.iter().enumerate() {
        let ident = &v.ident;
        let name = wire_name(&v.attrs)?.map_or_else(|| ident.to_string(), |s| s.value());
        if names.contains(&name) {
            return Err(syn::Error::new_spanned(ident, "duplicate variant name"));
        }
        names.push(name.clone());
        let members = Members::new(&v.fields)?;
        let ty = quote!(Self::#ident);
        let pattern = members.pattern(&ty);
        let fields = members.schema();
        let vars = &members.vars;
        schemas.push(quote!(#root::reflect::Variant{name:#name.to_owned(),fields:#fields}));
        enc.push(quote!(#pattern=>{
            __out.count(#i)?;#(__out.item(#vars)?;)* ::core::result::Result::Ok(())
        }));
        let construct = members.decode(&ty, root, true);
        dec.push(quote!(#i=>#construct));
        let indices = 0..vars.len();
        access.push(
            quote!((#pattern,#root::reflect::PathStep::Variant(#i,index))=>match index{
                #(#indices=>::core::option::Option::Some(#vars),)* _=>::core::option::Option::None,
            }),
        );
        moving.push(quote!(#pattern=>{#(#root::Reflect::remap(#vars,__map);)*}));
        leaves.push(quote!(
            Self::#ident{..} => ::core::option::Option::Some(#root::Value::Enum(#name))
        ));
        if vars.is_empty() {
            assign.push(quote!(#name=>{*self=Self::#ident{};true}));
        }
        if i == 0 {
            defaults = Some(members.default_value(&ty, root));
        }
    }
    let access = quote!(match(self,__step){#(#access,)* _=>::core::option::Option::None});
    Ok(Methods {
        native: quote!(),
        schema: quote!(#root::reflect::Kind::Enum(::std::vec![#(#schemas),*])),
        encode: quote!(match self{#(#enc),*}),
        decode: quote!({let (__variant,__ordinal)=__input.variant(__node)?;
            match __variant {
                #(#dec,)*
                _ => ::core::result::Result::Err(#root::ReflectError("invalid enum index".into())),
            }
        }),
        missing: defaults.unwrap(),
        read: access.clone(),
        write: access,
        remap: quote!(match self{#(#moving),*}),
        leaf: quote!(
            fn leaf(&self)->::core::option::Option<#root::Value<'_>>{match self{#(#leaves),*}}
            fn assign(&mut self,value:#root::Value<'_>)->bool{
                let #root::Value::Enum(name)=value else{return false};
                match name{#(#assign,)* _=>false}
            }
        ),
    })
}
