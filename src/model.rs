//! The owned declaration model and its serialization to the Merge
//! manifest format. Everything is `String`/`Vec` (parsed from arbitrary
//! source at build time), and the emitted JSON matches Merge's loader
//! exactly: one assembly per manifest, with `schemaVersion`,
//! `assemblyName`, optional `codeFile`, and `types`. Format defaults the
//! loader already applies (`typeEnum: "class"`, zero sizes, absent
//! symbols) are omitted.

use crate::tabledefs::METHOD_ATTRIBUTE_STATIC;
use serde::Serialize;

fn is_default_u16(v: &u16) -> bool {
    *v == 0
}
fn is_default_i32(v: &i32) -> bool {
    *v == 0
}
fn is_false(v: &bool) -> bool {
    !*v
}
fn is_default_str_class(v: &&str) -> bool {
    *v == "class"
}

/// One `#[derive(CustomType)]` declaration with its `#[merge_impl]` methods
/// attached.
#[derive(Clone, Debug)]
pub struct Decl {
    /// The Rust identifier the type is declared under; `#[merge_impl]`
    /// blocks on this name attach their methods here.
    pub rust_ident: String,
    /// The assembly/image the type is merged into; empty when unset until
    /// the emitter fills in the crate name.
    pub assembly: String,
    pub namespace: String,
    pub name: String,
    /// Manifest type-ref of the parent; `None` lets Merge default to
    /// `System.Object`.
    pub parent: Option<String>,
    /// The parent as a Rust path when it was declared as one (attribute
    /// or `: Parent, ...` clause): lets the macro emit the cordl-style
    /// parent chain. `None` for string parents (no Rust type to name).
    pub parent_path: Option<syn::ExprPath>,
    /// `runtime_namespace = path`: a function the generated `merge_class`
    /// calls for the namespace to look the class up in, for types whose
    /// manifest namespace is rewritten after the build. The manifest
    /// emitter ignores it.
    pub runtime_namespace: Option<syn::ExprPath>,
    /// Manifest type-refs.
    pub interfaces: Vec<String>,
    /// The interfaces declared as Rust paths, for the upcasts to them
    /// (`AsRef`/`AsMut`). String interfaces have no Rust type to name.
    pub interface_paths: Vec<syn::ExprPath>,
    pub fields: Vec<Field>,
    /// TypeAttributes (32 bits wide, unlike the others).
    pub attributes: i64,
    /// `class`, `valuetype`, `interface`, ... (see the manifest schema).
    pub type_enum: String,
    pub value_type: bool,
    /// Bytes added to the computed instance size (`OffsetSize`), e.g. for
    /// native-only tail data.
    pub size_offset: i64,
    /// The exported `int32` holding the native tail's size (Merge adds it
    /// to `size_offset`); set when the type has `#[merge(native)]` fields.
    pub size_offset_symbol: Option<String>,
    /// Rust names of the `#[merge(native)]` fields, in order.
    pub native_fields: Vec<String>,
    /// `methods` includes a `Finalize` whose body the macro generates.
    pub generated_finalizer: bool,
    pub methods: Vec<Method>,
    /// `#[attribute(...)]`: the C# attributes on it.
    pub custom_attributes: Vec<CustomAttribute>,
    /// Binding paths the attributes referenced (`parent = crate::Ns::T`,
    /// `interfaces = [...]`, field `type = ...`). The macro existence-
    /// checks each path and, under binding roots, asserts the translated
    /// name against the type itself; the manifest emitter ignores these.
    pub type_checks: Vec<TypeCheck>,
}

/// One recorded binding-path reference: the Rust path and the metadata
/// name it translated to.
#[derive(Clone, Debug)]
pub struct TypeCheck {
    pub path: syn::ExprPath,
    pub ref_name: String,
}

/// A C# attribute on a declared type or member.
#[derive(Clone, Debug, Serialize)]
pub struct CustomAttribute {
    #[serde(rename = "type")]
    pub ty: String,
    /// Constructor arguments, in the manifest's form.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub arguments: Vec<serde_json::Value>,
    /// Fields and properties to set.
    #[serde(skip_serializing_if = "serde_json::Map::is_empty")]
    pub named: serde_json::Map<String, serde_json::Value>,
}

/// A declared field.
#[derive(Clone, Debug)]
pub struct Field {
    pub name: String,
    pub ty: String,
    /// FieldAttributes; defaults to public.
    pub attributes: i64,
    /// `#[attribute(...)]`: the C# attributes on it.
    pub custom_attributes: Vec<CustomAttribute>,
}

/// A declared method.
#[derive(Clone, Debug)]
pub struct Method {
    pub name: String,
    pub return_ty: String,
    pub params: Vec<Param>,
    /// MethodAttributes; defaults to public | hidebysig.
    pub flags: i64,
    /// MethodImplAttributes.
    pub iflags: i64,
    /// Symbol dlsym'd from the manifest's `codeFile`; `None` declares the
    /// method without a body.
    pub symbol: Option<String>,
    /// `"Ns.Base.Type::MethodName"`.
    pub overrides: Option<String>,
    /// The Rust identifier of the method (for diagnostics).
    pub rust_ident: String,
    /// `#[attribute(...)]`: the C# attributes on it.
    pub custom_attributes: Vec<CustomAttribute>,
    /// `#[attribute(property: ...)]`: those on the property that the method is
    /// an accessor of.
    pub property_attributes: Vec<CustomAttribute>,
}

/// A declared method parameter.
#[derive(Clone, Debug)]
pub struct Param {
    pub name: String,
    pub ty: String,
    /// `#[attribute(...)]`: the C# attributes on it.
    pub custom_attributes: Vec<CustomAttribute>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Manifest<'a> {
    schema_version: u32,
    assembly_name: &'a str,
    /// The `.so` Merge dlopens to resolve method `symbol`s.
    #[serde(skip_serializing_if = "Option::is_none")]
    code_file: Option<&'a str>,
    types: Vec<TypeEntry<'a>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TypeEntry<'a> {
    namespace: &'a str,
    name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    parent: Option<&'a str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    interfaces: Vec<&'a str>,
    attributes: u32,
    #[serde(skip_serializing_if = "is_default_str_class")]
    type_enum: &'a str,
    #[serde(skip_serializing_if = "is_false")]
    value_type: bool,
    #[serde(skip_serializing_if = "is_default_i32")]
    size_offset: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    size_offset_symbol: Option<&'a str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    fields: Vec<FieldEntry<'a>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    methods: Vec<MethodEntry<'a>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    properties: Vec<PropertyEntry<'a>>,
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    custom_attributes: &'a [CustomAttribute],
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PropertyEntry<'a> {
    name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    get: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    set: Option<&'a str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    custom_attributes: Vec<&'a CustomAttribute>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FieldEntry<'a> {
    name: &'a str,
    r#type: &'a str,
    attributes: u16,
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    custom_attributes: &'a [CustomAttribute],
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MethodEntry<'a> {
    name: &'a str,
    return_type: &'a str,
    parameters: Vec<ParamEntry<'a>>,
    flags: u16,
    #[serde(skip_serializing_if = "is_default_u16")]
    iflags: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    symbol: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    overrides: Option<&'a str>,
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    custom_attributes: &'a [CustomAttribute],
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ParamEntry<'a> {
    name: &'a str,
    r#type: &'a str,
    attributes: u16,
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    custom_attributes: &'a [CustomAttribute],
}

/// Serialize one assembly's declarations as a `merge_types.json` manifest
/// string. Declarations keep their relative order: a type referencing
/// another from the same manifest must come later.
pub fn manifest_json(assembly: &str, code_file: Option<&str>, decls: &[Decl]) -> String {
    let manifest = Manifest {
        schema_version: 1,
        assembly_name: assembly,
        code_file,
        types: decls.iter().map(type_entry).collect(),
    };
    serde_json::to_string_pretty(&manifest).expect("manifest serialization failed")
}

fn type_entry(d: &Decl) -> TypeEntry<'_> {
    TypeEntry {
        namespace: &d.namespace,
        name: &d.name,
        parent: d.parent.as_deref(),
        interfaces: d.interfaces.iter().map(String::as_str).collect(),
        attributes: d.attributes as u32,
        type_enum: &d.type_enum,
        value_type: d.value_type,
        size_offset: d.size_offset as i32,
        size_offset_symbol: d.size_offset_symbol.as_deref(),
        fields: d
            .fields
            .iter()
            .map(|f| FieldEntry {
                name: &f.name,
                r#type: &f.ty,
                attributes: f.attributes as u16,
                custom_attributes: &f.custom_attributes,
            })
            .collect(),
        methods: d.methods.iter().map(method_entry).collect(),
        properties: properties(&d.methods),
        custom_attributes: &d.custom_attributes,
    }
}

/// A method with `property:` attributes that is no accessor of a property.
pub fn misplaced_property_attributes(methods: &[Method]) -> Option<&Method> {
    let properties = properties(methods);
    methods.iter().find(|m| {
        !m.property_attributes.is_empty()
            && !properties
                .iter()
                .any(|p| p.get == Some(&*m.name) || p.set == Some(&*m.name))
    })
}

/// The properties that a type's accessors make up. As in C#, those are methods
/// named `get_X` and `set_X`; without the property itself, reflection only
/// sees the methods. Accessors of the same name that do not belong together
/// (one is static, or the types differ) make the getter's property only.
fn properties(methods: &[Method]) -> Vec<PropertyEntry<'_>> {
    const STATIC: i64 = METHOD_ATTRIBUTE_STATIC as i64;
    /// Name, type and staticness of the property.
    fn getter(m: &Method) -> Option<(&str, &str, i64)> {
        let name = m.name.strip_prefix("get_").filter(|n| !n.is_empty())?;
        (m.params.is_empty() && m.return_ty != "void").then_some((
            name,
            &*m.return_ty,
            m.flags & STATIC,
        ))
    }
    fn setter(m: &Method) -> Option<(&str, &str, i64)> {
        let name = m.name.strip_prefix("set_").filter(|n| !n.is_empty())?;
        match &*m.params {
            [value] if m.return_ty == "void" => Some((name, &*value.ty, m.flags & STATIC)),
            _ => None,
        }
    }

    let mut entries: Vec<PropertyEntry<'_>> = Vec::new();
    for m in methods {
        let Some(property) = getter(m) else { continue };
        let set = methods.iter().find(|s| setter(s) == Some(property));
        entries.push(PropertyEntry {
            name: property.0,
            get: Some(&m.name),
            set: set.map(|s| &*s.name),
            custom_attributes: std::iter::once(m)
                .chain(set)
                .flat_map(|accessor| &accessor.property_attributes)
                .collect(),
        });
    }
    for m in methods {
        if let Some((name, ..)) = setter(m)
            && !entries.iter().any(|e| e.name == name)
        {
            entries.push(PropertyEntry {
                name,
                get: None,
                set: Some(&m.name),
                custom_attributes: m.property_attributes.iter().collect(),
            });
        }
    }
    entries
}

fn method_entry(m: &Method) -> MethodEntry<'_> {
    MethodEntry {
        name: &m.name,
        return_type: &m.return_ty,
        parameters: m
            .params
            .iter()
            .map(|p| ParamEntry {
                name: &p.name,
                r#type: &p.ty,
                attributes: 0,
                custom_attributes: &p.custom_attributes,
            })
            .collect(),
        flags: m.flags as u16,
        iflags: m.iflags as u16,
        symbol: m.symbol.as_deref(),
        overrides: m.overrides.as_deref(),
        custom_attributes: &m.custom_attributes,
    }
}

/// The assembly names present in `decls`, sorted.
pub fn assembly_names(decls: &[Decl]) -> Vec<&str> {
    let mut names: Vec<&str> = decls.iter().map(|d| d.assembly.as_str()).collect();
    names.sort_unstable();
    names.dedup();
    names
}
