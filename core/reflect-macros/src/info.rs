//! Reflect attributes and doc comments, parsed once per item, and the static annotation tables
//! the derive emits from them.

use super::generics::Locals;
use super::implicit_name;
use proc_macro2::{Literal, Span, TokenStream};
use quote::{ToTokens, format_ident, quote};
use syn::meta::ParseNestedMeta;
use syn::{Attribute, Expr, ExprLit, Ident, Lit, LitStr, Meta, Token};

/// Every key the derive knows, at any position.
const KEYS: [&str; 11] = [
    "name",
    "bound",
    "script_name",
    "read_only",
    "hidden",
    "min",
    "max",
    "scope",
    "opaque",
    "tag",
    "default",
];

/// A member's declared default.
pub(super) enum DefaultValue {
    /// `#[reflect(default)]`: the member type's `Default`.
    Trait,
    /// `#[reflect(default = path)]`: the function `path`, called with no arguments.
    Path(syn::Path),
}

/// Where an attribute list sits. Each position accepts its own keys.
#[derive(Clone, Copy)]
pub(super) enum Position {
    /// The derived struct or enum.
    Type,
    /// A struct field or variant payload field.
    Field,
    /// An enum variant.
    Variant,
}

impl Position {
    /// Whether `key` may appear at this position.
    fn accepts(self, key: &str) -> bool {
        match self {
            Self::Type => matches!(key, "name" | "bound" | "script_name" | "tag"),
            Self::Field => matches!(
                key,
                "name"
                    | "read_only"
                    | "hidden"
                    | "min"
                    | "max"
                    | "scope"
                    | "opaque"
                    | "tag"
                    | "default"
            ),
            Self::Variant => matches!(key, "name" | "hidden" | "scope" | "tag"),
        }
    }
}

/// One item's reflect attributes and doc text.
#[derive(Default)]
pub(super) struct Options {
    /// Stable wire name.
    pub(super) name: Option<LitStr>,
    /// Replacement for the inferred where predicates (type position only).
    pub(super) bound: Option<LitStr>,
    /// Script name override (type position only).
    script_name: Option<String>,
    /// Scripts may read but not write.
    read_only: bool,
    /// Scripts do not see the item.
    hidden: bool,
    /// Inclusive bounds from `min` and `max`.
    range: Option<(f64, f64)>,
    /// `Scope` constants to unite; empty means every context.
    scope: Vec<Ident>,
    /// Scripts receive an opaque value.
    opaque: bool,
    /// Tag keys and values in declaration order.
    tags: Vec<(String, String)>,
    /// Doc comment text.
    doc: String,
    /// The member's declared default (field position only).
    pub(super) default: Option<DefaultValue>,
}

impl Options {
    /// Parse every `#[reflect(..)]` and literal `#[doc]` attribute of one item. Each key except
    /// `tag` appears at most once per item; `tag(..)` may repeat, each tag key once.
    pub(super) fn parse(attrs: &[Attribute], position: Position) -> syn::Result<Self> {
        let mut options = Self::default();
        let mut seen = Vec::new();
        let mut min = None;
        let mut max = None;
        for attr in attrs.iter().filter(|a| a.path().is_ident("reflect")) {
            attr.parse_nested_meta(|m| {
                let key = m.path.get_ident().map(Ident::to_string).unwrap_or_default();
                if !KEYS.contains(&key.as_str()) {
                    let path = m.path.to_token_stream();
                    return Err(m.error(format!("unknown reflect attribute {path}")));
                }
                if key != "tag" && seen.contains(&key) {
                    return Err(m.error(format!("repeated reflect attribute {key}")));
                }
                if !position.accepts(&key) {
                    return Err(m.error("reflect attribute not valid here"));
                }
                match key.as_str() {
                    "name" => {
                        let lit: LitStr = m.value()?.parse()?;
                        if lit.value().is_empty() {
                            return Err(m.error("empty wire name"));
                        }
                        options.name = Some(lit);
                    }
                    "bound" => options.bound = Some(m.value()?.parse()?),
                    "script_name" => {
                        let lit: LitStr = m.value()?.parse()?;
                        if !is_identifier(&lit.value()) {
                            return Err(syn::Error::new(
                                lit.span(),
                                "script name must be an ASCII identifier",
                            ));
                        }
                        options.script_name = Some(lit.value());
                    }
                    "read_only" => options.read_only = true,
                    "hidden" => options.hidden = true,
                    "opaque" => options.opaque = true,
                    "min" => min = Some(bound(&m)?),
                    "max" => max = Some(bound(&m)?),
                    "scope" => options.scope = scope(&m)?,
                    "default" => {
                        options.default = Some(if m.input.peek(Token![=]) {
                            DefaultValue::Path(m.value()?.parse()?)
                        } else {
                            DefaultValue::Trait
                        });
                    }
                    _ => tag(&m, &mut options.tags)?,
                }
                seen.push(key);
                Ok(())
            })?;
        }
        options.range = match (min, max) {
            (None, None) => None,
            (Some((lo, _)), Some((hi, span))) if lo > hi => {
                return Err(syn::Error::new(span, "min is greater than max"));
            }
            (Some((lo, _)), Some((hi, _))) => Some((lo, hi)),
            (Some((_, span)), None) | (None, Some((_, span))) => {
                return Err(syn::Error::new(span, "min and max must be given together"));
            }
        };
        options.doc = doc(attrs);
        Ok(options)
    }

    /// The script name: the override, or the ident without its raw prefix, or none for an ident
    /// that is not an ASCII identifier.
    pub(super) fn script_name(&self, ident: &Ident) -> String {
        if let Some(name) = &self.script_name {
            return name.clone();
        }
        let name = implicit_name(ident);
        if is_identifier(&name) {
            name
        } else {
            String::new()
        }
    }
}

/// One finite `min` or `max` bound and its span. Integers must convert to `f64` exactly.
fn bound(m: &ParseNestedMeta<'_>) -> syn::Result<(f64, Span)> {
    let input = m.value()?;
    let negative = input.parse::<Option<Token![-]>>()?.is_some();
    let lit: Lit = input.parse()?;
    let span = lit.span();
    let magnitude = match &lit {
        Lit::Int(int) => {
            let exact: i128 = int.base10_parse()?;
            let value = exact as f64;
            if value as i128 != exact {
                return Err(syn::Error::new(span, "integer bound is not exact as f64"));
            }
            value
        }
        Lit::Float(float) => float.base10_parse()?,
        _ => return Err(syn::Error::new(span, "range bound must be a number")),
    };
    let value = if negative { -magnitude } else { magnitude };
    if !value.is_finite() {
        return Err(syn::Error::new(span, "range bound must be finite"));
    }
    Ok((value, span))
}

/// `Scope` constants from `scope = "server|client"`.
fn scope(m: &ParseNestedMeta<'_>) -> syn::Result<Vec<Ident>> {
    let lit: LitStr = m.value()?.parse()?;
    lit.value()
        .split('|')
        .map(|name| {
            let constant = match name.trim() {
                "server" => "SERVER",
                "client" => "CLIENT",
                "editor" => "EDITOR",
                "mods" => "MODS",
                "" => return Err(syn::Error::new(lit.span(), "empty scope name")),
                other => {
                    return Err(syn::Error::new(
                        lit.span(),
                        format!("unknown scope {other}"),
                    ));
                }
            };
            Ok(format_ident!("{constant}"))
        })
        .collect()
}

/// Add the keys of one `tag(key = "value", ..)` to the item's tags.
fn tag(m: &ParseNestedMeta<'_>, tags: &mut Vec<(String, String)>) -> syn::Result<()> {
    m.parse_nested_meta(|t| {
        let key = t
            .path
            .get_ident()
            .map(Ident::to_string)
            .ok_or_else(|| t.error("tag key must be an identifier"))?;
        if tags.iter().any(|(k, _)| *k == key) {
            return Err(t.error("repeated tag key"));
        }
        let value: LitStr = t.value()?.parse()?;
        tags.push((key, value.value()));
        Ok(())
    })
}

/// Literal doc fragments joined by newlines, line ends trimmed, blank edges dropped and the
/// indentation common to the non-blank lines removed. Non-literal values are skipped.
fn doc(attrs: &[Attribute]) -> String {
    let fragments: Vec<String> = attrs
        .iter()
        .filter(|a| a.path().is_ident("doc"))
        .filter_map(|a| match &a.meta {
            Meta::NameValue(nv) => match &nv.value {
                Expr::Lit(ExprLit {
                    lit: Lit::Str(s), ..
                }) => Some(s.value()),
                _ => None,
            },
            _ => None,
        })
        .collect();
    let joined = fragments.join("\n");
    let lines: Vec<&str> = joined.lines().map(str::trim_end).collect();
    let (Some(first), Some(last)) = (
        lines.iter().position(|l| !l.is_empty()),
        lines.iter().rposition(|l| !l.is_empty()),
    ) else {
        return String::new();
    };
    let lines = &lines[first..=last];
    let indent = lines
        .iter()
        .filter(|l| !l.is_empty())
        .map(|l| l.chars().take_while(|c| c.is_whitespace()).count())
        .min()
        .unwrap_or(0);
    lines
        .iter()
        .map(|l| {
            &l[l.chars()
                .take(indent)
                .map(char::len_utf8)
                .sum::<usize>()
                .min(l.len())..]
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Whether `name` matches `[A-Za-z_][A-Za-z0-9_]*`, the rule `tessera_reflect` applies.
fn is_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The static tables of one generated `fn info()`. Each array is its own `static`, because a
/// borrowed temporary passed to a const fn is not extended to `'static`.
pub(super) struct Tables<'a> {
    /// Path prefix of the reflection items.
    items: TokenStream,
    /// Names disjoint from the input's generic parameters.
    locals: &'a Locals,
    /// Static declarations so far.
    decls: TokenStream,
    /// Next table number.
    count: usize,
}

impl<'a> Tables<'a> {
    /// No tables yet.
    pub(super) fn new(items: &TokenStream, locals: &'a Locals) -> Self {
        Self {
            items: items.clone(),
            locals,
            decls: TokenStream::new(),
            count: 0,
        }
    }

    /// Declare a static array of `ty` and return its name.
    fn array(&mut self, ty: &str, values: Vec<TokenStream>) -> Ident {
        let name = self.locals.constant(&format!("TABLE_{}", self.count));
        self.count += 1;
        let items = &self.items;
        let ty = format_ident!("{ty}");
        let n = values.len();
        self.decls
            .extend(quote!(static #name: [#items::#ty; #n] = [#(#values),*];));
        name
    }

    /// Declare an item's tag table.
    fn tags(&mut self, options: &Options) -> Ident {
        let items = &self.items;
        let values = options
            .tags
            .iter()
            .map(|(k, v)| quote!(#items::__internal::tag(#k, #v)))
            .collect();
        self.array("Tag", values)
    }

    /// The scope expression: every context, or the union of the named constants.
    fn scope(&self, options: &Options) -> TokenStream {
        let items = &self.items;
        let Some((first, rest)) = options.scope.split_first() else {
            return quote!(#items::Scope::ALL);
        };
        quote!(#items::Scope::#first #(.union(#items::Scope::#rest))*)
    }

    /// A member's annotations.
    pub(super) fn member(&mut self, options: &Options) -> TokenStream {
        let tags = self.tags(options);
        let scope = self.scope(options);
        let items = &self.items;
        let range = match options.range {
            Some((lo, hi)) => {
                let (lo, hi) = (float(lo), float(hi));
                quote!(::core::option::Option::Some((#lo, #hi)))
            }
            None => quote!(::core::option::Option::None),
        };
        let Options {
            doc,
            read_only,
            hidden,
            opaque,
            ..
        } = options;
        quote!(#items::__internal::member(
            #doc, #read_only, #hidden, #range, #scope, #opaque, &#tags
        ))
    }

    /// A variant's annotations and those of its payload fields.
    pub(super) fn variant(&mut self, options: &Options, fields: Vec<TokenStream>) -> TokenStream {
        let tags = self.tags(options);
        let fields = self.array("MemberInfo", fields);
        let scope = self.scope(options);
        let items = &self.items;
        let Options { doc, hidden, .. } = options;
        quote!(#items::__internal::variant(#doc, #hidden, #scope, &#tags, &#fields))
    }

    /// The `fn info()` returning the type's node annotations.
    pub(super) fn finish(
        mut self,
        name: &str,
        options: &Options,
        members: Vec<TokenStream>,
        variants: Vec<TokenStream>,
    ) -> TokenStream {
        let members = self.array("MemberInfo", members);
        let variants = self.array("VariantInfo", variants);
        let tags = self.tags(options);
        let info = self.locals.constant("INFO");
        let Self { items, decls, .. } = self;
        let doc = &options.doc;
        quote!(
            fn info() -> &'static #items::NodeInfo {
                #decls
                static #info: #items::NodeInfo = #items::__internal::node(
                    #name, #doc, &#members, &#variants, &#tags
                );
                &#info
            }
        )
    }
}

/// An `f64` literal, sign included.
fn float(value: f64) -> TokenStream {
    let magnitude = Literal::f64_suffixed(value.abs());
    if value.is_sign_negative() {
        quote!(-#magnitude)
    } else {
        quote!(#magnitude)
    }
}
