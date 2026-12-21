# merge-rs

Rust-side companion to [Merge](https://github.com/Fernthedev/Merge): one
macro that declares il2cpp types **at build time**, and a build-script
helper that exports them as a `merge_types.json` manifest, which the Merge
qmod loads before il2cpp finishes initializing to materialize the types.

merge-rs itself is **strictly a Rust library** - it is never packaged as a
qmod. The qmod metadata (the `merge` dependency, your `.so`, the manifest)
belongs to your mod's project.

This follows the lapiz_rs / SongCore-oxidize practice of keeping il2cpp FFI
out of the Rust build entirely: the macro validates and generates exported
shims, the mod's `build.rs` generates the manifest straight from source
(same parser), and Merge does the metadata work in C++. No CLI binary, no
runtime registration.

```
merge_type! { ... }             build.rs: mergegen::emit_manifests("libmymod.so")
   |  (compiles: type-checks        |   (mergegen parses src/ with syn, the
   |   binding paths, generates      |    same parser the macro expands
   |   extern "C" shims)             |    from)
   v                                v
  libmymod.so  <----- symbol ----->  $OUT_DIR/merge_types.json
                                          |
                                    Merge::Json::LoadAll() -> game metadata
```

## Using it from a mod

```toml
[dependencies]
merge-rs-macros = "0.1"

[build-dependencies]
mergegen = "0.1"
```

```rust
// build.rs
fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Parses src/ and writes merge_types.json into OUT_DIR; rebuilds on
    // any source change. The argument is the .so Merge dlsym's method
    // `symbol`s from (pass nothing for manifest-only mods).
    mergegen::emit_manifests("libmymod.so")
}
```

```rust
// src/lib.rs
use merge_rs_macros::merge_type;

merge_type! {
    /// Declares the class: image, namespace from the attribute; parent
    /// from the `: Parent` clause; fields from the body.
    #[merge("MyMod", "MyMod")]
    pub class MyBehaviour : "UnityEngine.Component" {
        pub amount: i32,                       // inferred: int32
        #[merge(type = "System.String")]
        pub label: *const core::ffi::c_void,   // explicit manifest ref
    }

    export impl MyBehaviour {
        /// Exported: a generated `extern "C"` shim named after the default
        /// symbol (`__merge_MyBehaviour_GetAmount`) takes the raw instance
        /// pointer and calls this safe body.
        #[merge(virtual, newslot, overrides = "System.Object::Finalize")]
        pub fn GetAmount(&self) -> i32 {
            self.amount
        }

        /// No receiver => C# static; the default flags carry the static bit.
        pub fn Create(amount: i32) -> bool {
            true
        }
    }
}

impl MyBehaviour {
    /// Plain Rust helper: outside the block, never exported, never in the
    /// manifest.
    pub fn doubled(&self) -> i32 {
        self.amount * 2
    }
}
```

```sh
cargo ndk -t arm64-v8a build --release
```

Ship `libmymod.so` and the manifests from `$(cargo env
MERGE_MANIFEST_DIR)` in the qmod (`fileCopies`). Merge scans the mods
directory (`merge_types*.json` at the top level, or one `merge_types.json`
per mod folder) and builds everything before any game code sees the
metadata.

The block and the build-script scan use the *same* parser (`mergegen`),
so malformed declarations fail *both* the macro (with
spans) and the emitter (with `file:line:col`), and the shipped manifest
always matches the code that compiled.

## Working with generated bindings (bs-cordl-rust)

The common scenario: your custom type inherits from, implements, or holds
types that exist as *generated bindings* —
[bs-cordl-rust](https://github.com/QuestPackageManager/bs-cordl-rust) or
the same codegen vendored into your crate. Attribute values accept those
paths directly, and merge-rs translates them by name convention only: it
never depends on, links, or type-checks against the bindings crate.

```rust
use libil2cpp::Gc;

// bs-cordl-rust generates structs, methods and trait *impls* - not
// overridable traits - so `trait impl` blocks name thin local traits like
// these; the trait's NAME is what links it to the parent/interface.
pub trait Context { fn InstallInstallers(&mut self); }
pub trait IDisposable { fn Dispose(&self); }

merge_type! {
    // `Zenject::Context` is abstract and has REAL virtual methods, so
    // `overrides` has real vtable slots to target. (`MonoBehaviour`'s
    // `Start`/`Update` are NOT virtual - message receivers are plain
    // exports, dispatched to the most-derived method by name.)
    // The `: Parent, Interface` clause names them on the declaration;
    // like cordl's bindings, the type derefs to its parent, so inherited
    // methods (`get_Container()`...) resolve through it.
    #[merge("MyMod", "MyMod")]
    pub class ModContext : bs_cordl::Zenject::Context, bs_cordl::System::IDisposable {
        transform: Gc<bs_cordl::UnityEngine::Transform>, // -> "UnityEngine.Transform"
        label: Gc<libil2cpp::Il2CppString>,              // -> "System.String"
    }

    export impl ModContext {
        pub fn IsReady(&self) -> bool { true }
        pub fn Start(&mut self) {} // Unity message: exported, not an override
    }

    // Matches the parent by name: exports a vtable override of the real
    // virtual `Zenject.Context::InstallInstallers` (automatically
    // `virtual`), signature-checked against the local trait.
    trait impl crate::traits::Context for ModContext {
        fn InstallInstallers(&mut self) {}
    }

    // Declared interfaces REQUIRE such a block, so no interface ever
    // loads without its implementation (`System.IDisposable::Dispose`).
    trait impl crate::traits::IDisposable for ModContext {
        fn Dispose(&self) {}
    }
}
```

The rules (see `src/parse.rs` for the single definition):

* binding roots are stripped: `bs_cordl::`, `bs_cordl_rust::`, `cordl::`,
  `crate::` (vendored codegen), `__il::`, `libil2cpp::` (the crate behind
  cordl's `__il` alias, home of `Gc<T>`), and a leading `Il2Cpp::` module
  all disappear, so the path spells the metadata name;
* `Gc<T>` is a managed pointer: the manifest names `T` itself;
* `Il2CppString`/`Il2CppObject`/`Il2CppArray` map to `System.String` /
  `System.Object` / `System.Array`;
* generic bindings name the *definition*: `List_1<T>` → ``List`1`` (like
  everything else a manifest can express; instantiations are not
  referenceable);
* `ByRef`/`ByRefMut` (managed `ref T`) have no manifest spelling and are
  rejected with a hint to name the type explicitly;
* a `trait impl` must target the declared **parent** or one of the
  declared **interfaces** (matched by the trait's last path segment, so a
  thin local trait named like the metadata type is the usual source);
  its methods get `overrides` = trait::method automatically - which means
  the parent must actually declare the method `virtual` (Unity message
  receivers like `Start` are not; export those plainly instead);
* every interface in `implements` **requires** a `trait impl` block:
  declaring an interface without exporting its methods would give the
  runtime type dangling interface slots, so the macro rejects it.

Every path you give the macro is also **compile-checked** in your crate (a
hidden `__merge_typeref_check::<T>()` const references it), so a typo or a
disabled cordl namespace feature (`cordl_class_UnityEngine+Transform`) is a
normal type error, not a runtime metadata abort - and the emitted
`impl Trait for Type` checks trait methods against the bindings' real
signatures. The manifest emitter still reads the paths from source text, so
emitting never requires the bindings to exist.

Metadata name lookup on the Merge side retries case-insensitively, which
absorbs the lossy Rust mangling of oddball names (`OnGui` vs `OnGUI`).

## Macro reference

### `merge_type! { ... }` (from `merge-rs-macros`)

One block per type: the type declaration, `export impl` blocks, and
`trait impl` blocks. Anything else (plain impls, helpers, consts) is
rejected with a hint to put it outside the block. The declaration keyword
carries the type kind: **`class Foo` declares a reference type,
`struct Foo` a value type** (ValueType, sequential layout - a unit struct
stays a plain class, since it cannot hold managed fields).

A `: Parent, Interface, ...` clause on the declaration names the parent
(first entry) and interfaces (the rest) as binding paths or manifest
strings - sugar for (and conflicting with) `parent` / `implements`. When
the parent is a path, the type also gets cordl's parent chain: `Deref` /
`DerefMut` / `AsRef` / `AsMut` to the parent type, so inherited methods
resolve on `&self` and upcasts are free (sound exactly as in cordl: the
reference is a view over the object's field region, which begins with the
parent's fields).

`#[merge(...)]` on the struct - positional `("Assembly", "Namespace")` or
named: `assembly` (image name, `<assembly>.dll`), `namespace`, `name`,
`parent` / `inherits` (type-ref string or binding path; Merge defaults to
`System.Object`), `interfaces` / `implements` (array of the same),
`attributes` (TypeAttributes - bare words or `|` expressions:
`sealed`, `serializable`, `attributes = sealed | 0x400000`; raw integers
work too), `type_enum` (`class`/`valuetype`/`interface`/...) and
`value_type` (both rarely needed: the `class`/`struct` keyword already
picks them), `size_offset` (extra instance bytes for native-only tail
data; declared fields are laid out by il2cpp, so you almost never need
this).

`#[merge(...)]` on fields: `type` (or `ty`; manifest type-ref or binding
path — inferred from Rust primitives when omitted: `i32`→`int32`,
`f32`→`float`, `String`→`string`, pointers and `&T`→`T*`, arrays→`T[]`,
`()`→`void`, dotted paths `System::String`→`System.String`), `name`,
`attributes`.

`export impl Ty { ... }` - **every** method joins the manifest and gets a
generated `#[unsafe(no_mangle)] extern "C"` shim. The Rust body is safe:
`&self` / `&mut self` receive a reborrowed `&Ty` from the raw instance
pointer, `self` by value moves out with `ptr::read`, and no receiver means
a C# static. A `virtual` keyword on the signature (`virtual fn`) marks
the method virtual. Per-method `#[merge(...)]` options: `name`,
**flag words** (`virtual`, `final`, `hidebysig`, `newslot`, `abstract`,
`public`/`private`/`family`/... - ORed onto the defaults, which are
public + HideBySig + Static-from-receiver), `flags` (the advanced
escape: raw integer, or names in a `|` expression like
`flags = virtual | 0x100`, which *replaces* the defaults), `iflags`,
`symbol` (string; default `__merge_<Type>_<method>`, shared with the
emitter so manifest and shim cannot drift; `false` is rejected for
exported methods), `overrides = "Ns.Base.Type::MethodName"`. Per-parameter
`#[merge(ty = "...")]` overrides a parameter's manifest type.

`trait impl Path::To::Trait for Ty { ... }` - like `export impl`, except
each method's `overrides` is derived (trait path + method name) and the
block also emits a real `impl Trait for Ty`, so the signatures are
type-checked against the bindings' trait. The trait must be the declared
parent or a declared interface - and every declared interface *must* have
such a block. Methods implementing a class virtual are automatically
marked `virtual`; interface implementations get `virtual | final |
newslot` (how C# compiles implicit interface implementations).

Numeric values must be **literal expressions** (`16`, `0x6 | 0x80`): the
build script parses source without type information, so const paths are
rejected in both the macro and the emitter.

### Multi-assembly output

One `merge_types.json` file carries exactly one assembly (Merge's format).
With types in several assemblies, the emitter writes
`merge_types.<assembly>.json` per assembly into `OUT_DIR` - Merge loads
them all.

## Runtime: external / dynamic types (optional, `merge-rs-ffi`)

Everything above this section is all most mods need: the build-time
manifest flow pulls in no clang, no qpm2, and no Merge library. What
*cannot* be static - referencing types other systems created (C++
custom-types, other mods, the game) and fully dynamic declarations - goes
through the separate [`merge-rs-ffi`](https://crates.io/crates/merge-rs-ffi)
crate, which privately owns the whole binding pipeline - qpm2 extern
resolution and bindgen of the `merge-capi.h` shipped in the `merge`
package - in **its own** build script; just depend on the crate and use
the wrappers. The `ffi` feature is opt-in (the wrappers call into the
Merge runtime, which exists only for the game's target); enable it when
building for Android:

```toml
[dependencies]
merge-rs-ffi = { version = "0.1", optional = true, features = ["ffi"] }

[features]
ffi = ["dep:merge-rs-ffi"]
```

```rust
use merge_rs_ffi::{ExistingType, create_assembly, create_image, create_types, initialize, NewType, types};

unsafe { initialize() };
let custom = ExistingType::find("GlobalNamespace", "CppDefinedType")
    .expect("a C++ custom-types class");
// custom.byval_type_index: usable as a parent/interface in create_types
let image = unsafe { create_image(create_assembly("MyMod"), "MyMod.dll") };
let idx = unsafe {
    create_types(
        image,
        &[NewType {
            namespace: "MyMod",
            name: "DerivedFromCpp",
            parent: custom.byval_type_index,
            interfaces: &[],
            attrs: 0x101,
            type_enum: types::CLASS,
            value_type: false,
        }],
    )
};
```

Use it from your mod's `load`/`late_load`, never `setup`: indices only exist
once Merge's metadata builder is live.

The runtime linking model: your mod declares `merge` as a qmod dependency
so scotland2 dlopens `libmerge.so` first; the build script adds the
restored `extern/libs` to the search path and links `-lmerge` (the
scotland2_rs / flamingo_rs pattern), so your cdylib's `DT_NEEDED
libmerge.so` resolves against that loaded instance - no `dlopen` at
runtime.

Because merge-rs carries no qpm2 metadata (it is not a qmod), the ffi crate
finds the C++ headers from **your** project's restore: declare `merge` as a
qpm2 dependency, and point `MERGE_EXTERN_DIR` at your restored `extern/`
(set it in your `.cargo/config.toml` `[env]` so it reaches dependency build
scripts, which run before your own). The build script restores through
`quest_build_helper` (quest-hook-rs) and bindgens the `merge-capi.h`
*shipped in the `merge` package*, so the bindings always match the exact
`libmerge.so` you load against.

## Building this repo

Pure Rust, builds on any host:

```sh
cargo test          # parser + manifest pipeline tests (tests/)
cargo clippy
```

For the Android ffi build, the workspace `qpm2.json` depends on `merge` and
`libil2cpp`, restored automatically by the ffi build script. Against a
local Merge fork checkout, package its build once and install it into the
local qpm2 repository - `qpm2 restore` then pulls it like any published
package:

```sh
cd ../Merge && qpm2 qpkg --no-build merge-0.1.0.qpkg
qpm2 install -p merge-0.1.0.qpkg
```

Workspace layout: the crate root is **`mergegen`** (the parser, decl
model, source scanner, and `merge_types.json` emission - the cbindgen of
Merge manifests, called from your `build.rs`), `macros/` is
**`merge-rs-macros`** (the thin proc-macro front end: `merge_type!`,
expanding through `mergegen`), and `ffi/` is **`merge-rs-ffi`** (runtime
C ABI wrappers; the binding-generation pipeline - qpm2 externs, bindgen of
the vendored header - is private build-script code).

Two example mods are workspace members. `examples/test_mod` declares its
types with plain manifest strings; `examples/cordl_mod` declares them
against the **real bs-cordl-rust crate** (git dependency - whose
`libil2cpp` stack needs `#![feature(...)]`, which is why the whole
workspace pins `nightly-2026-08-13`, the same channel bs-cordl-rust
itself pins). Both build on the host and, as shipped qmod material:

```sh
cargo ndk -t arm64-v8a build -p cordl_mod --release
```

## Related

- [Merge fork (`dev/qpm2`)](https://github.com/Fernthedev/Merge/tree/dev/qpm2) -
  loads the manifests; schema in
  [`shared/merge-types.schema.json`](https://github.com/Fernthedev/Merge/blob/dev/qpm2/shared/merge-types.schema.json)
- [bs-cordl-rust](https://github.com/QuestPackageManager/bs-cordl-rust) -
  the generated bindings whose paths the attributes accept directly
- [quest-hook-rs](https://github.com/quest-dev/quest-hook-rs) - runtime
  il2cpp FFI for actually *using* the types once they exist.
