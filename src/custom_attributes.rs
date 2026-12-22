//! C# attributes: `#[attribute(Path(arguments, Name = value))]`.
//!
//! Written like in C#, with a binding path or a string for the type, and as
//! many as you like in one list or in several:
//!
//! ```text
//! #[attribute(bs_cordl::Zenject::InjectAttribute(Id = "main", Optional = true))]
//! #[attribute("UnityEngine.RangeAttribute"(0, 1.5), "UnityEngine.HideInInspector")]
//! #[attribute(bs_cordl::UnityEngine::RequireComponent(typeof(bs_cordl::UnityEngine::Rigidbody)))]
//! ```
//!
//! Values are literals, integer expressions, `null`, `typeof(Type)`, arrays of
//! those, and any of them with its C# type: `1 as Zenject::InjectSources`. That
//! is only needed where the parameter does not give the type (`object`). Enum
//! members cannot be named, since neither the build script nor the macro knows
//! their values.
//!
//! On a `get_X`/`set_X` method, `property: ` in front of an attribute puts it on
//! the property, like the `property:` target in C#.

use serde_json::{Value, json};
use syn::ext::IdentExt;
use syn::parse::{Parse, ParseStream, Parser};
use syn::punctuated::Punctuated;
use syn::spanned::Spanned;
use syn::{Expr, ExprLit, ExprPath, Ident, Lit, LitStr, Token, Type};

use crate::attrs::eval_int_expr;
use crate::model::{CustomAttribute, TypeCheck};
use crate::parse::{InheritEntry, entry_to_ref, type_to_ref_string};

/// Whether an attribute is one of the macro's own, to be removed from the
/// emitted code.
pub fn is_helper(attr: &syn::Attribute) -> bool {
    attr.path().is_ident("merge") || attr.path().is_ident("attribute")
}

/// The attributes of an item, and those for the property it is an accessor of.
#[derive(Default)]
pub struct Collected {
    pub own: Vec<CustomAttribute>,
    pub property: Vec<CustomAttribute>,
}

/// Collect every `#[attribute(...)]`, `property:` targets included.
pub fn collect_with_property(
    attrs: &[syn::Attribute],
    checks: &mut Vec<TypeCheck>,
) -> syn::Result<Collected> {
    let mut out = Collected::default();
    for attr in attrs {
        if !attr.path().is_ident("attribute") {
            continue;
        }
        let list = Punctuated::<Written, Token![,]>::parse_terminated
            .parse2(attr.meta.require_list()?.tokens.clone())?;
        if list.is_empty() {
            return Err(syn::Error::new_spanned(
                attr,
                "`attribute` needs a type: `#[attribute(Path(arguments, Name = value))]`",
            ));
        }
        for written in list {
            let target = match written.property {
                Some(_) => &mut out.property,
                None => &mut out.own,
            };
            target.push(written.resolve(checks)?);
        }
    }
    Ok(out)
}

/// Collect every `#[attribute(...)]` of an item that is not a method.
pub fn collect(
    attrs: &[syn::Attribute],
    checks: &mut Vec<TypeCheck>,
) -> syn::Result<Vec<CustomAttribute>> {
    let collected = collect_with_property(attrs, checks)?;
    if !collected.property.is_empty() {
        let attr = attrs.iter().find(|a| a.path().is_ident("attribute"));
        return Err(syn::Error::new(
            attr.map_or_else(proc_macro2::Span::call_site, Spanned::span),
            "`property:` belongs on a `get_X` or `set_X` method",
        ));
    }
    Ok(collected.own)
}

/// One attribute as written.
struct Written {
    /// The `property:` target.
    property: Option<Ident>,
    ty: InheritEntry,
    arguments: Vec<Argument>,
}

struct Argument {
    /// `Name = `, for a field or property.
    name: Option<Ident>,
    value: WrittenValue,
}

/// A value as written.
enum WrittenValue {
    Json(Value),
    TypeOf(InheritEntry),
    Array(Vec<WrittenValue>),
    Typed(Box<WrittenValue>, Box<Type>),
}

impl Parse for Written {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let is_target =
            input.peek(Ident::peek_any) && input.peek2(Token![:]) && !input.peek2(Token![::]);
        let property = if is_target {
            let target = Ident::parse_any(input)?;
            if target != "property" {
                return Err(syn::Error::new(
                    target.span(),
                    format!("unknown attribute target `{target}`; expected `property`"),
                ));
            }
            input.parse::<Token![:]>()?;
            Some(target)
        } else {
            None
        };
        let ty = parse_type(input)?;
        let mut arguments: Vec<Argument> = Vec::new();
        if input.peek(syn::token::Paren) {
            let content;
            syn::parenthesized!(content in input);
            for argument in content.parse_terminated(Argument::parse, Token![,])? {
                if let Some(name) = &argument.name {
                    if arguments.iter().any(|a| a.name.as_ref() == Some(name)) {
                        return Err(syn::Error::new(
                            name.span(),
                            format!("duplicate attribute argument `{name}`"),
                        ));
                    }
                } else if let Some(name) = arguments.last().and_then(|a| a.name.as_ref()) {
                    return Err(syn::Error::new(
                        name.span(),
                        "constructor arguments must come before `Name = value`",
                    ));
                }
                arguments.push(argument);
            }
        }
        Ok(Self {
            property,
            ty,
            arguments,
        })
    }
}

impl Parse for Argument {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let named = input.peek(Ident::peek_any) && input.peek2(Token![=]);
        let name = if named {
            let name = Ident::parse_any(input)?;
            input.parse::<Token![=]>()?;
            Some(name)
        } else {
            None
        };
        Ok(Self {
            name,
            value: input.parse()?,
        })
    }
}

/// An attribute type or the operand of `typeof`: a path or a string.
fn parse_type(input: ParseStream) -> syn::Result<InheritEntry> {
    if input.peek(LitStr) {
        return Ok(InheritEntry::Str(input.parse()?));
    }
    // An expression path, as parentheses after a type path belong to it.
    Ok(InheritEntry::Path(input.parse::<ExprPath>()?))
}

impl Parse for WrittenValue {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let ahead = input.fork();
        let word = Ident::parse_any(&ahead)
            .map(|w| w.to_string())
            .unwrap_or_default();
        // `typeof` is reserved, so it never parses as an expression.
        let value = if word == "typeof" {
            Ident::parse_any(input)?;
            let content;
            syn::parenthesized!(content in input);
            let ty = parse_type(&content)?;
            if !content.is_empty() {
                return Err(content.error("`typeof` takes one type"));
            }
            Self::TypeOf(ty)
        } else if word == "null" {
            Ident::parse_any(input)?;
            Self::Json(Value::Null)
        } else if input.peek(syn::token::Bracket) {
            let content;
            syn::bracketed!(content in input);
            Self::Array(
                content
                    .parse_terminated(Self::parse, Token![,])?
                    .into_iter()
                    .collect(),
            )
        } else {
            // Takes a following `as Type` with it.
            return expression(&input.parse()?);
        };
        if input.parse::<Token![as]>().is_ok() {
            return Ok(Self::Typed(Box::new(value), Box::new(input.parse()?)));
        }
        Ok(value)
    }
}

/// A value that is an ordinary Rust expression.
fn expression(expr: &Expr) -> syn::Result<WrittenValue> {
    let float = |e: &Expr| match e {
        Expr::Lit(ExprLit {
            lit: Lit::Float(f), ..
        }) => Some(f.base10_parse::<f64>()),
        _ => None,
    };
    if let Expr::Cast(cast) = expr {
        return Ok(WrittenValue::Typed(
            Box::new(expression(&cast.expr)?),
            cast.ty.clone(),
        ));
    }
    if let Expr::Lit(ExprLit { lit, .. }) = expr {
        match lit {
            Lit::Str(s) => return Ok(WrittenValue::Json(s.value().into())),
            Lit::Bool(b) => return Ok(WrittenValue::Json(b.value().into())),
            Lit::Char(c) => {
                let mut units = [0; 2];
                let [unit] = c.value().encode_utf16(&mut units) else {
                    return Err(syn::Error::new(
                        c.span(),
                        "this character does not fit in a C# `char`",
                    ));
                };
                let ty = Box::new(syn::parse_quote!(char));
                return Ok(WrittenValue::Typed(
                    Box::new(WrittenValue::Json((*unit).into())),
                    ty,
                ));
            }
            _ => {}
        }
    }
    if let Some(value) = float(expr) {
        return Ok(WrittenValue::Json(value?.into()));
    }
    if let Expr::Unary(syn::ExprUnary {
        op: syn::UnOp::Neg(_),
        expr: inner,
        ..
    }) = expr
        && let Some(value) = float(inner)
    {
        return Ok(WrittenValue::Json((-value?).into()));
    }
    match eval_int_expr(expr) {
        Ok(value) => Ok(WrittenValue::Json(value.into())),
        Err(_) => Err(syn::Error::new_spanned(
            expr,
            "attribute values are literals, `null`, `typeof(Type)` or arrays of them; \
             write an enum member as its number, with `as Path::To::Enum` if the \
             parameter is an `object`",
        )),
    }
}

impl WrittenValue {
    /// The value in the manifest's form.
    fn resolve(self, checks: &mut Vec<TypeCheck>) -> syn::Result<Value> {
        Ok(match self {
            Self::Json(value) => value,
            Self::TypeOf(ty) => json!({
                "type": "System.Type",
                "value": entry_to_ref(&ty, checks)?,
            }),
            Self::Array(elements) => elements
                .into_iter()
                .map(|e| e.resolve(checks))
                .collect::<syn::Result<Vec<_>>>()?
                .into(),
            Self::Typed(value, ty) => json!({
                "type": type_to_ref_string(&ty)?,
                "value": value.resolve(checks)?,
            }),
        })
    }
}

impl Written {
    fn resolve(self, checks: &mut Vec<TypeCheck>) -> syn::Result<CustomAttribute> {
        let mut out = CustomAttribute {
            ty: entry_to_ref(&self.ty, checks)?,
            arguments: Vec::new(),
            named: serde_json::Map::new(),
        };
        for argument in self.arguments {
            let value = argument.value.resolve(checks)?;
            match argument.name {
                Some(name) => {
                    out.named.insert(name.unraw().to_string(), value);
                }
                None => out.arguments.push(value),
            }
        }
        Ok(out)
    }
}
