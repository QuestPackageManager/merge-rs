//! End-to-end check of the macro pipeline: derives populate the registries
//! at link time, and `manifest_json` serializes them into the exact shape
//! the Merge fork's `merge_types.json` loader expects.

#![allow(dead_code, non_snake_case)]

use merge_rs::{CustomType, merge_impl};

#[derive(CustomType)]
#[merge(
    assembly = "IntegrationAsm",
    namespace = "Test",
    parent = "System.Object",
    interfaces = ["System.IDisposable", "System.IComparable"],
    size_offset = 8,
)]
struct Simple {
    x: i32,
    y: f32,
    #[merge(type = "System.String")]
    label: *const core::ffi::c_void,
    arr: *mut u64,
    ptr: *const i8,
}

#[derive(CustomType)]
#[merge(
    assembly = "IntegrationAsm",
    namespace = "",
    type_enum = "valuetype",
    value_type = true
)]
struct Other {
    flag: bool,
}

#[derive(CustomType)]
#[merge(assembly = "OtherAsm", namespace = "Test")]
struct InAnotherAssembly {
    n: u16,
}

#[merge_impl]
impl Simple {
    /// Implementation for the manifest method, dlsym'd as its Rust name.
    #[merge_method(
        flags = 0x6 | 0x80 | 0x100 | 0x400,
        overrides = "System.Object::GetHashCode",
    )]
    #[unsafe(no_mangle)]
    pub extern "C" fn Simple_Compute(_this: *mut core::ffi::c_void, count: i32) -> i32 {
        // Reference the parameter so it is not optimized away in debug too.
        count * 2
    }

    #[merge_method(symbol = false, iflags = 8)]
    pub fn Declared(&self, #[merge(ty = "System.String")] _name: *const core::ffi::c_void) {}
}

fn parse(json: &str) -> serde_json::Value {
    serde_json::from_str(json).unwrap_or_else(|e| panic!("manifest is not valid JSON: {e}\n{json}"))
}

#[test]
fn registries_are_populated() {
    assert!(merge_rs::TYPES.len() >= 3);
    assert!(merge_rs::METHODS.len() >= 2);
    assert!(merge_rs::assembly_names().contains(&"IntegrationAsm"));
}

#[test]
fn manifest_shape_matches_merge_schema() {
    let json = parse(&merge_rs::manifest_json(
        "IntegrationAsm",
        Some("libintegration.so"),
    ));
    assert_eq!(json["schemaVersion"], 1);
    assert_eq!(json["assemblyName"], "IntegrationAsm");
    assert_eq!(json["codeFile"], "libintegration.so");

    let simple = json["types"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "Simple")
        .expect("Simple declared");
    assert_eq!(simple["namespace"], "Test");
    assert_eq!(simple["parent"], "System.Object");
    assert_eq!(simple["interfaces"][0], "System.IDisposable");
    assert_eq!(simple["interfaces"][1], "System.IComparable");
    assert_eq!(simple["sizeOffset"], 8);
    // attributes default: Public | AutoClass | BeforeFieldInit
    assert_eq!(simple["attributes"], 0x0010_0021);
    // typeEnum "class" is the format default and omitted.
    assert!(simple.get("typeEnum").is_none());

    let field = |name: &str| {
        simple["fields"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["name"] == name)
            .cloned()
            .unwrap_or_else(|| panic!("field {name} declared"))
    };
    assert_eq!(field("x")["type"], "int32");
    assert_eq!(field("y")["type"], "float");
    assert_eq!(field("label")["type"], "System.String");
    assert_eq!(field("arr")["type"], "uint64*");
    assert_eq!(field("ptr")["type"], "sbyte*");
    assert_eq!(field("x")["attributes"], 1);

    let method = |name: &str| {
        simple["methods"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["name"] == name)
            .cloned()
            .unwrap_or_else(|| panic!("method {name} declared"))
    };
    let compute = method("Simple_Compute");
    assert_eq!(compute["returnType"], "int32");
    assert_eq!(compute["parameters"][0]["name"], "count");
    assert_eq!(compute["parameters"][0]["type"], "int32");
    assert_eq!(compute["flags"], 0x6 | 0x80 | 0x100 | 0x400);
    assert_eq!(compute["symbol"], "Simple_Compute");
    assert_eq!(compute["overrides"], "System.Object::GetHashCode");

    let declared = method("Declared");
    assert_eq!(declared["returnType"], "void");
    assert_eq!(declared["parameters"][0]["type"], "System.String");
    assert_eq!(declared["iflags"], 8);
    // symbol = false: no implementation pointer in the manifest.
    assert!(declared.get("symbol").is_none());
}

#[test]
fn defaults_and_value_types() {
    let json = parse(&merge_rs::manifest_json("IntegrationAsm", None));
    let other = json["types"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "Other")
        .expect("Other declared");
    assert_eq!(other["namespace"], "");
    assert_eq!(other["typeEnum"], "valuetype");
    assert_eq!(other["valueType"], true);
    assert!(other.get("parent").is_none(), "Merge defaults the parent");
    assert!(other.get("codeFile").is_none());
    assert!(
        json.as_object().unwrap().contains_key("types"),
        "one assembly per manifest file"
    );
}

#[test]
fn assemblies_are_split() {
    let other_asm = parse(&merge_rs::manifest_json("OtherAsm", None));
    assert_eq!(other_asm["assemblyName"], "OtherAsm");
    assert_eq!(other_asm["types"].as_array().unwrap().len(), 1);

    // IntegrationAsm types must not leak into OtherAsm's manifest.
    let text = other_asm.to_string();
    assert!(!text.contains("Simple"));
}
