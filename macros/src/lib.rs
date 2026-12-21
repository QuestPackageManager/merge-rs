//! Procedural macros for [merge-rs](https://github.com/QuestPackageManager/merge-rs).
//!
//! * `#[derive(CustomType)]` declares an il2cpp type; it registers a
//!   `TypeSchema` into `merge_rs::registry::TYPES` (link-time, via linkme
//!   distributed slices) and implements `merge_rs::MergeNamed`.
//! * `#[merge_impl]` on an impl block registers the `#[merge_method]`-tagged
//!   methods into `merge_rs::registry::METHODS`, attached to their type
//!   through `MergeNamed`.
//!
//! Nothing here runs at runtime: everything is const data, serialized into
//! a `merge_types.json` manifest by `merge_rs::emit_manifest_main!`.

use proc_macro::TokenStream;
use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::{format_ident, quote};
use syn::ext::IdentExt;
use syn::parse::{Parse, ParseStream};
use syn::punctuated::Punctuated;
use syn::spanned::Spanned;
use syn::{
    Data, DeriveInput, Field, Fields, FnArg, Ident, ImplItem, ItemImpl, Lit, Pat, PatType,
    ReturnType, Token, Type, parse_macro_input,
};

// ---------------------------------------------------------------------------
// Attribute parsing: `#[merge(key = value, ...)]`
// ---------------------------------------------------------------------------

struct Kv {
    key: Ident,
    value: Value,
}

enum Value {
    Str(syn::LitStr),
    Bool(syn::LitBool),
    /// Any expression: an integer literal or a const expression like
    /// `0x6 | 0x80`, emitted into the schema as-is.
    Num(syn::Expr),
    Array(syn::ExprArray),
}

impl Parse for Kv {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        // `type` is a keyword, so parse keys with syn's "any identifier".
        let key = Ident::parse_any(input)?;
        input.parse::<Token![=]>()?;
        let value = {
            let expr: syn::Expr = input.parse()?;
            match &expr {
                syn::Expr::Lit(syn::ExprLit {
                    lit: Lit::Str(s), ..
                }) => Value::Str(s.clone()),
                syn::Expr::Lit(syn::ExprLit {
                    lit: Lit::Bool(b), ..
                }) => Value::Bool(b.clone()),
                syn::Expr::Array(a) => Value::Array(a.clone()),
                // Integer literals, paths to consts, and const expressions
                // (`0x6 | 0x80`) all go through as numbers; type checking
                // happens in the expanded code.
                syn::Expr::Lit(syn::ExprLit {
                    lit: Lit::Int(_), ..
                })
                | syn::Expr::Binary(_)
                | syn::Expr::Unary(_)
                | syn::Expr::Group(_)
                | syn::Expr::Paren(_)
                | syn::Expr::Path(_) => Value::Num(expr.clone()),
                other => {
                    return Err(syn::Error::new_spanned(
                        other,
                        "expected a string, integer expression, bool, or array of strings",
                    ));
                }
            }
        };
        Ok(Self { key, value })
    }
}

/// The parsed entries of one or more merged attributes. `take_*` consumes a
/// key; whatever remains after all takes is rejected, so typos are errors.
struct Kvs {
    entries: Vec<Kv>,
}

impl Kvs {
    /// Collect every `#[name(...)]` attribute on an item into one set.
    fn collect(attrs: &[syn::Attribute], name: &str) -> syn::Result<Self> {
        let mut entries = Vec::new();
        for attr in attrs {
            if attr.path().is_ident(name) {
                let nested = attr.parse_args_with(Punctuated::<Kv, Token![,]>::parse_terminated)?;
                entries.extend(nested);
            }
        }
        for i in 0..entries.len() {
            for j in (i + 1)..entries.len() {
                if entries[i].key == entries[j].key {
                    return Err(syn::Error::new(
                        entries[j].key.span(),
                        format!("duplicate `{}` option", entries[i].key),
                    ));
                }
            }
        }
        Ok(Self { entries })
    }

    /// Remove the entry for the first matching name.
    fn take(&mut self, key: &str) -> Option<Kv> {
        let pos = self.entries.iter().position(|e| e.key == key)?;
        Some(self.entries.remove(pos))
    }

    fn take_str(&mut self, key: &str) -> syn::Result<Option<syn::LitStr>> {
        match self.take(key) {
            Some(kv) => match kv.value {
                Value::Str(s) => Ok(Some(s)),
                _ => Err(syn::Error::new(
                    kv.key.span(),
                    format!("`{key}` must be a string literal"),
                )),
            },
            None => Ok(None),
        }
    }

    fn take_num(&mut self, key: &str) -> syn::Result<Option<syn::Expr>> {
        Ok(match self.take(key) {
            Some(kv) => match kv.value {
                Value::Num(e) => Some(e),
                _ => {
                    return Err(syn::Error::new(
                        kv.key.span(),
                        format!("`{key}` must be an integer expression"),
                    ));
                }
            },
            None => None,
        })
    }

    fn take_bool(&mut self, key: &str) -> syn::Result<Option<bool>> {
        match self.take(key) {
            Some(kv) => match kv.value {
                Value::Bool(b) => Ok(Some(b.value())),
                _ => Err(syn::Error::new(
                    kv.key.span(),
                    format!("`{key}` must be `true` or `false`"),
                )),
            },
            None => Ok(None),
        }
    }

    fn take_str_array(&mut self, key: &str) -> syn::Result<Option<Vec<syn::LitStr>>> {
        match self.take(key) {
            Some(kv) => match kv.value {
                Value::Array(arr) => {
                    let mut out = Vec::new();
                    for elem in &arr.elems {
                        match elem {
                            syn::Expr::Lit(syn::ExprLit {
                                lit: Lit::Str(s), ..
                            }) => out.push(s.clone()),
                            other => {
                                return Err(syn::Error::new_spanned(
                                    other,
                                    format!("`{key}` must be an array of string literals"),
                                ));
                            }
                        }
                    }
                    Ok(Some(out))
                }
                _ => Err(syn::Error::new(
                    kv.key.span(),
                    format!("`{key}` must be an array of string literals"),
                )),
            },
            None => Ok(None),
        }
    }

    /// Error on any option that was not taken.
    fn reject_remaining(&self, attr_name: &str, allowed: &[&str]) -> syn::Result<()> {
        if let Some(e) = self.entries.first() {
            return Err(syn::Error::new(
                e.key.span(),
                format!(
                    "unknown `{attr_name}` option `{}`; expected one of {}",
                    e.key,
                    allowed.join(", ")
                ),
            ));
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Rust type -> manifest type-ref
// ---------------------------------------------------------------------------

/// Map a Rust type in a signature or field position to a manifest
/// type-reference string.
///
/// Primitives map to the manifest shorthand (`i32` -> `int32`, `f32` ->
/// `float`, `String` -> `string`, ...); paths join segments with dots
/// (`System::String` -> `"System.String"`, a bare `MyType` -> `"MyType"`,
/// the global namespace); `()` -> `"void"`; `*mut T` -> `"T*"`; `[T; N]` ->
/// `"T[]"`. Anything else needs an explicit string override.
fn type_to_ref_string(ty: &Type) -> syn::Result<String> {
    Ok(match ty {
        Type::Path(p) if p.qself.is_none() => {
            let mut segs = Vec::new();
            for s in &p.path.segments {
                if !matches!(s.arguments, syn::PathArguments::None) {
                    return Err(syn::Error::new_spanned(
                        s,
                        "generic types need an explicit type string (e.g. a \
                         `type = \"...\"` or `return_type = \"...\"` option)",
                    ));
                }
                segs.push(s.ident.to_string());
            }
            let joined = segs.join(".");
            match joined.as_str() {
                "i8" => "sbyte",
                "u8" => "byte",
                "i16" => "int16",
                "u16" => "uint16",
                "i32" => "int32",
                "u32" => "uint32",
                "i64" => "int64",
                "u64" => "uint64",
                "isize" => "intptr",
                "usize" => "uintptr",
                "f32" => "float",
                "f64" => "double",
                "bool" => "bool",
                "char" => "char",
                "String" => "string",
                other => return Ok(other.to_string()),
            }
            .to_string()
        }
        Type::Tuple(t) if t.elems.is_empty() => "void".to_string(),
        Type::Ptr(p) => {
            let inner = type_to_ref_string(&p.elem)?;
            format!("{inner}*")
        }
        Type::Array(a) => {
            let inner = type_to_ref_string(&a.elem)?;
            format!("{inner}[]")
        }
        other => {
            return Err(syn::Error::new_spanned(
                other,
                "cannot infer a type reference; provide an explicit string",
            ));
        }
    })
}

/// `TypeRef::named("...")` constructor expression.
fn typeref_expr(s: &syn::LitStr) -> TokenStream2 {
    quote!(::merge_rs::TypeRef::named(#s))
}

/// Parse `"Ns.Base.Type::MethodName"` into an `OverrideRef` expression.
fn override_ref_expr(s: &syn::LitStr) -> syn::Result<TokenStream2> {
    let full = s.value();
    let span = s.span();
    let (base, method) = full
        .rsplit_once("::")
        .ok_or_else(|| syn::Error::new(span, "overrides must be \"Ns.Base.Type::MethodName\""))?;
    let (ns, name) = match base.rsplit_once('.') {
        Some((ns, name)) => (ns, name),
        None => ("", base),
    };
    if method.is_empty() || name.is_empty() {
        return Err(syn::Error::new(
            span,
            "overrides must be \"Ns.Base.Type::MethodName\"",
        ));
    }
    let ns = syn::LitStr::new(ns, span);
    let name = syn::LitStr::new(name, span);
    let method = syn::LitStr::new(method, span);
    Ok(
        quote!(::core::option::Option::Some(::merge_rs::OverrideRef {
            base_namespace: #ns,
            base_name: #name,
            base_method: #method,
        })),
    )
}

// ---------------------------------------------------------------------------
// #[derive(CustomType)]
// ---------------------------------------------------------------------------

/// Field options shared by named and tuple structs. `generated_name` is the
/// fallback for tuple-struct fields without an explicit `name`.
fn field_schema_tokens(f: &Field, generated_name: Option<&str>) -> syn::Result<TokenStream2> {
    const ALLOWED: &[&str] = &["type", "ty", "name", "attributes"];
    let mut kvs = Kvs::collect(&f.attrs, "merge")?;
    // `ty` is an alias for `type` (kept for contexts that dislike keywords).
    let ty_override = match (kvs.take_str("type")?, kvs.take_str("ty")?) {
        (Some(a), None) | (None, Some(a)) => Some(a),
        (Some(a), Some(b)) => {
            return Err(syn::Error::new(
                b.span(),
                format!("`ty` duplicates the type override `{}`", a.value()),
            ));
        }
        (None, None) => None,
    };
    let attrs = kvs
        .take_num("attributes")?
        .unwrap_or_else(|| syn::parse_quote!(1)); // public
    let name = match (kvs.take_str("name")?, f.ident.as_ref(), generated_name) {
        (Some(s), _, _) => s,
        (None, Some(ident), _) => syn::LitStr::new(&ident.to_string(), ident.span()),
        (None, None, Some(generated)) => syn::LitStr::new(generated, f.span()),
        (None, None, None) => {
            return Err(syn::Error::new(
                f.span(),
                "tuple-struct fields need `#[merge(name = \"...\")]`",
            ));
        }
    };
    let ty_expr = match &ty_override {
        Some(s) => typeref_expr(s),
        None => {
            let inferred = type_to_ref_string(&f.ty)?;
            let lit = syn::LitStr::new(&inferred, f.ty.span());
            typeref_expr(&lit)
        }
    };
    kvs.reject_remaining("merge", ALLOWED)?;
    Ok(quote!(::merge_rs::FieldSchema {
        name: #name,
        ty: #ty_expr,
        attrs: #attrs as u16,
    }))
}

/// Derive macro declaring the annotated struct as an il2cpp type in the
/// Merge manifest.
///
/// Container options (`#[merge(...)]`): `assembly`, `namespace`, `name`,
/// `parent`, `interfaces` (array of type-ref strings), `attributes`
/// (TypeAttributes), `type_enum` (`class`/`valuetype`/`interface`/...),
/// `value_type`, `size_offset` (bytes added to the instance size beyond the
/// declared fields - only for native-only tail data that never becomes an
/// `Il2CppFieldDefinition`; declared fields are laid out by il2cpp itself,
/// so this is almost never needed).
///
/// Field options (`#[merge(...)]` on each field): `type` (type-ref string;
/// inferred from the Rust type when omitted), `name`, `attributes`.
#[proc_macro_derive(CustomType, attributes(merge))]
pub fn derive_custom_type(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    match custom_type_impl(input) {
        Ok(ts) => ts.into(),
        Err(e) => e.to_compile_error().into(),
    }
}

fn custom_type_impl(input: DeriveInput) -> syn::Result<TokenStream2> {
    const ALLOWED: &[&str] = &[
        "assembly",
        "namespace",
        "name",
        "parent",
        "interfaces",
        "attributes",
        "type_enum",
        "value_type",
        "size_offset",
    ];
    let ident = &input.ident;
    let mut kvs = Kvs::collect(&input.attrs, "merge")?;
    let assembly = kvs.take_str("assembly")?;
    let namespace = kvs.take_str("namespace")?;
    let name = kvs.take_str("name")?;
    let parent = kvs.take_str("parent")?;
    let interfaces = kvs.take_str_array("interfaces")?;
    let attributes = kvs.take_num("attributes")?;
    let type_enum = kvs.take_str("type_enum")?;
    let value_type = kvs.take_bool("value_type")?;
    let size_offset = kvs.take_num("size_offset")?;
    kvs.reject_remaining("merge", ALLOWED)?;

    let span = Span::call_site();
    let assembly = assembly.unwrap_or_else(|| syn::LitStr::new("CustomTypes", span));
    let namespace = namespace.unwrap_or_else(|| syn::LitStr::new("", span));
    let name = name.unwrap_or_else(|| syn::LitStr::new(&ident.to_string(), ident.span()));
    let type_enum = type_enum.unwrap_or_else(|| syn::LitStr::new("class", span));
    // TypeAttributes default: Public | AutoClass | BeforeFieldInit, the
    // standard C# class layout.
    let attributes = attributes.unwrap_or_else(|| syn::parse_quote!(0x0010_0021));
    let value_type = value_type.unwrap_or(false);
    let size_offset = size_offset.unwrap_or_else(|| syn::parse_quote!(0));

    let interface_exprs: Vec<TokenStream2> = interfaces
        .unwrap_or_default()
        .iter()
        .map(typeref_expr)
        .collect();

    let fields: Vec<TokenStream2> = match &input.data {
        Data::Struct(s) => match &s.fields {
            Fields::Named(named) => named
                .named
                .iter()
                .map(|f| field_schema_tokens(f, None))
                .collect::<syn::Result<_>>()?,
            Fields::Unnamed(unnamed) => unnamed
                .unnamed
                .iter()
                .enumerate()
                .map(|(i, f)| {
                    let generated = format!("field{i}");
                    field_schema_tokens(f, Some(&generated))
                })
                .collect::<syn::Result<_>>()?,
            Fields::Unit => Vec::new(),
        },
        Data::Enum(_) | Data::Union(_) => {
            return Err(syn::Error::new(
                ident.span(),
                "CustomType supports structs only (a C# enum is just a \
                 valuetype: declare it with type_enum = \"valuetype\")",
            ));
        }
    };

    let parent_expr = match &parent {
        Some(s) => {
            let inner = typeref_expr(s);
            quote!(::core::option::Option::Some(#inner))
        }
        None => quote!(::core::option::Option::None),
    };

    let static_ident = format_ident!("__MERGE_TYPE_{}", ident);
    Ok(quote! {
        #[automatically_derived]
        impl ::merge_rs::MergeNamed for #ident {
            const NAMESPACE: &'static str = #namespace;
            const NAME: &'static str = #name;
        }

        #[::merge_rs::linkme::distributed_slice(::merge_rs::registry::TYPES)]
        #[used]
        #[allow(non_upper_case_globals)]
        static #static_ident: ::merge_rs::TypeSchema = ::merge_rs::TypeSchema {
            assembly: #assembly,
            namespace: #namespace,
            name: #name,
            parent: #parent_expr,
            interfaces: &[#(#interface_exprs),*],
            fields: &[#(#fields),*],
            attrs: #attributes,
            type_enum: #type_enum,
            value_type: #value_type,
            size_offset: #size_offset,
        };
    })
}

// ---------------------------------------------------------------------------
// #[merge_impl] + #[merge_method]
// ---------------------------------------------------------------------------

/// Attribute macro for impl blocks whose `#[merge_method(...)]` methods are
/// declared in the manifest. The type must derive [`CustomType`] (methods
/// attach through the `MergeNamed` identity the derive emits).
///
/// Method options (`#[merge_method(...)]`): `name` (default: the Rust fn
/// name), `return_type` and `param_types` (type-ref strings; inferred from
/// the signature when omitted), `flags` (MethodAttributes, default public |
/// hidesig), `iflags` (MethodImplAttributes), `symbol` (default: the fn
/// name, matching `#[no_mangle] extern "C"`; `symbol = false` declares the
/// method without a body), `overrides = "Ns.Base.Type::MethodName"`.
#[proc_macro_attribute]
pub fn merge_impl(_args: TokenStream, item: TokenStream) -> TokenStream {
    let input = parse_macro_input!(item as ItemImpl);
    match merge_impl_impl(input) {
        Ok(ts) => ts.into(),
        Err(e) => e.to_compile_error().into(),
    }
}

fn merge_impl_impl(input: ItemImpl) -> syn::Result<TokenStream2> {
    const ALLOWED: &[&str] = &[
        "name",
        "return_type",
        "param_types",
        "flags",
        "iflags",
        "symbol",
        "overrides",
    ];
    // Methods must hang off a named type that derived CustomType.
    let self_ty = match &*input.self_ty {
        Type::Path(p) if p.qself.is_none() && p.path.segments.len() == 1 => {
            p.path.segments[0].ident.clone()
        }
        other => {
            return Err(syn::Error::new_spanned(
                other,
                "#[merge_impl] expects an impl block for a plain type name",
            ));
        }
    };

    let mut cleaned = input.clone();
    let mut statics = Vec::new();

    for item in &mut cleaned.items {
        let ImplItem::Fn(method) = item else {
            continue;
        };
        let Some(attr_pos) = method
            .attrs
            .iter()
            .position(|a| a.path().is_ident("merge_method"))
        else {
            continue;
        };
        let attr = method.attrs.remove(attr_pos);

        let sig = method.sig.clone();
        // Parameter-level `#[merge(ty = "...")]` helpers are inputs to the
        // registration, not real attributes: harvest then strip them.
        let param_overrides: Vec<Option<String>> = sig
            .inputs
            .iter()
            .map(|arg| match arg {
                FnArg::Receiver(_) => Ok(None),
                FnArg::Typed(t) => {
                    let mut kvs = Kvs::collect(&t.attrs, "merge")?;
                    let ty = kvs.take_str("ty")?.or(kvs.take_str("type")?);
                    if ty.is_some() {
                        kvs.reject_remaining("merge", &["ty", "type"])?;
                    }
                    Ok(ty.map(|s| s.value()))
                }
            })
            .collect::<syn::Result<_>>()?;
        for arg in &mut method.sig.inputs {
            if let FnArg::Typed(t) = arg {
                t.attrs.retain(|a| !a.path().is_ident("merge"));
            }
        }

        let fn_name = &sig.ident;
        let mut kvs = Kvs::collect(std::slice::from_ref(&attr), "merge_method")?;
        let name = kvs.take_str("name")?;
        let return_type = kvs.take_str("return_type")?;
        let param_types = kvs.take_str_array("param_types")?;
        let flags = kvs.take_num("flags")?;
        let iflags = kvs.take_num("iflags")?;
        let overrides = kvs.take_str("overrides")?;
        let symbol = match kvs.take("symbol") {
            Some(kv) => match kv.value {
                Value::Str(s) => Some(Some(s)),
                Value::Bool(b) if !b.value() => Some(None),
                _ => {
                    return Err(syn::Error::new(
                        kv.key.span(),
                        "`symbol` must be a string literal or `false`",
                    ));
                }
            },
            None => None,
        };
        kvs.reject_remaining("merge_method", ALLOWED)?;

        let name_lit =
            name.unwrap_or_else(|| syn::LitStr::new(&fn_name.to_string(), fn_name.span()));
        let symbol_expr = match symbol {
            Some(Some(s)) => quote!(::core::option::Option::Some(#s)),
            Some(None) => quote!(::core::option::Option::None),
            None => quote!(::core::option::Option::Some(#name_lit)),
        };

        // Return type: attribute, else the signature.
        let return_expr = match &return_type {
            Some(s) => typeref_expr(s),
            None => match &sig.output {
                ReturnType::Default => {
                    let lit = syn::LitStr::new("void", fn_name.span());
                    typeref_expr(&lit)
                }
                ReturnType::Type(_, ty) => {
                    let inferred = type_to_ref_string(ty)?;
                    let lit = syn::LitStr::new(&inferred, ty.span());
                    typeref_expr(&lit)
                }
            },
        };

        // Parameters in signature order, skipping the receiver. Convention:
        // a first argument named `_this` is the raw `#[no_mangle]` stand-in
        // for the instance and is not a manifest parameter.
        let mut params = Vec::new();
        let mut positional = 0usize;
        for (arg, override_ty) in sig.inputs.iter().zip(param_overrides.iter()) {
            let typed: &PatType = match arg {
                FnArg::Receiver(_) => continue,
                FnArg::Typed(t) => t,
            };
            let pname = match typed.pat.as_ref() {
                Pat::Ident(pi) => pi.ident.to_string(),
                _ => format!("arg{}", params.len()),
            };
            if params.is_empty() && pname == "_this" {
                continue;
            }
            let ty_expr = match (override_ty, &param_types) {
                (Some(s), _) => {
                    let lit = syn::LitStr::new(s, typed.ty.span());
                    typeref_expr(&lit)
                }
                (None, Some(list)) => {
                    let s = list.get(positional).ok_or_else(|| {
                        syn::Error::new_spanned(
                            typed,
                            "`param_types` has fewer entries than parameters",
                        )
                    })?;
                    positional += 1;
                    typeref_expr(s)
                }
                (None, None) => {
                    let inferred = type_to_ref_string(&typed.ty)?;
                    let lit = syn::LitStr::new(&inferred, typed.ty.span());
                    typeref_expr(&lit)
                }
            };
            let pname = syn::LitStr::new(&pname, typed.pat.span());
            params.push(quote!(::merge_rs::ParameterSchema {
                name: #pname,
                ty: #ty_expr,
                attrs: 0,
            }));
        }

        // MethodAttributes default: Public | HideBySig. Statics must set the
        // Static bit (0x10) explicitly.
        let flags = flags.unwrap_or_else(|| syn::parse_quote!(0x0006 | 0x0080));
        let iflags = iflags.unwrap_or_else(|| syn::parse_quote!(0));
        let overrides_expr = match &overrides {
            Some(s) => override_ref_expr(s)?,
            None => quote!(::core::option::Option::None),
        };

        let schema_ident = format_ident!("__MERGE_METHOD_SCHEMA_{}_{}", self_ty, fn_name);
        let static_ident = format_ident!("__MERGE_METHOD_{}_{}", self_ty, fn_name);
        statics.push(quote! {
            #[allow(non_upper_case_globals)]
            const #schema_ident: ::merge_rs::MethodSchema = ::merge_rs::MethodSchema {
                name: #name_lit,
                return_ty: #return_expr,
                params: &[#(#params),*],
                flags: #flags as u16,
                iflags: #iflags as u16,
                symbol: #symbol_expr,
            };

            #[::merge_rs::linkme::distributed_slice(::merge_rs::registry::METHODS)]
            #[used]
            #[allow(non_upper_case_globals)]
            static #static_ident: ::merge_rs::MethodRegistration =
                ::merge_rs::MethodRegistration {
                    namespace: <#self_ty as ::merge_rs::MergeNamed>::NAMESPACE,
                    type_name: <#self_ty as ::merge_rs::MergeNamed>::NAME,
                    method: &#schema_ident,
                    overrides: #overrides_expr,
                };
        });
    }

    Ok(quote! {
        #cleaned
        #(#statics)*
    })
}
