# merge-rs

Declare il2cpp types in Rust. `merge_type!` compiles them (and generates the `extern "C"` shims their methods call into); your `build.rs` emits a JSON manifest named after your crate (`chroma.json`). The [Merge](https://github.com/Fernthedev/Merge) qmod — required at runtime — reads the manifest and materializes the types.

```
merge_type! { ... }                     build.rs: mergegen::emit_manifests("libmymod.so")
   | compiles + type-checks,               | same parser, straight from source
   | emits extern "C" shims                | so manifest and code cannot drift
   v                                       v
libmymod.so                               chroma.json
   |                                       |
   +-------- ship both in your qmod -------+
                       |
                       v
          Merge qmod (REQUIRED): loads every manifest *.json
          in the mods dir, builds the types into game metadata,
          and dlsym's the method shims from libmymod.so
```

## Quick start

```toml
[dependencies]
merge-rs-macros = "0.1"

[build-dependencies]
mergegen = "0.1"
```

```rust
// build.rs — the argument is the .so Merge dlsym's method symbols from
fn main() -> Result<(), Box<dyn std::error::Error>> {
    mergegen::emit_manifests("libmymod.so")
}
```

```rust
// src/lib.rs
use merge_rs_macros::merge_type;

merge_type! {
    #[merge(namespace = "MyMod")] // assembly defaults to the crate name
    pub class MyBehaviour : "UnityEngine.Component" {
        pub amount: i32,                       // inferred: int32
        #[merge(type = "System.String")]
        pub label: *const core::ffi::c_void,   // explicit ref
    }

    export impl MyBehaviour {
        pub fn GetAmount(&self) -> i32 { self.amount }

        // virtual + newslot: a fresh virtual this type owns
        virtual new fn Describe(&self) -> i32 { self.amount * 2 }

        // no receiver => C# static
        pub fn Create(amount: i32) -> bool { true }
    }
}

impl MyBehaviour {
    pub fn doubled(&self) -> i32 { self.amount * 2 } // plain Rust, never exported
}
```

Ship `libmymod.so` and the manifests from `$(cargo env MERGE_MANIFEST_DIR)` in your qmod's `fileCopies`, and declare `merge` as a qmod dependency.

## Generated bindings (bs-cordl-rust)

Paths work wherever strings do. merge-rs translates them by name convention only — it never links the bindings crate — but the macro still *finds the type*: every path is referenced and, under a binding root, checked against the type's own `libil2cpp::Type::NAMESPACE`/`CLASS_NAME`. Typos and mistranslations are ordinary compile errors, not runtime metadata aborts.

```rust
use libil2cpp::Gc;

// Under the bindings' `traits` feature, cordl gives every interface and
// abstract class a contract trait of its overridable methods, named
// `<Type>_Methods`. A `trait impl` can target it directly (the trait's NAME
// is what links it to the parent/interface); thin local traits work too.
pub trait Context { fn InstallInstallers(&mut self); }
pub trait IDisposable { fn Dispose(&self); }

merge_type! {
    #[merge(namespace = "MyMod")]
    pub class ModContext : bs_cordl::Zenject::Context, bs_cordl::System::IDisposable {
        transform: Gc<bs_cordl::UnityEngine::Transform>, // -> "UnityEngine.Transform"
        label: Gc<libil2cpp::Il2CppString>,              // -> "System.String"
    }

    export impl ModContext {
        pub fn IsReady(&self) -> bool { true }
        pub fn Start(&mut self) {} // a Unity message: export plainly (not virtual)
    }

    trait impl crate::traits::Context for ModContext {
        fn InstallInstallers(&mut self) {} // overrides Zenject.Context::InstallInstallers
    }

    trait impl crate::traits::IDisposable for ModContext {
        fn Dispose(&self) {}
    }
}
```

Translation rules:

| written | manifest |
| --- | --- |
| `bs_cordl::UnityEngine::Transform` | `UnityEngine.Transform` — root segments `bs_cordl`/`cordl`/`crate`/`__il`/`libil2cpp`/`Il2Cpp` strip; the rest spells the name, and the type's `libil2cpp::Type` impl confirms it at compile time |
| `Gc<T>` | `T` (a `Gc` is a managed pointer) |
| `Il2CppString` / `Il2CppObject` / `Il2CppArray` | `System.String` / `System.Object` / `System.Array` |
| `List_1<i32>` | ``List`1<int32>`` |
| `ByRef<T>` / `ByRefMut<T>` | `T&` — parameters and return types only |

Methods named `get_X` / `set_X` with a property accessor's signature also declare the property `X`, so C# reflection finds it.

And two trait rules: a `trait impl` must target the declared parent or a declared interface (matched by the trait's last segment; cordl's contract traits, `<Type>_Methods`, are matched by the type they name), and every declared interface **requires** one — an interface without its implementation would give the runtime dangling slots.

The struct gets the managed layout cordl uses: `#[repr(C)]` with the parent binding as a hidden first field (`__cordl_parent`; the object header when there is no parent), so `self.field` in an exported method reads the real il2cpp field. It derefs to that parent, so inherited methods like `get_Container()` resolve on `&self`. Value types get `#[repr(C)]` only; a string parent gets no prefix (its size is unknown to Rust), so prefer binding paths.

Every declared type also implements `libil2cpp::Type`, so `Gc<T>`, `cast`, `type_cast` and passing it to C# methods work like for any cordl type; reference types get `AsRef`/`AsMut<Il2CppObject>` too, and the same to each interface declared as a path, so `NonNullGc::type_cast::<IEnumerator>()` upcasts without a runtime check. Its class comes from the inherent `merge_class()`, which looks the class up by namespace and name, caches it, and returns `None` while Merge has not created it (the `Type` impl panics then). The expansion therefore needs `libil2cpp` as a dependency of the declaring crate.

## Macro reference

One `merge_type!` block per type: the declaration, `export impl` blocks, `trait impl` blocks. Nothing else belongs inside.

### Declaration

`class Foo` is a reference type; `struct Foo` a value type (a unit struct stays a plain class). `: Parent, Iface, ...` sets the parent (first entry) and interfaces (the rest), as paths or strings.

`#[merge(...)]` on the declaration:

| option | meaning |
| --- | --- |
| `("Assembly", "Namespace")` | positional shorthand for the two below |
| `assembly` / `namespace` / `name` | image name (`<assembly>.dll`, default the crate name with `-` → `_`), namespace, type name (default the Rust ident) |
| `parent` / `implements` | same job as the `:` clause (conflicts with it) |
| `attributes` | TypeAttributes: words (`sealed`), `sealed \| unicode`, or raw ints. Default `public \| beforefieldinit`, plus `sequential_layout` for a `struct` |
| `type_enum` / `value_type` | override the kind the keyword picked (rarely needed) |
| `size_offset` | extra instance bytes on top of the `#[merge(native)]` tail (rarely needed) |
| `runtime_namespace` | a function path (`crate::names::namespace`) that `merge_class()` calls for the namespace to look the class up in, when the manifest's namespace is rewritten after the build. The manifest keeps `namespace`. |

### Fields

Type is inferred from Rust (`i32`→`int32`, `&T`→`T*`, `[i32; 4]`→`int32[]`, `System::String`→`System.String`). Override with `#[merge(type = "...", name = "...", attributes = ...)]`. Fields are public by default; `attributes` takes FieldAttributes words (`private | initonly`) or raw ints.

`#[merge(native)]` makes a Rust-only field (`Vec`, `HashMap`, enums, ...): it is not in the manifest. Native fields form a tail after the il2cpp fields. The macro exports its size as `__merge_<Type>__native_size`, the manifest names that symbol (`sizeOffsetSymbol`), and Merge grows the instance by it. Native fields must come last and need a `class` with a binding-path parent (or none). They start zeroed and are not scanned by the GC: use zero-valid types (`Option<Box<T>>`, integers) and keep `Gc<T>` in il2cpp fields.

A class with native fields, or with an `impl Drop`, is dropped like any Rust value when the GC collects it. For cleanup of its own, write a plain `impl Drop for Ty` outside the block. It runs first, with the native fields still alive; then the native fields are dropped; then the parent's `Finalize` is called, so C# finalizers and the `Drop` of `merge_type!` parents both run. The macro generates the `Finalize` override that does this, and declaring one yourself on such a type is an error. On other classes a `Finalize` you override yourself also calls the parent's after its body.

The build script finds `impl Drop` by reading the files under `src`, and gives the type (and types derived from it) a finalizer in the manifest. A `Drop` it cannot see, such as one written by another macro, is a compile error, never a silent leak. `drop` runs on il2cpp's finalizer thread, so do not touch Unity objects or other managed references in it. Examples: `examples/cordl_mod/src/native.rs`, `examples/test_mod/src/native.rs`.

### Methods

`export impl Ty` — every method enters the manifest and gets a `#[unsafe(no_mangle)] extern "C"` shim (symbol `__merge_<Type>_<method>`). `&self` / `&mut self` receive the instance; no receiver means a C# static.

`trait impl Path::Trait for Ty` — same, except the trait must be the declared parent or interface, `overrides` is derived from trait + method name, and a real `impl Trait for Ty` is emitted so signatures type-check. Parent methods become `virtual`; interface implementations become `virtual | final | newslot`.

Signature words: `virtual fn` fills a base vtable slot; `new fn` claims a fresh one (`overrides` targets the base explicitly).

Per-method `#[merge(...)]`:

| option | meaning |
| --- | --- |
| `name` | C# method name (default the Rust fn name) |
| flag words | `virtual`, `final`, `newslot`, `abstract`, visibility... ORed onto the defaults (public \| hidebysig \| static-from-receiver) |
| `flags` | replaces the defaults: `flags = virtual \| newslot` or raw ints |
| `overrides` | `"Ns.Base::Method"` — which base method this fills |
| `symbol` | shim symbol (default `__merge_<Type>_<method>`) |
| `iflags` | ImplAttributes |

Per-parameter `#[merge(ty = "...")]` fixes one parameter's manifest type.

Numbers are literal expressions (`0x6 | 0x80`) everywhere: the build script parses source, not type-checked AST.

Multi-assembly mods emit `<crate>.<assembly>.json` per file. Merge treats any `schemaVersion`-carrying `*.json` in the mods dir as a manifest (legacy `merge_types*.json` also loads).

### C# attributes

`#[attribute(Path(arguments, Name = value))]` puts a C# attribute on a type, field, method or parameter:

```rust
#[merge("MyMod", "MyMod")]
#[attribute(bs_cordl::UnityEngine::RequireComponent(typeof(bs_cordl::UnityEngine::Rigidbody)))]
class Mover : bs_cordl::UnityEngine::MonoBehaviour {
    #[attribute(bs_cordl::Zenject::InjectAttribute(Id = "speed", Optional = true))]
    speed: Gc<bs_cordl::MyGame::SpeedSettings>,
}

export impl Mover {
    #[attribute(property: bs_cordl::Zenject::InjectAttribute)]
    fn set_Target(&mut self, value: Gc<bs_cordl::UnityEngine::Transform>) {}
}
```

- The type is a binding path, checked by the compiler, or a string. Write the class's full name: `InjectAttribute`, not `Inject`.
- Values are literals, integer expressions, `null`, `typeof(Type)` and arrays of them.
- Write enum members as numbers. For an `object` parameter, add the type: `1 as bs_cordl::Zenject::InjectSources`.
- Give every constructor argument, optional ones too: C# fills those in at compile time.
- `property:` on a `get_X` or `set_X` method puts the attribute on the property `X`.

Merge picks the constructor when it loads the manifest, and aborts if none fits or a name does not exist.

## Runtime API (optional, `merge-rs-ffi`)

For what a manifest can't say: referencing types other systems created (C++ custom types, other mods) and fully dynamic declarations. Opt-in `ffi` feature; the crate owns its whole binding pipeline in its own build script.

```toml
[dependencies]
merge-rs-ffi = { version = "0.1", optional = true, features = ["ffi"] }

[features]
ffi = ["dep:merge-rs-ffi"]
```

```rust
use merge_rs_ffi::{ExistingType, NewType, create_assembly, create_image, create_types, initialize, types};

unsafe { initialize() }; // load/late_load, never setup
let custom = ExistingType::find("GlobalNamespace", "CppDefinedType").unwrap();
let image = unsafe { create_image(create_assembly("MyMod"), "MyMod.dll") };
let _ = unsafe {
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

Needs your project's restored `extern/` (declare the `merge` qpm2 dependency; set `MERGE_EXTERN_DIR` in `.cargo/config.toml` `[env]` so dependency build scripts see it). The build links `-lmerge` against it, so your cdylib resolves against the `libmerge.so` scotland2 loads.

## Claude Code skill

`skills/merge-rs-cordl` teaches an agent the setup, the override forms, the layout and every diagnostic. Install it with `/plugin marketplace add QuestPackageManager/merge-rs` then `/plugin install merge-rs@merge-rs`, or copy the folder into your mod's `.claude/skills/`.

## Building this repo

```sh
cargo test && cargo clippy                                   # host
cargo ndk -t arm64-v8a build -p cordl_mod --release          # Android examples
```

Crate root is **mergegen** (parser + manifest emitter for your `build.rs`), `macros/` is **merge-rs-macros** (`merge_type!`), `ffi/` is **merge-rs-ffi** (runtime wrappers). Examples: `test_mod` (manifest strings), `cordl_mod` (real bs-cordl-rust).

## Related

- [Merge](https://github.com/Fernthedev/Merge/tree/dev/json-types) — the loader; [manifest schema](https://github.com/Fernthedev/Merge/blob/dev/json-types/shared/merge-types.schema.json)
- [bs-cordl-rust](https://github.com/QuestPackageManager/bs-cordl-rust) — the bindings whose paths you can use
- [quest-hook-rs](https://github.com/quest-dev/quest-hook-rs) — using the types at runtime
