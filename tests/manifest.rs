//! End-to-end check of the build-time pipeline: `scan::emit` scans a
//! fixture source tree, parses every `merge_type!` block with the very
//! parser the proc macro expands from, and serializes the declarations into
//! the exact shape the Merge fork's `merge_types.json` loader expects.

use std::path::{Path, PathBuf};

use serde_json::Value;

/// A fixture tree, deleted when the test ends (fixtures live in the temp
/// directory; without this they would pile up there one per test per run).
struct TempDir(PathBuf);

impl std::ops::Deref for TempDir {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn fixture(name: &str, sources: &[(&str, &str)]) -> TempDir {
    let dir = std::env::temp_dir().join(format!("merge-rs-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (file, text) in sources {
        let path = dir.join("src").join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    TempDir(dir)
}

fn emit(name: &str, sources: &[(&str, &str)], code_file: Option<&str>) -> (TempDir, PathBuf) {
    let dir = fixture(name, sources);
    let out = dir.join("out");
    mergegen::scan::emit(&dir, &out, code_file).unwrap();
    (dir, out)
}

fn errors(name: &str, src: &str) -> Vec<String> {
    let dir = fixture(name, &[("lib.rs", src)]);
    mergegen::scan::emit(&dir, &dir.join("out"), None).unwrap_err()
}

fn read(path: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

const SIMPLE: &str = r#"
merge_type! {
    #[merge(assembly = "Test", namespace = "Ns", size_offset = 8)]
    class Simple {
        x: i32,
        #[merge(type = "System.String")]
        label: (),
        arr: [i32; 4],
        ptr: *const u8,
    }
}

merge_type! {
    #[merge(assembly = "Test", namespace = "Ns", type_enum = "valuetype", value_type = true)]
    struct Other {
        a: f32,
    }
}

merge_type! {
    #[merge(assembly = "Other", name = "InAnotherAssembly")]
    struct Third;
}
"#;

#[test]
fn manifest_shape_matches_merge_schema() {
    let (_dir, out) = emit("shape", &[("lib.rs", SIMPLE)], Some("libtest.so"));
    // One file per assembly: Test + Other.
    let test = read(&out.join("merge_types.Test.json"));
    assert_eq!(test["schemaVersion"], 1);
    assert_eq!(test["assemblyName"], "Test");
    assert_eq!(test["codeFile"], "libtest.so");

    let simple = &test["types"][0];
    assert_eq!(simple["namespace"], "Ns");
    assert_eq!(simple["name"], "Simple");
    assert!(simple.get("parent").is_none(), "absent parent is omitted");
    assert_eq!(simple["sizeOffset"], 8);
    assert_eq!(simple["attributes"], 0x0010_0021);
    assert!(
        simple.get("typeEnum").is_none(),
        "class is the loader default"
    );
    let fields = simple["fields"].as_array().unwrap();
    assert_eq!(fields[0]["type"], "int32");
    assert_eq!(fields[1]["type"], "System.String");
    assert_eq!(fields[2]["type"], "int32[]");
    assert_eq!(fields[3]["type"], "byte*");
    for f in fields {
        assert_eq!(f["attributes"], 1, "default field attributes are public");
    }

    let other = &test["types"][1];
    assert_eq!(other["typeEnum"], "valuetype");
    assert_eq!(other["valueType"], true);

    // Second assembly goes to its own manifest; codeFile applies to all of
    // them (the symbols all live in the same built .so).
    let other_asm = read(&out.join("merge_types.Other.json"));
    assert_eq!(other_asm["types"][0]["name"], "InAnotherAssembly");
    assert_eq!(other_asm["codeFile"], "libtest.so");
}

const METHODS: &str = r#"
merge_type! {
    #[merge(assembly = "Test", namespace = "Ns")]
    struct Simple {
        x: i32,
    }

    export impl Simple {
        #[merge(flags = 0x6 | 0x80 | 0x100, overrides = "System.Object::Finalize")]
        fn Declared(&self) -> i32 { 0 }

        #[merge(name = "Dispose", iflags = 8)]
        fn Dispose(&self, #[merge(ty = "System.String")] _name: *const core::ffi::c_void) {}

        fn Static(count: i32) {}
    }
}
"#;

#[test]
fn single_assembly_uses_default_file_name() {
    let (_dir, out) = emit("single", &[("lib.rs", METHODS)], None);
    assert!(out.join("merge_types.json").is_file());
}

#[test]
fn methods_attach_with_defaults() {
    let (_dir, out) = emit("methods", &[("lib.rs", METHODS)], Some("libtest.so"));
    let manifest = read(&out.join("merge_types.json"));
    let methods = manifest["types"][0]["methods"].as_array().unwrap();
    assert_eq!(methods.len(), 3);

    let declared = &methods[0];
    assert_eq!(declared["name"], "Declared");
    assert_eq!(declared["returnType"], "int32");
    // The receiver is not a manifest parameter.
    assert!(declared["parameters"].as_array().unwrap().is_empty());
    assert_eq!(declared["flags"], 0x6 | 0x80 | 0x100);
    // Deterministic symbol: the macro emits a shim under exactly this name.
    assert_eq!(declared["symbol"], "__merge_Simple_Declared");
    assert_eq!(declared["overrides"], "System.Object::Finalize");
    assert!(declared.get("iflags").is_none(), "zero iflags is omitted");

    let dispose = &methods[1];
    assert_eq!(dispose["name"], "Dispose");
    assert_eq!(dispose["returnType"], "void");
    assert_eq!(dispose["parameters"][0]["name"], "_name");
    assert_eq!(dispose["parameters"][0]["type"], "System.String");
    assert_eq!(dispose["flags"], 0x6 | 0x80, "default MethodAttributes");
    assert_eq!(dispose["iflags"], 8);

    // No receiver => C# static: the Static attribute bit is automatic.
    let static_ = &methods[2];
    assert_eq!(static_["flags"], 0x6 | 0x80 | 0x10);
    assert_eq!(static_["parameters"][0]["type"], "int32");
}

#[test]
fn symbols_follow_type_and_method_names() {
    // The default symbol is computed by the shared helper both the macro
    // (shim) and the scanner (manifest) call.
    assert_eq!(
        mergegen::merge_type::symbol("Foo", "Awake"),
        "__merge_Foo_Awake"
    );
    // Link-unsafe C# characters are flattened, never dropped.
    assert_eq!(
        mergegen::merge_type::symbol("A.B", "get_Item"),
        "__merge_A_B_get_Item"
    );
}

#[test]
fn tuple_structs_and_nested_mods_are_scanned() {
    let src = r#"
mod inner {
    merge_type! {
        #[merge(assembly = "Test")]
        pub struct Pair(#[merge(name = "lo")] pub i32, #[merge(name = "hi")] pub i32);
    }
}
"#;
    let (_dir, out) = emit("nested", &[("lib.rs", src)], None);
    let manifest = read(&out.join("merge_types.json"));
    let ty = &manifest["types"][0];
    assert_eq!(ty["name"], "Pair");
    assert_eq!(ty["fields"][0]["name"], "lo");
    assert_eq!(ty["fields"][1]["name"], "hi");
}

#[test]
fn positional_sugar_and_aliases() {
    // `#[merge("Assembly", "Namespace", inherits = ..., implements = [...])]`
    // is sugar for assembly/namespace/parent/interfaces.
    let src = r#"
merge_type! {
    #[merge("MyAsm", "My.Ns", inherits = "UnityEngine.Component", implements = ["System.IDisposable"])]
    struct Sugared;

    trait impl a::b::IDisposable for Sugared {
        fn Dispose(&self) {}
    }
}
"#;
    let (_dir, out) = emit("sugar", &[("lib.rs", src)], None);
    let manifest = read(&out.join("merge_types.json"));
    assert_eq!(manifest["assemblyName"], "MyAsm");
    let ty = &manifest["types"][0];
    assert_eq!(ty["namespace"], "My.Ns");
    assert_eq!(ty["parent"], "UnityEngine.Component");
    assert_eq!(ty["interfaces"][0], "System.IDisposable");
}

#[test]
fn runtime_namespace_leaves_the_manifest_alone() {
    // Only the generated `merge_class` lookup uses it.
    let src = r#"
merge_type! {
    #[merge(namespace = "Base", runtime_namespace = crate::names::namespace)]
    class Renamed {}
}
"#;
    let (_dir, out) = emit("runtime-ns", &[("lib.rs", src)], None);
    let manifest = read(&out.join("merge_types.json"));
    assert_eq!(manifest["types"][0]["namespace"], "Base");
    assert!(
        errors(
            "runtime-ns-str",
            &src.replace("crate::names::namespace", "\"Ns\"")
        )
        .iter()
        .any(|e| e.contains("`runtime_namespace` must be a Rust path"))
    );
}

#[test]
fn plain_items_are_not_manifest_sources() {
    // Types outside merge_type! blocks are ordinary Rust: nothing emitted.
    let src = r#"
pub struct Plain { pub x: i32 }
impl Plain { pub fn m(&self) {} }
"#;
    let dir = fixture("plain", &[("lib.rs", src)]);
    let emitted = mergegen::scan::emit(&dir, &dir.join("out"), None).unwrap();
    assert_eq!(emitted.type_count, 0);
    assert!(
        emitted
            .warnings
            .iter()
            .any(|w| w.contains("no `merge_type!`"))
    );
}

#[test]
fn struct_is_a_value_type_class_is_a_reference_type() {
    // The declaration keyword carries the type kind: `struct` declares a
    // value type (ValueType + sequential packing), `class` a reference
    // type. A unit `struct` cannot hold managed fields, so it stays a
    // plain class.
    let src = r#"
merge_type! {
    #[merge("MyMod")]
    struct Pair { pub a: i32, pub b: f32 }
}
merge_type! {
    #[merge("MyMod")]
    class Ref { pub a: i32 }
}
merge_type! {
    #[merge("MyMod")]
    struct Marker;
}
"#;
    let (_dir, out) = emit("kind", &[("lib.rs", src)], None);
    let m = read(&out.join("merge_types.json"));
    let types = m["types"].as_array().unwrap();
    let pair = &types[0];
    assert_eq!(pair["typeEnum"], "valuetype");
    assert_eq!(pair["valueType"], true);
    // Public | AutoClass | BeforeFieldInit | SequentialLayout.
    assert_eq!(pair["attributes"], 0x0090_0021);
    let refs = &types[1];
    assert!(
        refs.get("typeEnum").is_none(),
        "class is the loader default"
    );
    assert_eq!(refs.get("valueType"), None);
    assert_eq!(refs["attributes"], 0x0010_0021);
    // Unit struct: no managed field can exist, so it is not a value type.
    assert!(types[2].get("typeEnum").is_none());
    assert_eq!(types[2].get("valueType"), None);
}

#[test]
fn method_flags_are_words_or_named_expressions() {
    // Bare words OR onto the defaults; `flags =` with names or literals
    // replaces them.
    let src = r#"
merge_type! {
    #[merge("MyMod")]
    struct S;

    export impl S {
        #[merge(virtual, newslot)]
        fn A(&self) {}

        #[merge(flags = virtual | 0x100)]
        fn B(&self) {}

        #[merge(flags = 0x6 | 0x80)]
        fn C(&self) {}
    }
}
"#;
    let (_dir, out) = emit("flag-words", &[("lib.rs", src)], None);
    let m = read(&out.join("merge_types.json"));
    let methods = m["types"][0]["methods"].as_array().unwrap();
    // Public | HideBySig, plus the requested words.
    assert_eq!(methods[0]["flags"], 0x6 | 0x80 | 0x40 | 0x100);
    // `flags =` replaces the defaults whole, names and literals mixed.
    assert_eq!(methods[1]["flags"], 0x40 | 0x100);
    assert_eq!(methods[2]["flags"], 0x6 | 0x80);
}

#[test]
fn signature_flag_words_virtual_and_new() {
    // `virtual fn` fills a base vtable slot; `new fn` claims a fresh one
    // (both spellable as `#[merge(virtual)]` / `#[merge(newslot)]` too);
    // they combine, in either order, around visibility.
    let src = r#"
merge_type! {
    #[merge("MyMod")]
    struct S;

    export impl S {
        virtual fn V(&self) {}
        new fn N(&self) {}
        virtual new fn VN(&self) {}
        new pub virtual fn NV(&self) {}
        fn Plain(&self) {}
    }
}
"#;
    let (_dir, out) = emit("sig-flags", &[("lib.rs", src)], None);
    let m = read(&out.join("merge_types.json"));
    let methods = m["types"][0]["methods"].as_array().unwrap();
    let base = 0x6 | 0x80;
    assert_eq!(methods[0]["flags"], base | 0x40);
    assert_eq!(methods[1]["flags"], base | 0x100);
    assert_eq!(methods[2]["flags"], base | 0x40 | 0x100);
    assert_eq!(methods[3]["name"], "NV");
    assert_eq!(methods[3]["flags"], base | 0x40 | 0x100);
    assert_eq!(methods[4]["flags"], base);
    // The Rust item keeps its visibility after the words are stripped.
    assert_eq!(methods[3]["symbol"], "__merge_S_NV");
}

#[test]
fn signature_flag_words_reject_statics() {
    // No instance, no vtable: `virtual`/`new` cannot apply to a static.
    let src = r#"
merge_type! {
    #[merge("MyMod")]
    struct S;

    export impl S {
        new fn Make() -> bool { true }
    }
}
"#;
    let errs = errors("sig-static", src);
    assert!(errs[0].contains("mutually exclusive"), "{errs:?}");
}

#[test]
fn interface_implementations_are_always_final_virtual_newslot() {
    // Interface method implementations compile (in C#) as sealed virtual
    // methods claiming a new slot; the macro always marks `trait impl`
    // methods of a declared interface that way.
    let src = r#"
merge_type! {
    #[merge("MyMod", implements = ["System.IDisposable"])]
    struct S;

    trait impl a::idisposable::IDisposable for S {
        fn Dispose(&self) {}
    }
}
"#;
    let (_dir, out) = emit("iface-flags", &[("lib.rs", src)], None);
    let m = read(&out.join("merge_types.json"));
    let methods = m["types"][0]["methods"].as_array().unwrap();
    // Public | Virtual | Final | HideBySig | NewSlot.
    assert_eq!(methods[0]["flags"], 0x6 | 0x40 | 0x20 | 0x80 | 0x100);
}

#[test]
fn cordl_contract_traits_link_to_the_type_they_name() {
    // cordl's bindings give interfaces and abstract classes a contract
    // trait named `<Type>_Methods`; it links to `<Type>`, stripping the
    // arity the bindings' idents add (`ArrayPool_1_Methods` for `ArrayPool`1`).
    let src = r#"
merge_type! {
    #[merge("MyMod", implements = ["System.IDisposable"])]
    struct S;

    trait impl bs_cordl::System::IDisposable_Methods for S {
        fn Dispose(&self) {}
    }
}
"#;
    let (_dir, out) = emit("contract-name", &[("lib.rs", src)], None);
    let m = read(&out.join("merge_types.json"));
    let methods = m["types"][0]["methods"].as_array().unwrap();
    // The `_Methods` suffix is stripped like the arity: same interface,
    // same flags, overrides linking to it.
    assert_eq!(methods[0]["flags"], 0x6 | 0x40 | 0x20 | 0x80 | 0x100);
    assert_eq!(methods[0]["overrides"], "System.IDisposable::Dispose");
}

#[test]
fn static_flag_must_agree_with_the_receiver() {
    let src = r#"
merge_type! {
    #[merge("MyMod")]
    struct S;

    export impl S {
        #[merge(static)]
        fn A(&self) {}
    }
}
"#;
    let errs = errors("static-recv", src);
    assert!(errs[0].contains("receiver disagree"), "{errs:?}");
}

#[test]
fn unknown_flag_words_are_errors() {
    let src = r#"
merge_type! {
    #[merge("MyMod")]
    struct S;

    export impl S {
        #[merge(virtul)]
        fn A(&self) {}
    }
}
"#;
    let errs = errors("bad-flag", src);
    assert!(errs[0].contains("unknown method flag `virtul`"), "{errs:?}");
}

#[test]
fn manifest_files_are_named_after_the_crate() {
    // Every mod ships its own manifest file (`chroma.json` for the chroma
    // crate), so mods sharing the Mods directory cannot overwrite each
    // other. Multi-assembly mods get `<crate>.<assembly>.json`.
    let dir = fixture("crate-stem", &[("lib.rs", SIMPLE)]);
    std::fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname = \"chroma\"\nversion = \"0.1.0\"\n\n[features]\nx = []\n",
    )
    .unwrap();
    let out = dir.join("out");
    mergegen::scan::emit(&dir, &out, Some("libchroma.so")).unwrap();
    assert!(out.join("chroma.Test.json").is_file());
    assert!(out.join("chroma.Other.json").is_file());

    let dir = fixture("crate-stem-one", &[("lib.rs", ONE)]);
    std::fs::write(dir.join("Cargo.toml"), "[package]\nname = \"chroma\"\n").unwrap();
    let out = dir.join("out");
    mergegen::scan::emit(&dir, &out, None).unwrap();
    assert!(out.join("chroma.json").is_file());
}

#[test]
fn assembly_defaults_to_the_crate_name() {
    // No `assembly`: the type lands in an image named after the crate
    // (dashes become underscores, as in the crate name), never a shared one.
    let src = r#"
merge_type! {
    #[merge(namespace = "HitMod")]
    class HitCounter;
}
"#;
    let dir = fixture("assembly-default", &[("lib.rs", src)]);
    std::fs::write(dir.join("Cargo.toml"), "[package]\nname = \"hit-mod\"\n").unwrap();
    let out = dir.join("out");
    mergegen::scan::emit(&dir, &out, None).unwrap();
    let m = read(&out.join("hit-mod.json"));
    assert_eq!(m["assemblyName"], "hit_mod");
    assert_eq!(m["types"][0]["namespace"], "HitMod");
}

const ONE: &str = r#"
merge_type! {
    #[merge(assembly = "Chroma", namespace = "Chroma")]
    class Effect;
}
"#;

#[test]
fn inheritance_clause_is_sugar_for_parent_and_interfaces() {
    // `Name: Parent, Interface, ...`: the first entry parents, the rest
    // implement. Paths and manifest strings mix; binding rules still
    // apply. Interface enforcement keeps working off the clause.
    let src = r#"
merge_type! {
    #[merge("MyMod", "MyMod")]
    class C : bs_cordl::Zenject::Context, bs_cordl::System::IDisposable {
        x: i32,
    }

    trait impl crate::traits::IDisposable for C {
        fn Dispose(&self) {}
    }
}
"#;
    let (_dir, out) = emit("clause", &[("lib.rs", src)], None);
    let m = read(&out.join("merge_types.json"));
    let t = &m["types"][0];
    assert_eq!(t["parent"], "Zenject.Context");
    assert_eq!(t["interfaces"][0], "System.IDisposable");
}

#[test]
fn inheritance_clause_strings_and_unit_structs() {
    let src = r#"
merge_type! {
    #[merge("MyMod")]
    struct M : "UnityEngine.Component", "System.IDisposable";

    trait impl a::IDisposable for M {
        fn Dispose(&self) {}
    }
}
"#;
    let (_dir, out) = emit("clause-unit", &[("lib.rs", src)], None);
    let m = read(&out.join("merge_types.json"));
    let t = &m["types"][0];
    assert_eq!(t["parent"], "UnityEngine.Component");
    assert_eq!(t["interfaces"][0], "System.IDisposable");
}

#[test]
fn inheritance_clause_survives_generics_and_where() {
    // Angle-bracket depth tracking keeps `:` inside bounds from opening
    // a clause, and a trailing `where` stays on the struct.
    let src = r#"
merge_type! {
    #[merge("MyMod")]
    struct Pair<T> : "UnityEngine.Component", "System.IDisposable"
    where
        T: Clone,
    {
        t: T,
    }

    trait impl a::IDisposable for Pair<T> {
        fn Dispose(&self) {}
    }
}
"#;
    let (_dir, out) = emit("clause-where", &[("lib.rs", src)], None);
    let m = read(&out.join("merge_types.json"));
    let t = &m["types"][0];
    assert_eq!(t["name"], "Pair");
    assert_eq!(t["parent"], "UnityEngine.Component");
    assert_eq!(t["interfaces"][0], "System.IDisposable");
}

#[test]
fn clause_and_attributes_cannot_both_name_the_parent() {
    let src = r#"
merge_type! {
    #[merge("MyMod", parent = "System.Object")]
    class C : "System.IDisposable";
}
"#;
    let errs = errors("clause-conflict", src);
    assert!(errs[0].contains("not both"), "{errs:?}");
}

#[test]
fn clause_entries_must_be_paths_or_strings() {
    let src = r#"
merge_type! {
    #[merge("MyMod")]
    class C : 42;
}
"#;
    let errs = errors("clause-bad", src);
    assert!(errs[0].contains("binding paths"), "{errs:?}");
}

#[test]
fn attributes_accept_flag_words() {
    let src = r#"
merge_type! {
    #[merge("MyMod", sealed, serializable)]
    struct S;
}
"#;
    let (_dir, out) = emit("attr-words", &[("lib.rs", src)], None);
    let m = read(&out.join("merge_types.json"));
    assert_eq!(m["types"][0]["attributes"], 0x0010_0021 | 0x100 | 0x1000);
}

#[test]
fn bad_attributes_are_errors_with_locations() {
    let src = r#"
merge_type! {
    #[merge(assembly = "Test", attributes = FLAG)]
    struct Bad;
}
"#;
    let errs = errors("bad", src);
    assert_eq!(errs.len(), 1, "{errs:?}");
    // file:line:col: message (the attribute sits on line 3).
    assert!(errs[0].contains("lib.rs:3:"), "{}", errs[0]);
    assert!(errs[0].contains("unknown flag `FLAG`"), "{}", errs[0]);
}

#[test]
fn unknown_options_are_rejected() {
    let src = r#"
merge_type! {
    #[merge(assembly = "Test", namez = "typo")]
    struct Bad;
}
"#;
    let errs = errors("typo", src);
    assert!(
        errs[0].contains("unknown `merge` option `namez`"),
        "{}",
        errs[0]
    );
}

#[test]
fn stray_blocks_inside_merge_type_are_rejected() {
    let src = r#"
merge_type! {
    #[merge(assembly = "Test")]
    struct S;

    impl S {
        fn helper(&self) {}
    }
}
"#;
    let errs = errors("stray", src);
    assert!(errs[0].contains("put plain impls"), "{}", errs[0]);
}

// ---------------------------------------------------------------------------
// bs-cordl-rust style generated bindings
// ---------------------------------------------------------------------------

#[test]
fn cordl_binding_paths_inherit_implement_and_reference() {
    // A custom type that inherits a generated MonoBehaviour, implements a
    // generated interface, and holds generated types: `bs_cordl::` roots for
    // the published crate, `crate::` roots for vendored codegen, `__il::`
    // roots, `Gc<T>` managed pointers, generic bindings, and binding
    // primitives.
    let src = r#"
merge_type! {
    #[merge(
        "MyMod",
        "MyMod",
        inherits = bs_cordl::UnityEngine::MonoBehaviour,
        implements = [crate::System::IDisposable],
    )]
    struct Controller {
        // Managed pointer to a generated class: the manifest names the class.
        transform: Gc<bs_cordl::UnityEngine::Transform>,
        // Struct by value.
        position: crate::UnityEngine::Vector3,
        // Generic binding names the generic definition.
        children: bs_cordl::System::Collections::Generic::List_1<Gc<crate::UnityEngine::Transform>>,
        // Binding primitive.
        label: __il::Gc<__il::Il2CppString>,
    }

    // cordl-style method: safe `&self` body, exported through a generated
    // shim that takes the raw instance pointer.
    export impl Controller {
        fn Get(&self, idx: i32) -> Gc<bs_cordl::UnityEngine::Transform> { todo!() }
    }

    // The declared interface needs an implementation; overrides link to it.
    trait impl bs_cordl::System::idisposable::IDisposable for Controller {
        fn Dispose(&self) {}
    }
}
"#;
    let (_dir, out) = emit("cordl", &[("lib.rs", src)], Some("libmymod.so"));
    let m = read(&out.join("merge_types.json"));
    let t = &m["types"][0];
    // cordl type names keep the metadata casing (`MonoBehaviour`, exactly
    // what il2cpp spells), so joining the path segments spells the metadata
    // name. Where a name does differ in case, Merge's loader retries
    // metadata lookups case-insensitively, so it still binds.
    assert_eq!(t["parent"], concat!("UnityEngine.", "Mono", "Behaviour"));
    assert_eq!(t["interfaces"][0], "System.IDisposable");
    let f = t["fields"].as_array().unwrap();
    assert_eq!(f[0]["type"], "UnityEngine.Transform"); // Gc unwrapped, root stripped
    assert_eq!(f[1]["type"], "UnityEngine.Vector3"); // crate:: root stripped
    assert_eq!(f[2]["type"], "System.Collections.Generic.List`1"); // generic definition
    assert_eq!(f[3]["type"], "System.String"); // __il root stripped + Il2CppString map
    let method = &t["methods"][0];
    assert_eq!(method["returnType"], "UnityEngine.Transform"); // Gc unwrapped
    assert_eq!(method["parameters"][0]["name"], "idx");
    assert_eq!(method["parameters"][0]["type"], "int32");
    // Receiver => instance method: no static bit.
    assert_eq!(method["flags"], 0x6 | 0x80);
    assert_eq!(method["symbol"], "__merge_Controller_Get");
}

#[test]
fn trait_impl_exports_with_overrides() {
    let src = r#"
merge_type! {
    #[merge("MyMod", "MyMod", inherits = bs_cordl::UnityEngine::MonoBehaviour)]
    struct Controller;

    trait impl bs_cordl::UnityEngine::mono_behaviour::MonoBehaviour for Controller {
        fn Start(&mut self) {}
        fn OnDestroy(&mut self) {}
    }
}
"#;
    let (_dir, out) = emit("trait-impl", &[("lib.rs", src)], None);
    let m = read(&out.join("merge_types.json"));
    let methods = m["types"][0]["methods"].as_array().unwrap();
    assert_eq!(methods.len(), 2);
    // Overrides come from the trait path (root-stripped) + fn name.
    assert_eq!(methods[0]["name"], "Start");
    assert_eq!(methods[0]["overrides"], "UnityEngine.MonoBehaviour::Start");
    assert_eq!(
        methods[1]["overrides"],
        "UnityEngine.MonoBehaviour::OnDestroy"
    );
    // Instance methods: no static bit; `trait impl` methods are class
    // overrides, so `virtual` is always on.
    assert_eq!(methods[0]["flags"], 0x6 | 0x80 | 0x40);
    assert_eq!(methods[0]["symbol"], "__merge_Controller_Start");
}

#[test]
fn trait_impl_must_target_the_parent() {
    let src = r#"
merge_type! {
    #[merge("MyMod", inherits = UnityEngine::Component)]
    struct S;

    trait impl UnityEngine::mono_behaviour::MonoBehaviour for S {
        fn Start(&mut self) {}
    }
}
"#;
    let errs = errors("trait-parent", src);
    assert!(errs[0].contains("neither as the parent"), "{}", errs[0]);
}

#[test]
fn implements_requires_a_matching_trait_impl() {
    // `implements` promises the runtime the interface's method slots are
    // filled; a declaration with no `trait impl` block is rejected.
    let src = r#"
merge_type! {
    #[merge("MyMod", implements = ["System.IDisposable"])]
    struct S;

    export impl S {
        fn Other(&self) {}
    }
}
"#;
    let errs = errors("impl-missing", src);
    assert!(errs[0].contains("no `trait impl"), "{errs:?}");
    assert!(errs[0].contains("IDisposable"), "{errs:?}");
}

#[test]
fn trait_impl_can_target_a_declared_interface() {
    // A `trait impl` for a declared interface links overrides to it (not
    // the parent); generic arity matches across the two spellings.
    let src = r#"
merge_type! {
    #[merge("MyMod", inherits = "UnityEngine.Component",
            implements = ["System.Collections.Generic.IDictionary`2"])]
    struct S;

    trait impl a::b::component::Component for S {
        fn GetHashCode(&self) -> i32 { 0 }
    }

    trait impl a::b::generic::IDictionary_2 for S {
        fn Add(&self, k: i32, v: i32) {}
    }
}
"#;
    let (_dir, out) = emit("iface-impl", &[("lib.rs", src)], None);
    let m = read(&out.join("merge_types.json"));
    let methods = m["types"][0]["methods"].as_array().unwrap();
    let by_name: std::collections::BTreeMap<_, _> = methods
        .iter()
        .map(|me| {
            (
                me["name"].as_str().unwrap(),
                me["overrides"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(by_name["GetHashCode"], "UnityEngine.Component::GetHashCode");
    assert_eq!(
        by_name["Add"],
        "System.Collections.Generic.IDictionary`2::Add"
    );
}

#[test]
fn cordl_byref_is_rejected_with_a_hint() {
    let src = r#"
merge_type! {
    #[merge(assembly = "Test")]
    struct S {
        r: ByRefMut<crate::UnityEngine::Vector3>,
    }
}
"#;
    let errs = errors("byref", src);
    assert!(errs[0].contains("ByRefMut"), "{}", errs[0]);
    assert!(errs[0].contains("no manifest spelling"), "{}", errs[0]);
}

#[test]
fn exported_methods_reject_unsupported_signatures() {
    let src = r#"
merge_type! {
    #[merge(assembly = "Test")]
    struct S;

    export impl S {
        async fn Run(&self) {}
    }
}
"#;
    let errs = errors("async", src);
    assert!(errs[0].contains("cannot be unsafe, async"), "{}", errs[0]);
}

#[test]
fn native_fields_stay_out_of_the_manifest() {
    // `#[merge(native)]` fields are Rust-only storage behind the il2cpp
    // fields: the manifest lists none of them, only the exported symbol
    // holding their size, which Merge adds to the instance size.
    let src = r#"
merge_type! {
    #[merge(namespace = "HitMod")]
    class HitCounter : bs_cordl::UnityEngine::MonoBehaviour {
        hits: i32,
        #[merge(native)]
        history: Option<Box<Vec<f32>>>,
        #[merge(native)]
        best_streak: u32,
    }
}
"#;
    let (_dir, out) = emit("native-fields", &[("lib.rs", src)], Some("libhit.so"));
    let m = read(&out.join("merge_types.json"));
    let ty = &m["types"][0];
    let names: Vec<&str> = ty["fields"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["hits"]);
    assert_eq!(ty["sizeOffsetSymbol"], "__merge_HitCounter__native_size");

    // The GC never runs Rust destructors: a generated `protected override
    // Finalize` drops the native fields.
    let methods = ty["methods"].as_array().unwrap();
    assert_eq!(methods.len(), 1);
    assert_eq!(methods[0]["name"], "Finalize");
    assert_eq!(methods[0]["flags"], 0x4 | 0x40 | 0x80);
    assert_eq!(methods[0]["overrides"], "System.Object::Finalize");
    assert_eq!(methods[0]["symbol"], "__merge_HitCounter_Finalize");
}

#[test]
fn an_own_finalize_runs_before_the_native_drops() {
    // A declared finalizer is kept (no second `Finalize`); its shim drops
    // the native fields after the body.
    let src = r#"
merge_type! {
    #[merge(namespace = "HitMod")]
    class HitCounter : bs_cordl::UnityEngine::MonoBehaviour {
        #[merge(native)]
        history: Option<Box<Vec<f32>>>,
    }

    export impl HitCounter {
        #[merge(overrides = "System.Object::Finalize", family)]
        virtual fn Finalize(&mut self) {}
    }
}
"#;
    let (_dir, out) = emit("own-finalize", &[("lib.rs", src)], None);
    let m = read(&out.join("merge_types.json"));
    let methods = m["types"][0]["methods"].as_array().unwrap();
    assert_eq!(methods.len(), 1);
    assert_eq!(methods[0]["symbol"], "__merge_HitCounter_Finalize");
}

#[test]
fn an_own_finalize_must_be_the_finalizer() {
    let src = r#"
merge_type! {
    #[merge(namespace = "HitMod")]
    class HitCounter : bs_cordl::UnityEngine::MonoBehaviour {
        #[merge(native)]
        history: Option<Box<Vec<f32>>>,
    }

    export impl HitCounter {
        pub fn Finalize(&self) {}
    }
}
"#;
    let errs = errors("plain-finalize", src);
    assert!(errs[0].contains("must be the finalizer"), "{errs:?}");
}

#[test]
fn native_fields_without_any_have_no_size_symbol() {
    let (_dir, out) = emit("no-native", &[("lib.rs", ONE)], None);
    let m = read(&out.join("merge_types.json"));
    assert!(m["types"][0].get("sizeOffsetSymbol").is_none());
}

#[test]
fn native_fields_must_trail_the_il2cpp_fields() {
    let src = r#"
merge_type! {
    #[merge(namespace = "HitMod")]
    class HitCounter : bs_cordl::UnityEngine::MonoBehaviour {
        #[merge(native)]
        cache: u64,
        hits: i32,
    }
}
"#;
    let errs = errors("native-order", src);
    assert!(
        errs[0].contains("il2cpp field after native field `cache`"),
        "{errs:?}"
    );
}

#[test]
fn native_fields_need_a_measurable_reference_type() {
    let string_parent = r#"
merge_type! {
    #[merge(namespace = "HitMod", parent = "UnityEngine.MonoBehaviour")]
    class HitCounter {
        #[merge(native)]
        cache: u64,
    }
}
"#;
    let errs = errors("native-string-parent", string_parent);
    assert!(errs[0].contains("parent as a binding path"), "{errs:?}");

    let value_type = r#"
merge_type! {
    #[merge(namespace = "HitMod")]
    struct Pair {
        a: i32,
        #[merge(native)]
        cache: u64,
    }
}
"#;
    let errs = errors("native-valuetype", value_type);
    assert!(errs[0].contains("need a reference type"), "{errs:?}");

    let typo = r#"
merge_type! {
    #[merge(namespace = "HitMod")]
    class C {
        #[merge(nativ)]
        cache: u64,
    }
}
"#;
    let errs = errors("native-typo", typo);
    assert!(errs[0].contains("unknown field flag `nativ`"), "{errs:?}");
}

#[test]
fn access_words_replace_the_default_access() {
    // Access is a 3-bit value, not flags: `private` ORed onto the default
    // `public` (0x6) would give 0x7, an invalid access level.
    let src = r#"
merge_type! {
    #[merge(namespace = "Ns")]
    class C;

    export impl C {
        #[merge(private)]
        fn Hidden(&self) {}
        #[merge(family, overrides = "System.Object::Finalize")]
        virtual fn Finalize(&mut self) {}
    }
}
"#;
    let (_dir, out) = emit("access-words", &[("lib.rs", src)], None);
    let m = read(&out.join("merge_types.json"));
    let methods = m["types"][0]["methods"].as_array().unwrap();
    assert_eq!(methods[0]["flags"], 0x1 | 0x80);
    assert_eq!(methods[1]["flags"], 0x4 | 0x40 | 0x80);
}
