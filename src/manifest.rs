//! Build-time manifest emission: turns the [`crate::registry`] slices into
//! `merge_types.json` manifests for the Merge qmod, following the SongCore
//! oxidize practice of keeping the manifest a build artifact, not a runtime
//! side effect.
//!
//! The emitted JSON matches the Merge fork's manifest format exactly
//! (<https://github.com/Fernthedev/Merge/blob/dev/qpm2/shared/merge-types.schema.json>):
//! one assembly per file, with `schemaVersion`, `assemblyName`, optional
//! `codeFile`, and `types`. Format defaults that the loader already applies
//! (`typeEnum: "class"`, zero sizes, absent symbols) are omitted.
//!
//! Consume it from a small emit binary in your mod's package (bins link
//! your lib crate, so they see every registered type) using
//! [`crate::emit_manifest_main`], or drive [`write_manifests`] yourself.

use std::io;
use std::path::Path;

use serde::Serialize;

use crate::registry::{METHODS, TYPES};
use crate::schema::{MethodRegistration, TypeSchema};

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

/// A `merge_types.json` manifest, exactly as Merge's reflect-cpp loader
/// reads it.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest<'a> {
    pub schema_version: u32,
    pub assembly_name: &'a str,
    /// The `.so` Merge dlopens to resolve method `symbol`s.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code_file: Option<&'a str>,
    pub types: Vec<TypeEntry<'a>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TypeEntry<'a> {
    #[serde(rename = "namespace")]
    pub namespace: &'a str,
    pub name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub interfaces: Vec<String>,
    /// TypeAttributes; Merge's loader defaults to 0 when absent.
    pub attributes: u32,
    #[serde(skip_serializing_if = "is_default_str_class")]
    pub type_enum: &'a str,
    #[serde(skip_serializing_if = "is_false")]
    pub value_type: bool,
    #[serde(skip_serializing_if = "is_default_i32")]
    pub size_offset: i32,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<FieldEntry<'a>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub methods: Vec<MethodEntry<'a>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FieldEntry<'a> {
    pub name: &'a str,
    pub r#type: String,
    pub attributes: u16,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MethodEntry<'a> {
    pub name: &'a str,
    pub return_type: String,
    pub parameters: Vec<ParameterEntry<'a>>,
    pub flags: u16,
    #[serde(skip_serializing_if = "is_default_u16")]
    pub iflags: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub symbol: Option<&'a str>,
    /// `"Ns.Base.Type::MethodName"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overrides: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ParameterEntry<'a> {
    pub name: &'a str,
    pub r#type: String,
    pub attributes: u16,
}

/// The assembly names that have registered types, sorted.
pub fn assembly_names() -> Vec<&'static str> {
    let mut names: Vec<&'static str> = TYPES.iter().map(|t| t.assembly).collect();
    names.sort_unstable();
    names.dedup();
    names
}

/// Builds the manifest value for one assembly.
pub fn manifest<'a>(assembly: &'a str, code_file: Option<&'a str>) -> Manifest<'a> {
    Manifest {
        schema_version: 1,
        assembly_name: assembly,
        code_file,
        // Registration order within the assembly is preserved: a type
        // referencing one from the same manifest must come later.
        types: TYPES
            .iter()
            .filter(|t| t.assembly == assembly)
            .map(type_entry)
            .collect(),
    }
}

/// Serializes one assembly's types as a `merge_types.json` manifest string.
pub fn manifest_json(assembly: &str, code_file: Option<&str>) -> String {
    // The structures are built entirely from &'static data, so serialization
    // cannot fail.
    serde_json::to_string_pretty(&manifest(assembly, code_file))
        .expect("manifest serialization failed")
}

/// Serializes one manifest per assembly with registered types.
pub fn manifests(code_file: Option<&str>) -> Vec<(&'static str, String)> {
    let all: Vec<&TypeSchema> = TYPES.iter().collect();
    warn_orphans(&all);
    assembly_names()
        .into_iter()
        .map(|assembly| (assembly, manifest_json(assembly, code_file)))
        .collect()
}

/// Writes every registered assembly's manifest:
///
/// * no assemblies: warns and returns 0;
/// * one assembly: to `out` as a file (e.g. `merge_types.json`);
/// * several assemblies: `out` is treated as a directory and each manifest
///   is written as `merge_types.<assembly>.json` in it (all are picked up by
///   Merge's `LoadAll`).
///
/// Returns the total number of types written.
pub fn write_manifests(out: impl AsRef<Path>, code_file: Option<&str>) -> io::Result<usize> {
    let manifests = manifests(code_file);
    match manifests.len() {
        0 => {
            eprintln!(
                "merge-rs: warning: no registered types found; \
                 make sure the emit binary links every crate with #[derive(CustomType)]"
            );
            Ok(0)
        }
        1 => {
            std::fs::write(out, &manifests[0].1)?;
            Ok(TYPES.len())
        }
        _ => {
            let out = out.as_ref();
            std::fs::create_dir_all(out)?;
            for (assembly, json) in &manifests {
                std::fs::write(out.join(format!("merge_types.{assembly}.json")), json)?;
            }
            Ok(TYPES.len())
        }
    }
}

/// Methods whose (namespace, type name) matches no derived type: reported
/// instead of silently dropped.
fn warn_orphans(known_types: &[&TypeSchema]) {
    for orphan in METHODS.iter() {
        let matched = known_types
            .iter()
            .any(|t| t.namespace == orphan.namespace && t.name == orphan.type_name);
        if !matched {
            eprintln!(
                "merge-rs: warning: method {} on {}.{} has no #[derive(CustomType)] type; skipped",
                orphan.method.name, orphan.namespace, orphan.type_name
            );
        }
    }
}

fn type_entry(ty: &'static TypeSchema) -> TypeEntry<'static> {
    TypeEntry {
        namespace: ty.namespace,
        name: ty.name,
        parent: ty.parent.as_ref().map(|p| p.to_ref_string()),
        interfaces: ty.interfaces.iter().map(|i| i.to_ref_string()).collect(),
        attributes: ty.attrs,
        type_enum: ty.type_enum,
        value_type: ty.value_type,
        size_offset: ty.size_offset,
        fields: ty
            .fields
            .iter()
            .map(|f| FieldEntry {
                name: f.name,
                r#type: f.ty.to_ref_string(),
                attributes: f.attrs,
            })
            .collect(),
        methods: METHODS
            .iter()
            .filter(|m| m.namespace == ty.namespace && m.type_name == ty.name)
            .map(method_entry)
            .collect(),
    }
}

fn method_entry(m: &'static MethodRegistration) -> MethodEntry<'static> {
    MethodEntry {
        name: m.method.name,
        return_type: m.method.return_ty.to_ref_string(),
        parameters: m
            .method
            .params
            .iter()
            .map(|p| ParameterEntry {
                name: p.name,
                r#type: p.ty.to_ref_string(),
                attributes: p.attrs,
            })
            .collect(),
        flags: m.method.flags,
        iflags: m.method.iflags,
        symbol: m.method.symbol,
        overrides: m.overrides.as_ref().map(|o| o.to_ref_string()),
    }
}
