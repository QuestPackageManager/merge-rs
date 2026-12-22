//! Translation of annotated `syn` items into the [`crate::model`] declarations.
//!
//! These functions are the single definition of what the attributes mean:
//! the proc macros call them for validation (so errors carry real spans),
//! and the build-script scanner calls them on the same items to produce
//! the manifest data.
//!
//! ## cordl-style bindings (bs-cordl-rust)
//!
//! The usual scenario: a custom type inherits from, implements, or holds
//! types that exist as *generated Rust bindings* (`bs-cordl-rust`, or the
//! same codegen vendored into your crate). merge-rs understands those
//! paths purely by name convention - it never depends on, or type-checks
//! against, the bindings crate:
//!
//! * binding roots are stripped: `bs_cordl::UnityEngine::Transform`,
//!   `bs_cordl_rust::...`, `crate::UnityEngine::Transform` (vendored), and
//!   `__il::...` all lose their leading segment, so the path spells the
//!   metadata name;
//! * managed pointers unwrap: `Gc<T>` is the managed reference to `T`, and
//!   the manifest wants `T` itself;
//! * binding primitives map: `Il2CppString` -> `System.String`,
//!   `Il2CppObject` -> `System.Object`, `Il2CppArray` -> `System.Array`;
//! * casing is Rust's: cordl lowercases everything after the first letter
//!   (`Monobehaviour` for metadata's `MonoBehaviour`), so a reference can
//!   differ in case from the metadata name. That is deliberate - merge-rs
//!   never sees the metadata, and Merge's manifest loader retries metadata
//!   lookups case-insensitively, so such references resolve;
//! * generic bindings keep their type arguments: `List_1<i32>` ->
//!   ``System.Collections.Generic.List`1<int32>``;
//! * `ByRef`/`ByRefMut`/`ByRefReadOnly` (`ref T`) are `T&`, in parameters and
//!   return types only: a class cannot have a `ref` field.
//!
//! `parent`, `interfaces`, field `type`, and method `return_type` /
//! `param_types` all accept those paths as option values. The derive emits
//! a hidden type check for every path the attributes gave it, so a typo (or
//! a disabled cordl namespace feature) is a compile error - while the
//! manifest emitter keeps working from source text alone, without the
//! bindings present.

use crate::tabledefs::{
    FIELD_ATTRIBUTE_ASSEMBLY, FIELD_ATTRIBUTE_FAM_AND_ASSEM, FIELD_ATTRIBUTE_FAM_OR_ASSEM,
    FIELD_ATTRIBUTE_FAMILY, FIELD_ATTRIBUTE_INIT_ONLY, FIELD_ATTRIBUTE_NOT_SERIALIZED,
    FIELD_ATTRIBUTE_PRIVATE, FIELD_ATTRIBUTE_PUBLIC, TYPE_ATTRIBUTE_ABSTRACT,
    TYPE_ATTRIBUTE_ANSI_CLASS, TYPE_ATTRIBUTE_AUTO_LAYOUT, TYPE_ATTRIBUTE_BEFORE_FIELD_INIT,
    TYPE_ATTRIBUTE_EXPLICIT_LAYOUT, TYPE_ATTRIBUTE_IMPORT, TYPE_ATTRIBUTE_INTERFACE,
    TYPE_ATTRIBUTE_PUBLIC, TYPE_ATTRIBUTE_SEALED, TYPE_ATTRIBUTE_SEQUENTIAL_LAYOUT,
    TYPE_ATTRIBUTE_SERIALIZABLE, TYPE_ATTRIBUTE_SPECIAL_NAME, TYPE_ATTRIBUTE_UNICODE_CLASS,
};
use syn::spanned::Spanned;
use syn::{
    Data, DataStruct, ExprPath, Fields, GenericArgument, Ident, Path, PathArguments, PathSegment,
    Type,
};

use crate::attrs::Kvs;
use crate::custom_attributes;
use crate::model::{Decl, Field, TypeCheck};

const TYPE_ALLOWED: &[&str] = &[
    "assembly",
    "namespace",
    "name",
    "parent",
    "inherits",
    "interfaces",
    "implements",
    "attributes",
    "type_enum",
    "value_type",
    "size_offset",
    "runtime_namespace",
];
/// `TypeAttributes` bits spellable in `attributes =` as bare words or in
/// `|` expressions. Layout and string-format entries name alternatives
/// (`sequential_layout` vs `explicit_layout`, `ansi` vs `unicode`); the
/// declaration keyword already picks the layout default.
const TYPE_FLAGS: &[(&str, u32)] = &[
    ("public", TYPE_ATTRIBUTE_PUBLIC),
    ("interface", TYPE_ATTRIBUTE_INTERFACE),
    ("abstract", TYPE_ATTRIBUTE_ABSTRACT),
    ("sealed", TYPE_ATTRIBUTE_SEALED),
    ("specialname", TYPE_ATTRIBUTE_SPECIAL_NAME),
    ("serializable", TYPE_ATTRIBUTE_SERIALIZABLE),
    ("import", TYPE_ATTRIBUTE_IMPORT),
    ("ansi", TYPE_ATTRIBUTE_ANSI_CLASS),
    ("unicode", TYPE_ATTRIBUTE_UNICODE_CLASS),
    ("auto_layout", TYPE_ATTRIBUTE_AUTO_LAYOUT),
    ("sequential_layout", TYPE_ATTRIBUTE_SEQUENTIAL_LAYOUT),
    ("explicit_layout", TYPE_ATTRIBUTE_EXPLICIT_LAYOUT),
    ("beforefieldinit", TYPE_ATTRIBUTE_BEFORE_FIELD_INIT),
];

/// `FieldAttributes` spellable in a field's `attributes =`.
const FIELD_FLAGS: &[(&str, u32)] = &[
    ("public", FIELD_ATTRIBUTE_PUBLIC),
    ("private", FIELD_ATTRIBUTE_PRIVATE),
    ("family", FIELD_ATTRIBUTE_FAMILY),
    ("assembly", FIELD_ATTRIBUTE_ASSEMBLY),
    ("famorassem", FIELD_ATTRIBUTE_FAM_OR_ASSEM),
    ("famandassem", FIELD_ATTRIBUTE_FAM_AND_ASSEM),
    ("initonly", FIELD_ATTRIBUTE_INIT_ONLY),
    ("notserialized", FIELD_ATTRIBUTE_NOT_SERIALIZED),
];

const FIELD_ALLOWED: &[&str] = &["type", "ty", "name", "attributes"];
/// Leading path segments of generated binding crates / vendored codegen
/// (bs-cordl-rust conventions), stripped when spelling metadata names.
/// `Il2Cpp` is stripped because bindings spell primitives as
/// `bs_cordl::Il2Cpp::Il2CppString` while their real names are bare;
/// `libil2cpp` is the quest-hook-rs crate holding `Gc<T>` and the
/// primitives the bindings re-export as `__il`.
///
/// Paths rooted here are also *graded by the compiler*: the macro asserts
/// the translated name against `<Path as libil2cpp::Type>::NAMESPACE /
/// CLASS_NAME`, so this table is a guess the bindings grade, not a rule
/// the user must trust.
pub(crate) fn is_binding_root(first: &str) -> bool {
    BINDING_ROOTS.contains(&first) || first == "Gc"
}

const BINDING_ROOTS: &[&str] = &[
    "bs_cordl",
    "bs_cordl_rust",
    "cordl",
    "crate",
    "__il",
    "libil2cpp",
    "Il2Cpp",
];

/// Parse the `#[merge(...)]` declaration of one merge type (the container
/// attribute of a `merge_type!` block). Methods are not part of this call;
/// see [`crate::merge_type`].
/// `is_class` is the declaration keyword: `class` (a reference type) or
/// `struct`. See the crate docs for how keyword and attributes combine.
pub fn decl_from(
    attrs: &[syn::Attribute],
    ident: &Ident,
    data: &Data,
    is_class: bool,
    inherit: &[InheritEntry],
) -> syn::Result<Decl> {
    let mut kvs = Kvs::collect(attrs, "merge")?;
    let mut type_checks = Vec::new();

    // Positional sugar: `#[merge("Assembly", "Namespace", ...)]`.
    let positional = kvs.take_positional_strings()?;
    let mut position = 0usize;
    let mut next_positional = |i: usize| {
        (positional.len() > i).then(|| {
            let s = positional[i].clone();
            position = position.max(i + 1);
            s
        })
    };
    let assembly = match kvs.take_str("assembly")? {
        Some(s) => s,
        None => next_positional(0).unwrap_or_default(),
    };
    let namespace = match kvs.take_str("namespace")? {
        Some(s) => s,
        None => next_positional(1).unwrap_or_default(),
    };
    if positional.len() > position {
        return Err(syn::Error::new(
            proc_macro2::Span::call_site(),
            format!(
                "`merge` takes at most two positional options (assembly, namespace); \
                 `{}` is not one",
                positional[position]
            ),
        ));
    }
    let name = kvs.take_str("name")?.unwrap_or_else(|| ident.to_string());
    let checks_before_parent = type_checks.len();
    let mut parent = match take_typeref(&mut kvs, "parent", &mut type_checks)? {
        Some(p) => Some(p),
        None => {
            kvs.mark_used("parent");
            take_typeref(&mut kvs, "inherits", &mut type_checks)?
        }
    };
    // A path-form parent is kept as a path so the macro can emit the
    // cordl-style parent chain (`Deref` to the parent type).
    let mut parent_path = (type_checks.len() > checks_before_parent)
        .then(|| type_checks.last().unwrap().path.clone());
    let checks_before_interfaces = type_checks.len();
    let interfaces = match take_typeref_array(&mut kvs, "interfaces", &mut type_checks)? {
        Some(i) => Some(i),
        None => {
            kvs.mark_used("interfaces");
            take_typeref_array(&mut kvs, "implements", &mut type_checks)?
        }
    };
    // The `: Parent, Interface, ...` clause written on the declaration is
    // sugar for (and conflicts with) `parent`/`implements`: the first
    // entry is the parent, the rest are interfaces.
    let mut interfaces_attr = interfaces;
    let mut interfaces = interfaces_attr.take().unwrap_or_default();
    // Path-form interfaces, for the upcasts to them.
    let mut interface_paths: Vec<ExprPath> = type_checks[checks_before_interfaces..]
        .iter()
        .map(|c| c.path.clone())
        .collect();
    if !inherit.is_empty() {
        if parent.is_some() || interfaces_attr.is_some() {
            return Err(syn::Error::new_spanned(
                ident,
                "declare the parent/interfaces either in the `: Parent, Iface, ...` \
                 clause or with `parent =` / `implements =` attributes, not both",
            ));
        }
        let mut entries = inherit.iter();
        let first = entries.next().expect("non-empty");
        parent = Some(entry_to_ref(first, &mut type_checks)?);
        parent_path = match first {
            InheritEntry::Path(p) => Some(p.clone()),
            InheritEntry::Str(_) => None,
        };
        for entry in entries {
            interfaces.push(entry_to_ref(entry, &mut type_checks)?);
            if let InheritEntry::Path(p) = entry {
                interface_paths.push(p.clone());
            }
        }
    }
    // The declaration keyword picks the kind: `class Foo` is a reference
    // type, `struct Foo` a value type. A unit struct cannot hold managed
    // fields, so merge cannot give it ValueType semantics; it stays a
    // plain class (a zero-size marker). `type_enum`/`value_type` override
    // explicitly when the defaults are wrong for some corner of the
    // runtime.
    let is_valuetype = match data {
        Data::Struct(DataStruct {
            fields: Fields::Unit,
            ..
        }) => false,
        _ => !is_class,
    };
    let type_enum = kvs
        .take_str("type_enum")?
        .unwrap_or_else(|| if is_valuetype { "valuetype" } else { "class" }.to_string());
    let value_type = kvs.take_bool("value_type")?.unwrap_or(is_valuetype);
    // TypeAttributes default: Public | BeforeFieldInit, plus
    // the layout matching the kind (value types get sequential packing
    // like C# structs) and the interface bits when declared as one.
    let mut default_attributes = TYPE_ATTRIBUTE_PUBLIC | TYPE_ATTRIBUTE_BEFORE_FIELD_INIT;
    if type_enum == "interface" {
        default_attributes |= TYPE_ATTRIBUTE_INTERFACE | TYPE_ATTRIBUTE_ABSTRACT;
    } else if value_type {
        default_attributes |= TYPE_ATTRIBUTE_SEQUENTIAL_LAYOUT;
    }
    // Bare words (`sealed, serializable`) OR onto that default; an
    // explicit `attributes =` (literal or named expression) replaces it.
    for word in kvs.take_flag_words() {
        match TYPE_FLAGS.iter().find(|(n, _)| word == *n) {
            Some((_, bit)) => default_attributes |= *bit,
            None => {
                return Err(syn::Error::new(
                    word.span(),
                    format!(
                        "unknown type flag `{word}`; expected one of {}",
                        TYPE_FLAGS
                            .iter()
                            .map(|(n, _)| *n)
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                ));
            }
        }
    }
    let attributes = kvs
        .take_int_with_names("attributes", TYPE_FLAGS)?
        .unwrap_or(i64::from(default_attributes));
    let size_offset = kvs.take_int("size_offset")?.unwrap_or(0);
    let runtime_namespace = kvs.take_path("runtime_namespace")?;
    kvs.reject_remaining("merge", TYPE_ALLOWED)?;
    // An unset assembly stays empty here: the emitter fills in the crate
    // name, which only the package (not one parsed block) knows.

    let mut fields = Vec::new();
    let mut native_fields: Vec<String> = Vec::new();
    match data {
        Data::Struct(DataStruct { fields: f, .. }) => match f {
            Fields::Named(named) => {
                for field in &named.named {
                    let rust_name = field.ident.as_ref().map(ToString::to_string);
                    if is_native(field)? {
                        native_fields.push(rust_name.unwrap_or_default());
                        continue;
                    }
                    if let Some(native) = native_fields.last() {
                        return Err(syn::Error::new(
                            field.span(),
                            format!(
                                "il2cpp field after native field `{native}`: native fields \
                                 are a tail behind every il2cpp field, so put them last"
                            ),
                        ));
                    }
                    fields.push(field_from(field, None, &mut type_checks)?);
                }
            }
            Fields::Unnamed(unnamed) => {
                for (i, field) in unnamed.unnamed.iter().enumerate() {
                    if is_native(field)? {
                        return Err(syn::Error::new(
                            field.span(),
                            "native fields need a named-field struct",
                        ));
                    }
                    let generated = format!("field{i}");
                    fields.push(field_from(field, Some(&generated), &mut type_checks)?);
                }
            }
            Fields::Unit => {}
        },
        Data::Enum(_) | Data::Union(_) => {
            return Err(syn::Error::new(
                ident.span(),
                "CustomType supports structs only (a C# enum is just a \
                 valuetype: declare it with type_enum = \"valuetype\")",
            ));
        }
    }

    let size_offset_symbol = if native_fields.is_empty() {
        None
    } else {
        // The tail starts where the parent's and the declared fields end;
        // only a Rust parent type has a size the compiler can measure.
        if value_type {
            return Err(syn::Error::new(
                ident.span(),
                "native fields need a reference type (`class`): a value type \
                 has no managed object to append them to",
            ));
        }
        if parent.is_some() && parent_path.is_none() {
            return Err(syn::Error::new(
                ident.span(),
                "native fields need the parent as a binding path, not a string: \
                 its size decides where the native tail starts",
            ));
        }
        Some(crate::merge_type::symbol(&name, "_native_size"))
    };

    let custom_attributes = custom_attributes::collect(attrs, &mut type_checks)?;

    Ok(Decl {
        rust_ident: ident.to_string(),
        assembly,
        namespace,
        name,
        parent,
        parent_path,
        runtime_namespace,
        interfaces,
        interface_paths,
        fields,
        attributes,
        type_enum,
        value_type,
        size_offset,
        size_offset_symbol,
        native_fields,
        generated_finalizer: false,
        methods: Vec::new(),
        custom_attributes,
        type_checks,
    })
}

/// Whether a field is `#[merge(native)]`: Rust-only storage behind the
/// il2cpp fields, never in the manifest. It takes no other options.
fn is_native(f: &syn::Field) -> syn::Result<bool> {
    let mut kvs = Kvs::collect(&f.attrs, "merge")?;
    let words = kvs.take_flag_words();
    let mut native = false;
    for word in &words {
        if word != "native" {
            return Err(syn::Error::new(
                word.span(),
                format!("unknown field flag `{word}`; expected `native`"),
            ));
        }
        native = true;
    }
    if native {
        kvs.reject_remaining("merge", &[])?;
        if let Some(attr) = f.attrs.iter().find(|a| a.path().is_ident("attribute")) {
            return Err(syn::Error::new_spanned(
                attr,
                "a native field does not exist in C#, so it cannot have an attribute",
            ));
        }
    }
    Ok(native)
}

fn field_from(
    f: &syn::Field,
    generated_name: Option<&str>,
    type_checks: &mut Vec<TypeCheck>,
) -> syn::Result<Field> {
    let mut kvs = Kvs::collect(&f.attrs, "merge")?;
    // `ty` is an alias for `type` (kept for contexts that dislike keywords).
    let ty_override = match (
        take_typeref(&mut kvs, "type", type_checks)?,
        take_typeref(&mut kvs, "ty", type_checks)?,
    ) {
        (Some(a), None) | (None, Some(a)) => Some(a),
        (Some(a), Some(b)) => {
            return Err(syn::Error::new(
                f.span(),
                format!("`ty` duplicates the type override `{b}` (of `type = \"{a}\")"),
            ));
        }
        (None, None) => None,
    };
    // FieldAttributes default: public.
    let attributes = kvs
        .take_int_with_names("attributes", FIELD_FLAGS)?
        .unwrap_or(i64::from(FIELD_ATTRIBUTE_PUBLIC));
    let name = match (kvs.take_str("name")?, f.ident.as_ref(), generated_name) {
        (Some(s), _, _) => s,
        (None, Some(ident), _) => ident.to_string(),
        (None, None, Some(generated)) => generated.to_string(),
        (None, None, None) => {
            return Err(syn::Error::new(
                f.span(),
                "tuple-struct fields need `#[merge(name = \"...\")]`",
            ));
        }
    };
    let ty = match (ty_override, &f.ty) {
        (Some(s), _) => s,
        (None, ty) => type_to_ref_string(ty)?,
    };
    if ty.ends_with('&') {
        return Err(syn::Error::new(
            f.span(),
            format!("a field cannot be a managed `ref` (`{ty}`); store the value or a pointer"),
        ));
    }
    kvs.reject_remaining("merge", FIELD_ALLOWED)?;
    Ok(Field {
        name,
        ty,
        attributes,
        custom_attributes: custom_attributes::collect(&f.attrs, type_checks)?,
    })
}

/// A parameter's `#[merge(ty = "...")]` / `#[merge(type = "...")]` override
/// (used by `crate::merge_type` for exported methods), recording path
/// values for the macro's compile-time existence check.
pub fn take_param_typeref(
    kvs: &mut Kvs,
    checks: &mut Vec<TypeCheck>,
) -> syn::Result<Option<String>> {
    let ty = match take_typeref(kvs, "ty", checks)? {
        Some(s) => Some(s),
        None => {
            kvs.mark_used("ty");
            take_typeref(kvs, "type", checks)?
        }
    };
    if ty.is_some() {
        kvs.reject_remaining("merge", &["ty", "type"])?;
    }
    Ok(ty)
}

/// One entry of the `Name: Parent, Interface, ...` clause written on the
/// declaration: a binding path or a manifest type-ref string, exactly the
/// values `parent =` / `implements =` accept.
#[derive(Clone, Debug)]
pub enum InheritEntry {
    Path(ExprPath),
    Str(syn::LitStr),
}

impl syn::parse::Parse for InheritEntry {
    fn parse(input: syn::parse::ParseStream) -> syn::Result<Self> {
        if input.peek(syn::LitStr) {
            Ok(Self::Str(input.parse()?))
        } else {
            Ok(Self::Path(input.parse()?))
        }
    }
}

/// A clause entry's metadata name, recording binding paths for the
/// macro's compile-time existence check like the attribute forms do.
pub fn entry_to_ref(entry: &InheritEntry, checks: &mut Vec<TypeCheck>) -> syn::Result<String> {
    match entry {
        InheritEntry::Str(lit) => Ok(lit.value()),
        InheritEntry::Path(p) => {
            let s = path_to_ref_string(&p.path)?;
            checks.push(TypeCheck {
                path: p.clone(),
                ref_name: s.clone(),
            });
            Ok(s)
        }
    }
}

/// `Kvs::take_typeref_with` wired to this module's path translation,
/// recording the path for the derive's compile-time existence check.
fn take_typeref(
    kvs: &mut Kvs,
    key: &str,
    checks: &mut Vec<TypeCheck>,
) -> syn::Result<Option<String>> {
    let mut convert = |p: &ExprPath| -> syn::Result<String> {
        let s = path_to_ref_string(&p.path)?;
        checks.push(TypeCheck {
            path: p.clone(),
            ref_name: s.clone(),
        });
        Ok(s)
    };
    kvs.take_typeref_with(key, &mut convert)
}

fn take_typeref_array(
    kvs: &mut Kvs,
    key: &str,
    checks: &mut Vec<TypeCheck>,
) -> syn::Result<Option<Vec<String>>> {
    let mut convert = |p: &ExprPath| -> syn::Result<String> {
        let s = path_to_ref_string(&p.path)?;
        checks.push(TypeCheck {
            path: p.clone(),
            ref_name: s.clone(),
        });
        Ok(s)
    };
    kvs.take_typeref_array_with(key, &mut convert)
}

/// Validate and normalize an `"Ns.Base.Type::MethodName"` override string.
pub fn parse_override(full: &str) -> Result<String, String> {
    let bad = || {
        format!(
            "overrides must be \"Ns.Base.Type::MethodName\", got {full:?} \
             (the base type may have no namespace)"
        )
    };
    let (base, method) = full.rsplit_once("::").ok_or_else(bad)?;
    let name = match base.rsplit_once('.') {
        Some((_, name)) => name,
        None => base,
    };
    if method.is_empty() || name.is_empty() {
        return Err(bad());
    }
    Ok(full.to_string())
}

// ---------------------------------------------------------------------------
// Rust types / paths -> manifest type references
// ---------------------------------------------------------------------------

/// Map a Rust type in a field, parameter, or return position to a manifest
/// type-reference string (see the module docs for the cordl rules).
///
/// Primitives map to the manifest shorthand (`i32` -> `int32`, `f32` ->
/// `float`, `String` -> `string`, ...); paths join segments with dots after
/// binding-root stripping (`bs_cordl::System::String` -> `"System.String"`,
/// a bare `MyType` -> `"MyType"`, the global namespace); `()` -> `"void"`;
/// `*mut T` and `&T` -> `"T*"` (an extern `&T` is a raw pointer at the ABI
/// level); `[T; N]` -> `"T[]"`. Anything else needs an explicit override.
pub fn type_to_ref_string(ty: &Type) -> syn::Result<String> {
    Ok(match ty {
        Type::Path(p) if p.qself.is_none() => {
            let segs: Vec<&PathSegment> = p.path.segments.iter().collect();
            segments_to_ref(&segs)?
        }
        Type::Tuple(t) if t.elems.is_empty() => "void".to_string(),
        Type::Ptr(p) => {
            let inner = type_to_ref_string(&p.elem)?;
            format!("{inner}*")
        }
        Type::Reference(r) => {
            let inner = type_to_ref_string(&r.elem)?;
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

/// Map an attribute path value (`parent = bs_cordl::UnityEngine::Object`)
/// to a manifest type reference.
pub fn path_to_ref_string(path: &Path) -> syn::Result<String> {
    let segs: Vec<&PathSegment> = path.segments.iter().collect();
    segments_to_ref(&segs)
}

fn segments_to_ref(segs: &[&PathSegment]) -> syn::Result<String> {
    let Some(last) = segs.last() else {
        return Err(syn::Error::new(
            proc_macro2::Span::call_site(),
            "empty type path",
        ));
    };

    // cordl binding wrappers around a single type argument.
    if let Some(arg) = sole_type_argument(segs) {
        match last.ident.to_string().as_str() {
            // Gc<T> is a managed pointer: the manifest names T itself.
            "Gc" => return type_to_ref_string(arg),
            // A managed `ref`.
            "ByRef" | "ByRefMut" | "ByRefReadOnly" => {
                return Ok(format!("{}&", type_to_ref_string(arg)?));
            }
            _ => {}
        }
    }

    // Generic bindings: `Ns.List_1<i32>` -> `Ns.List`1<int32>`.
    if let Some(arity) = generic_binding_arity(&last.ident)
        && let PathArguments::AngleBracketed(ab) = &last.arguments
        && ab.args.len() == arity
        && ab
            .args
            .iter()
            .all(|a| matches!(a, GenericArgument::Type(_)))
    {
        let mut joined = join_segments(segs)?;
        let suffix = format!("_{arity}");
        if joined.ends_with(&suffix) {
            joined.truncate(joined.len() - suffix.len());
            joined.push('`');
            joined.push(char::from_digit(arity as u32, 10).expect("arity 1..=9"));
        }
        let arguments = ab
            .args
            .iter()
            .filter_map(|a| match a {
                GenericArgument::Type(t) => Some(type_to_ref_string(t)),
                _ => None,
            })
            .collect::<syn::Result<Vec<_>>>()?;
        return Ok(format!("{joined}<{}>", arguments.join(",")));
    }

    for s in segs {
        if !s.arguments.is_empty() {
            return Err(syn::Error::new_spanned(
                *s,
                "generic types need an explicit type string (e.g. a \
                 `type = \"...\"` or `return_type = \"...\"` option); cordl \
                 `Gc<T>`/`Name_N<T>` bindings are understood",
            ));
        }
    }
    let joined = join_segments(segs)?;
    Ok(match joined.as_str() {
        "Il2CppString" => "System.String".to_string(),
        "Il2CppObject" => "System.Object".to_string(),
        "Il2CppArray" => "System.Array".to_string(),
        _ => match primitive_shorthand(&joined) {
            Some(s) => s.to_string(),
            None => joined,
        },
    })
}

/// The generic definition that a reference with type arguments is made from:
/// ``Ns.List`1`` for ``Ns.List`1<int32>``. Other references are returned as
/// they are. Compiler-generated names also contain `<`, but before the arity.
pub fn definition_ref(reference: &str) -> &str {
    reference
        .find('`')
        .and_then(|arity| Some(arity + reference[arity..].find('<')?))
        .map_or(reference, |end| &reference[..end])
}

/// The single `Type` argument of a last segment like `Gc<T>`, when every
/// other segment is plain.
fn sole_type_argument<'a>(segs: &[&'a PathSegment]) -> Option<&'a Type> {
    let last = segs.last()?;
    if !segs[..segs.len() - 1]
        .iter()
        .all(|s| s.arguments.is_empty())
    {
        return None;
    }
    match &last.arguments {
        PathArguments::AngleBracketed(ab) if ab.args.len() == 1 => match ab.args.first()? {
            GenericArgument::Type(t) => Some(t),
            _ => None,
        },
        _ => None,
    }
}

/// `List_1` -> Some(1): the cordl/Codegen name mangling of generic
/// definitions `Name`N (arity as the trailing `_N`).
fn generic_binding_arity(ident: &Ident) -> Option<usize> {
    let text = ident.to_string();
    let (stem, digit) = text.rsplit_once('_')?;
    if stem.is_empty() || digit.len() != 1 {
        return None;
    }
    digit
        .chars()
        .next()?
        .to_digit(10)
        .map(|d| d as usize)
        .filter(|d| (1..=9).contains(d))
}

/// Join segments with dots: binding roots stripped, and each segment's
/// generics rejected by the caller (only plain segments reach here).
fn join_segments(segs: &[&PathSegment]) -> syn::Result<String> {
    let mut start = 0;
    while start < segs.len() && BINDING_ROOTS.contains(&segs[start].ident.to_string().as_str()) {
        start += 1;
    }
    let joined = segs[start..]
        .iter()
        .map(|s| s.ident.to_string())
        .collect::<Vec<_>>()
        .join(".");
    if joined.is_empty() {
        return Err(syn::Error::new(
            segs[0].ident.span(),
            "type path is only a bindings-crate prefix",
        ));
    }
    Ok(joined)
}

/// Rust primitives -> the manifest shorthand; `None` leaves the name as-is.
fn primitive_shorthand(joined: &str) -> Option<&'static str> {
    Some(match joined {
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
        _ => return None,
    })
}
