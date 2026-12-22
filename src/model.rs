//! The owned declaration model and its serialization to the Merge
//! manifest format. Everything is `String`/`Vec` (parsed from arbitrary
//! source at build time), and the emitted JSON matches Merge's loader
//! exactly: one assembly per manifest, with `schemaVersion`,
//! `assemblyName`, optional `codeFile`, and `types`. Format defaults the
//! loader already applies (`typeEnum: "class"`, zero sizes, absent
//! symbols) are omitted.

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
    /// TypeAttributes (wide: includes the layout bits above 0xFFFF).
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
    pub methods: Vec<Method>,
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

/// A declared field.
#[derive(Clone, Debug)]
pub struct Field {
    pub name: String,
    pub ty: String,
    /// FieldAttributes; defaults to public (1).
    pub attributes: i64,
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
}

/// A declared method parameter.
#[derive(Clone, Debug)]
pub struct Param {
    pub name: String,
    pub ty: String,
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
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FieldEntry<'a> {
    name: &'a str,
    r#type: &'a str,
    attributes: u16,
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
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ParamEntry<'a> {
    name: &'a str,
    r#type: &'a str,
    attributes: u16,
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
            })
            .collect(),
        methods: d.methods.iter().map(method_entry).collect(),
    }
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
            })
            .collect(),
        flags: m.flags as u16,
        iflags: m.iflags as u16,
        symbol: m.symbol.as_deref(),
        overrides: m.overrides.as_deref(),
    }
}

/// The assembly names present in `decls`, sorted.
pub fn assembly_names(decls: &[Decl]) -> Vec<&str> {
    let mut names: Vec<&str> = decls.iter().map(|d| d.assembly.as_str()).collect();
    names.sort_unstable();
    names.dedup();
    names
}
