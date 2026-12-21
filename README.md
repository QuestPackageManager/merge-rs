# merge-rs

Declare il2cpp types in Rust; get a JSON manifest named after your crate (e.g. `chroma.json`) that your mod ships. The [Merge](https://github.com/Fernthedev/Merge) qmod reads the manifest and materializes the types in game metadata. merge-rs is a Rust library only — it requires Merge to be installed alongside your rust consumer projects.

```
merge_type! { ... }                         build.rs: mergegen::emit_manifests("libmymod.so")
   | compiles + type-checks,                | parses src/ with the SAME parser,
   | emits extern "C" shims                 | so manifest and code cannot drift
   v                                        v
libmymod.so                                 chroma.json
   |                                        |
   +-------- ship both in your qmod --------+
                       |
                       v
              Merge qmod  <-- REQUIRED: install it (qpm2 dependency)
              loads every manifest *.json in the mods dir
              before il2cpp initializes
                       |
                       v
              declared types materialized in game metadata;
              calling their methods dlsym's the shims from libmymod.so
```

## Quick start

```toml
[dependencies]
merge-rs-macros = "0.1"

[build-dependencies]
mergegen = "0.1"
```

```rust
// build.rs
fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Argument: the .so Merge dlsym's method `symbol`s from.
    mergegen::emit_manifests("libmymod.so")
}
```

```rust
// src/lib.rs
use merge_rs_macros::merge_type;

merge_type! {
    #[merge("MyMod", "MyMod")] // assembly, namespace
    pub class MyBehaviour : "UnityEngine.Component" {
        pub amount: i32,                       // inferred: int32
        #[merge(type = "System.String")]
        pub label: *const core::ffi::c_void,   // explicit ref
    }

    export impl MyBehaviour {
        // Exported via a generated `__merge_MyBehaviour_GetAmount` shim.
        pub fn GetAmount(&self) -> i32 { self.amount }

        // `virtual new fn`: a NEW vtable slot - a fresh virtual this type
        // owns and others override. To fill a base's existing slot instead,
        // name it: `overrides = "Ns.Base::Method"` (in `trait impl` blocks
        // that is implied from trait + method name).
        virtual new fn Describe(&self) -> i32 { self.amount * 2 }

        // No receiver => C# static.
        pub fn Create(amount: i32) -> bool { true }
    }
}

impl MyBehaviour {
    pub fn doubled(&self) -> i32 { self.amount * 2 } // plain Rust, never exported
}
```

Build with `cargo ndk -t arm64-v8a build --release`, then ship `libmymod.so` plus the manifests from `$(cargo env MERGE_MANIFEST_DIR)` (each mod's are named after its crate, so they never collide in the shared Mods directory) in your qmod's `fileCopies`. The **Merge qmod is required** at runtime: declare it as a dependency of your qmod (qpm2 `"dependencies"`) so it installs and loads with your mod — without it the manifest is never read and your types never exist.

Because the macro and the emitter share one parser, the manifest always matches the compiled code, and bad declarations fail both.

## With generated bindings (bs-cordl-rust)

Attribute values accept binding paths directly; merge-rs translates them by name convention and never links the bindings crate. Paths are still **compile-checked** in your crate, so typos are normal type errors.

```rust
use libil2cpp::Gc;

// bs-cordl-rust generates no overridable traits, so `trait impl` targets
// thin local traits; the trait's NAME links it to the parent/interface.
pub trait Context { fn InstallInstallers(&mut self); }
pub trait IDisposable { fn Dispose(&self); }

merge_type! {
    // `Zenject::Context` is abstract with real virtuals. (`MonoBehaviour`
    // `Start`/`Update` are NOT virtual: message receivers, export plainly.)
    // The type derefs to its parent (cordl-style), so inherited methods
    // like `get_Container()` resolve on `&self`.
    #[merge("MyMod", "MyMod")]
    pub class ModContext : bs_cordl::Zenject::Context, bs_cordl::System::IDisposable {
        transform: Gc<bs_cordl::UnityEngine::Transform>, // -> "UnityEngine.Transform"
        label: Gc<libil2cpp::Il2CppString>,              // -> "System.String"
    }

    export impl ModContext {
        pub fn IsReady(&self) -> bool { true }
        pub fn Start(&mut self) {}
    }

    trait impl crate::traits::Context for ModContext {
        fn InstallInstallers(&mut self) {} // override of Zenject.Context::InstallInstallers
    }

    trait impl crate::traits::IDisposable for ModContext {
        fn Dispose(&self) {} // required: every declared interface needs a block
    }
}
```

Path translation rules:

- roots stripped: `bs_cordl::`, `cordl::`, `crate::`, `__il::`, `libil2cpp::`, `Il2Cpp::` — the rest spells the metadata name;
- `Gc<T>` names `T`; `Il2CppString`/`Il2CppObject`/`Il2CppArray` → `System.String`/`Object`/`Array`; generic bindings name the definition (`List_1<T>` → ``List`1``); `ByRef` is rejected with a hint;
- a `trait impl` must target the declared parent or a declared interface (matched by the trait's last path segment); its methods get `overrides` automatically;
- every declared interface **requires** a `trait impl` (no dangling interface slots).

## Macro reference

One `merge_type!` block per type: the declaration, `export impl` blocks, `trait impl` blocks — nothing else (put helpers outside).

**Declaration.** `class Foo` = reference type, `struct Foo` = value type (unit struct = plain class). `: Parent, Iface, ...` names parent (first) and interfaces (rest) as paths or manifest strings; a path parent also gets cordl's `Deref`/`AsRef` chain. `#[merge(...)]` options: positional `("Assembly", "Namespace")`, `assembly`, `namespace`, `name`, `parent`/`inherits`, `interfaces`/`implements`, `attributes` (TypeAttributes: `sealed`, `attributes = sealed | 0x400000`, raw ints), `type_enum`, `value_type`, `size_offset`.

**Fields.** `#[merge(type = "...", name = "...", attributes = ...)]`; inferred from Rust types when omitted (`i32`→`int32`, `&T`→`T*`, arrays →`T[]`, `System::String`→`System.String`, ...).

**`export impl Ty`** — every method enters the manifest and gets a `#[unsafe(no_mangle)] extern "C"` shim (`__merge_<Type>_<method>`; override with `symbol`). `&self` reborrows the instance pointer, no receiver = static. Signature words `virtual fn` (fills a base vtable slot) / `new fn` (claims a fresh one) replace `#[merge(virtual)]` / `#[merge(newslot)]`. Per-method `#[merge(...)]`: `name`, flag words (`virtual`, `final`, `newslot`, `abstract`, visibility — ORed onto public|hidebysig|static-from-receiver), `flags = virtual | 0x100` (replaces defaults), `iflags`, `overrides = "Ns.Base::Method"` (auto-derived in `trait impl` from trait + method name; explicit always wins), per-parameter `#[merge(ty = "...")]`.

**`trait impl Path::Trait for Ty`** — like `export impl`, but `overrides` is derived and a real `impl Trait for Ty` is emitted (so signatures are type-checked). Parent methods become `virtual`; interface implementations become `virtual | final | newslot`.

Numbers must be literal expressions (`0x6 | 0x80`) — the build script parses source without type info.

Multi-assembly mods get `<crate>.<assembly>.json` per assembly; Merge loads them all. (Merge recognizes a manifest by its `schemaVersion` field, so the name is yours; the legacy `merge_types*.json` naming still loads.)

## Runtime API (optional, `merge-rs-ffi`)

For what manifests can't express — referencing types other systems created (C++ custom types, other mods) and fully dynamic declarations. The crate owns its binding pipeline (qpm2 externs, bindgen of the package's `merge-capi.h`) in its own build script; enable the opt-in `ffi` feature:

```toml
[dependencies]
merge-rs-ffi = { version = "0.1", optional = true, features = ["ffi"] }

[features]
ffi = ["dep:merge-rs-ffi"]
```

```rust
use merge_rs_ffi::{ExistingType, NewType, create_assembly, create_image, create_types, initialize, types};

unsafe { initialize() }; // from load/late_load, never setup
let custom = ExistingType::find("GlobalNamespace", "CppDefinedType").unwrap();
let image = unsafe { create_image(create_assembly("MyMod"), "MyMod.dll") };
let idx = unsafe {
    create_types(image, &[NewType {
        namespace: "MyMod",
        name: "DerivedFromCpp",
        parent: custom.byval_type_index,
        interfaces: &[],
        attrs: 0x101,
        type_enum: types::CLASS,
        value_type: false,
    }])
};
```

Linking: the build script adds your restored `extern/libs` and links `-lmerge` (scotland2_rs pattern), so the cdylib's `DT_NEEDED libmerge.so` resolves against the instance scotland2 loads from your `merge` qmod dependency. merge-rs carries no qpm2 metadata, so point `MERGE_EXTERN_DIR` at your project's restored `extern/` (set it in `.cargo/config.toml` `[env]` so dependency build scripts see it).

## Building this repo

```sh
cargo test && cargo clippy          # host, pure Rust
cargo ndk -t arm64-v8a build -p cordl_mod --release   # needs `merge` + `libil2cpp` restored by qpm2
```

Layout: crate root = **mergegen** (parser + manifest emitter for your `build.rs`), `macros/` = **merge-rs-macros** (`merge_type!`), `ffi/` = **merge-rs-ffi** (runtime wrappers). Examples: `examples/test_mod` (plain manifest strings), `examples/cordl_mod` (real bs-cordl-rust; the workspace pins `nightly-2026-08-13`, bs-cordl's own pin, for libil2cpp).

## Related

- [Merge](https://github.com/Fernthedev/Merge/tree/dev/qpm2) — loads the manifests; schema in [`shared/merge-types.schema.json`](https://github.com/Fernthedev/Merge/blob/dev/qpm2/shared/merge-types.schema.json)
- [bs-cordl-rust](https://github.com/QuestPackageManager/bs-cordl-rust) — the bindings whose paths the attributes accept
- [quest-hook-rs](https://github.com/quest-dev/quest-hook-rs) — using the types at runtime
