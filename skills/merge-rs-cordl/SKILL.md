---
name: merge-rs-cordl
description: Declare custom il2cpp types for a Beat Saber Quest mod in Rust with merge-rs's `merge_type!` macro against bs-cordl-rust bindings (MonoBehaviour components, Zenject installers and services, vtable overrides, interface implementations, fields), wire up build.rs manifest emission, and ship the manifest + .so through the Merge qmod. Use when a Rust mod depends on merge-rs-macros / mergegen / bs_cordl, when writing or fixing a `merge_type!` block, when a merge_type! compile error appears, or when a custom type fails to load in game.
---

# merge-rs + bs-cordl: custom il2cpp types from Rust

`merge_type!` declares a type, compiles its methods into `extern "C"` shims, and
type-checks every binding path. The mod's `build.rs` (via `mergegen`) parses the
same source and writes a JSON manifest. At runtime the **Merge** qmod reads the
manifest before il2cpp initializes, builds the types, and `dlsym`s the shims
from the mod's `.so`. You need all three parts. A mod that compiles but ships no
manifest, or does not depend on `merge`, has no types in game.

Read the mod's existing `merge_type!` blocks and its `Cargo.toml` before you
edit. For every compile error, look up the message in
[reference.md](reference.md).

## 1. Project setup

```toml
# Cargo.toml
[lib]
crate-type = ["cdylib", "lib"]   # cdylib = the .so Merge dlsym's from

[dependencies]
merge-rs-macros = "0.1"
libil2cpp = { git = "https://github.com/QuestPackageManager/quest-hook-rs", default-features = false, features = ["il2cpp_v39"] }
bs_cordl  = { git = "https://github.com/QuestPackageManager/bs-cordl-rust", default-features = false, features = [
    "UnityEngine+MonoBehaviour",            # parents: type AND methods (inherited calls via Deref)
    "Zenject+MonoInstaller",
    "Zenject+DiContainer",                  # a type whose methods you call
    "cordl_class_TMPro+TextMeshProUGUI",    # field type: struct only is enough
    "cordl_class_Zenject+IInitializable",   # interfaces
    "cordl_class_Zenject+ITickable",
    "cordl_class_System+IDisposable",
    "cordl_class_System+Object",
] }

[build-dependencies]
mergegen = "0.1"
```

```rust
// build.rs. The argument is the file name of the .so that Merge loads symbols from.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    mergegen::emit_manifests("libmymod.so")
}
```

bs-cordl feature rules:
- `Ns+Type` enables the type, its inherent methods and their dependencies. Use it
  for the **parent** and for any type whose methods you call.
- `cordl_class_Ns+Type` enables the struct only. That is enough for field,
  parameter, return and interface types.
- Nested namespaces use `+`: `System+Collections+Generic+List_1`.
- A missing feature shows up as an "unresolved path" or "cannot find type" error
  on the binding path. To fix it, add the feature. Do not swap the path for a
  manifest string.

Build for Quest: `cargo ndk -t arm64-v8a build --release`.

Ship in the qmod: the `.so` plus every `*.json` from `$(cargo env MERGE_MANIFEST_DIR)`
(named `<crate>.json`, or `<crate>.<assembly>.json` for multi-assembly crates),
both copied into the mods directory through `fileCopies`, and `merge` as a qmod
dependency.

## 2. Rules for every block

- One `merge_type!` per type, holding exactly three kinds of item: the
  declaration, `export impl` blocks, and `trait impl` blocks. Put helpers and
  plain `impl`s **outside** the macro.
- `class` is a reference type. `struct` is a value type. After `:`, write the
  parent first, then the interfaces, **as bs-cordl paths**. The macro checks at
  compile time that each path's `libil2cpp::Type::NAMESPACE`/`CLASS_NAME`
  matches the name it emits. Every game type, Unity type and Zenject type has a
  binding, so a path is always available.
- Add `#![allow(non_snake_case)]` at the crate root. Exported method names are
  the C# names (`Awake`, `InstallBindings`).
- Methods cannot be generic, `unsafe`, `async` or variadic. Every parameter and
  return type must be FFI-safe: primitives, `Gc<T>` for managed objects,
  `#[repr(C)]` value types.
- bs-cordl generates no overridable traits. For a `trait impl`, declare a thin
  local trait whose **name equals the C# type name** of the parent or interface.
  The name links the block to the type. The trait methods check the signatures.

## 3. Realistic patterns

### A MonoBehaviour component

Unity messages (`Awake`, `Start`, `Update`, `OnEnable`, `OnDestroy`, ...) are
**not virtual**. `MonoBehaviour` declares none of them. Export them plainly and
Unity finds them by name. Do not override them.

```rust
use libil2cpp::Gc;
use merge_rs_macros::merge_type;

merge_type! {
    #[merge(namespace = "HitMod")]       // assembly defaults to the crate: hit_mod.dll
    pub class HitCounter : bs_cordl::UnityEngine::MonoBehaviour {
        label: Gc<bs_cordl::TMPro::TextMeshProUGUI>,   // -> TMPro.TextMeshProUGUI
        hits: i32,                                      // -> int32
    }

    export impl HitCounter {
        pub fn Awake(&mut self) {
            self.hits = 0;
            // Inherited members resolve through Deref to MonoBehaviour:
            let _go = self.get_gameObject();
        }

        pub fn OnNoteHit(&mut self) {   // called from your hooks, or by name from C#
            self.hits += 1;
        }
    }
}
```

### A Zenject installer: override an inherited virtual

`InstallBindings` is declared on `Zenject.MonoInstallerBase`, not on
`MonoInstaller`. Merge looks up the override target **only on the type you
name**, so name the declaring type explicitly. A `trait impl MonoInstaller`
would make Merge target `Zenject.MonoInstaller::InstallBindings`, which does not
exist. Merge then logs "base method ... not found" and leaves the slot unfilled.

```rust
merge_type! {
    #[merge(namespace = "HitMod")]
    pub class MyMenuInstaller : bs_cordl::Zenject::MonoInstaller {}

    export impl MyMenuInstaller {
        #[merge(overrides = "Zenject.MonoInstallerBase::InstallBindings")]
        virtual fn InstallBindings(&mut self) {
            let _container = self.get_Container();   // Deref chain up to MonoInstallerBase
            // container.Bind...(); bind HitTracker below
        }
    }
}
```

Use `trait impl Parent` only when the **direct** parent declares the virtual
itself. bs-cordl's `Zenject::Context::InstallInstallers` is one such method; see
`examples/cordl_mod`.

### A Zenject service: interfaces

Each interface in the `:` clause **requires** a `trait impl` block. Without one,
the build fails rather than leaving runtime slots dangling. Interface methods
become `virtual final newslot`.

```rust
pub mod traits {
    pub trait IInitializable { fn Initialize(&mut self); }
    pub trait ITickable      { fn Tick(&mut self); }
    pub trait IDisposable    { fn Dispose(&mut self); }
}

merge_type! {
    #[merge(namespace = "HitMod")]
    pub class HitTracker : bs_cordl::System::Object,
                           bs_cordl::Zenject::IInitializable,
                           bs_cordl::Zenject::ITickable,
                           bs_cordl::System::IDisposable {
        elapsed: f32,
    }

    trait impl crate::traits::IInitializable for HitTracker {
        fn Initialize(&mut self) { self.elapsed = 0.0; }
    }
    trait impl crate::traits::ITickable for HitTracker {
        fn Tick(&mut self) { /* per frame */ }
    }
    trait impl crate::traits::IDisposable for HitTracker {
        fn Dispose(&mut self) {}
    }
}
```

### Choosing the override form

| You want | Write |
| --- | --- |
| Unity message | Plain `export impl` method |
| Virtual declared on the **direct** parent | `trait impl Traits::<ParentName> for Ty` |
| Virtual declared further up (`MonoInstallerBase`, `Object::Finalize`, ...) | `#[merge(overrides = "Ns.Declaring::Method")] virtual fn ..` |
| Interface method | `trait impl Traits::<IfaceName> for Ty` |
| A new virtual for subclasses | `virtual new fn` |

Override only methods that are really `virtual`/`abstract`. To check, open the
bs-cordl `*_mod.rs` file for the declaring type.

## 4. Field layout

The macro gives the struct the managed instance layout, the same way cordl does:
`#[repr(C)]`, with the parent binding inserted as a hidden first field
(`__cordl_parent`). The object header is used instead when there is no parent.
In exported methods, `self.hits` and `self.label` therefore read the real
il2cpp fields, and `Deref`/`AsRef` reach the parent.

Consequences:
- Do not add your own `#[repr(...)]`. If one is present, the macro keeps it, and
  the layout is then yours to keep correct.
- You never build these structs with a struct literal. il2cpp allocates the
  instances (`AddComponent`, Zenject `Bind<..>().AsSingle()`, `il2cpp_object_new`).
- Value types (`struct` keyword) get `#[repr(C)]` and no prefix.
- Every type implements `libil2cpp::Type` (reference types also
  `AsRef`/`AsMut<Il2CppObject>` and to each path-declared interface), so
  `Gc<T>`, `cast`, `type_cast` and `#[inject(T)]` work. `T::merge_class()` returns the class, or `None` before Merge made
  it: use it to fail gracefully instead of the `Type` impl's panic. Do not
  write your own `unsafe_impl_reference_type!` for a merge type.

### Native (Rust-only) fields

Mark a field `#[merge(native)]` to keep Rust state that il2cpp cannot describe:
`Vec`, `HashMap`, `Box<dyn ..>`, Rust enums, handles. Native fields are **not**
in the manifest. They live in a tail behind the il2cpp fields. The macro exports
the tail's size (`__merge_<Type>__native_size`), the manifest names only that
symbol (`sizeOffsetSymbol`), and Merge grows the instance by it.

```rust
merge_type! {
    #[merge(namespace = "HitMod")]
    pub class HitCounter : bs_cordl::UnityEngine::MonoBehaviour {
        label: Gc<bs_cordl::TMPro::TextMeshProUGUI>,   // il2cpp fields first
        hits: i32,
        #[merge(native)]
        history: Option<Box<Vec<f32>>>,                 // then the native tail
        #[merge(native)]
        best_streak: u32,
    }

    export impl HitCounter {
        pub fn OnNoteHit(&mut self) {
            self.hits += 1;
            self.history.get_or_insert_with(Default::default).push(1.0);
        }

    }
}
```

Rules. The first two are compile errors. The rest are on you. See
`examples/cordl_mod/src/native.rs` for a type with and without its own `Drop`.
- Native fields go **after** every il2cpp field.
- They need a `class` whose parent is a binding path, or no parent. A string
  parent's size is unknown, and a value type has no object to extend.
- **Zeroed at start.** il2cpp allocates zeroed memory and runs no Rust
  constructor. Use types for which all-zero bytes are valid: integers, floats,
  `bool`, `Option<Box<T>>`, `Option<NonNull<T>>`, `Option<&T>`. A bare `Vec`,
  `String` or `Box` is undefined behaviour when zeroed. Wrap it in
  `Option<Box<..>>` and create it lazily.
- **Cleanup is `Drop`.** A class with native fields, or with an `impl Drop`, is
  dropped when the GC collects it, so owned native fields need no code. For
  cleanup of its own, write a plain `impl Drop for HitCounter` outside the block.
  Native fields are not required for that. It runs first, with the native fields
  still alive; then they are dropped; then the parent's `Finalize` is called (C#
  or `merge_type!`), so never call it yourself. Do not declare `Finalize` or take
  `self` by value on such a type: both are compile errors. The build script finds
  the impl by reading `src`, so write it directly, not through another macro.
  `drop` runs on il2cpp's finalizer thread, so do not touch Unity objects or
  other managed references in it.
- **Not scanned by the GC.** Never store `Gc<T>` or other managed pointers in a
  native field. The GC can free what they point to. Keep managed references in
  il2cpp fields.

## 5. Type mapping cheatsheet

| Rust | Manifest |
| --- | --- |
| `i8 u8 i16 u16 i32 u32 i64 u64` | `sbyte byte int16 uint16 int32 uint32 int64 uint64` |
| `isize usize f32 f64 bool char` | `intptr uintptr float double bool char` |
| `()` / no return | `void` |
| `Gc<T>` | `T` |
| `bs_cordl::Ns::Type` (`cordl`, `crate`, `__il`, `libil2cpp`, `Il2Cpp` roots also stripped) | `Ns.Type` |
| `Il2CppString` / `Il2CppObject` / `Il2CppArray` | `System.String` / `System.Object` / `System.Array` |
| `List_1<i32>` (any `Name_N<..>`) | ``Ns.List`1<int32>``. Inside `#[merge(...)]` write it as `List_1::<i32>`. |
| `&T`, `*const T`, `*mut T` | `T*` |
| `[T; N]` | `T[]` |
| `ByRef<T>`, `ByRefMut<T>`, `ByRefReadOnly<T>` | `T&`. Params and returns only: rejected on a field. |
| methods `get_X` / `set_X` | also declare the property `X` |
| any other generic | needs `#[merge(type = "...")]` (field) / `#[merge(ty = "...")]` (param) |

## 6. Attribute options

Declaration `#[merge(...)]`: `namespace` (default: global namespace) and `name`
(default: the Rust ident). `assembly` defaults to the crate name (`hit-mod` →
`hit_mod.dll`), so one crate gets one image without you naming it. Set it only to
split a mod across images. That emits `<crate>.<assembly>.json` per image. The
positional form `("Assembly", "Namespace")` also works. Other options: `attributes = sealed | abstract | ...`,
`type_enum`, `value_type`, `size_offset`, and `runtime_namespace = path::to::fn`
(for a namespace that build.rs rewrites in the manifest: `merge_class()` looks
the class up in what the function returns).

Method `#[merge(...)]`: `name`, flag words (`virtual final newslot abstract
static public private family assembly specialname ...`), `flags = ...` (replaces
the defaults), `overrides = "Ns.Declaring::Method"`, `symbol`, `iflags`. Numbers
must be literal expressions (`0x6 | 0x80`). Named consts do not work: the build
script parses source text and never evaluates it.

Field `#[merge(...)]`: `type`/`ty`, `name`, `attributes` (default `public`; words
like `private | initonly`), or `native` alone
(Rust-only, see section 4).

C# attributes go in `#[attribute(...)]`, on the declaration, a field, a method or
a parameter: `#[attribute(bs_cordl::Zenject::InjectAttribute(Id = "x", Optional = true))]`.
The type is a binding path (enable its cordl feature) or a string, always with the
full class name (`InjectAttribute`). Values: literals, `null`, `typeof(Path)`,
`[a, b]`. Enum members are numbers, with `as Path::To::Enum` only for `object`
parameters. Give optional constructor arguments too. For the property of a
`get_X`/`set_X` method write `#[attribute(property: Path)]`. Not allowed on
`#[merge(native)]` fields.

## 7. Verify before you finish

1. `cargo ndk -t arm64-v8a build --release` passes. Binding-path name checks
   and interface completeness are compile errors.
2. Open the emitted manifest (`$(cargo env MERGE_MANIFEST_DIR)/<crate>.json`).
   Check each `parent`, `interfaces`, `overrides` (it must name the type that
   **declares** the method) and `symbol` (`__merge_<Type>_<Method>`).
3. Check the symbols are exported:
   `llvm-nm -D --defined-only target/aarch64-linux-android/release/libmymod.so | grep __merge_`.
4. In game, read Merge's log (`adb logcat | grep -i merge`). Look for
   "override base ... not found" and "base method ... not found". These are
   logged, not fatal. The type loads with an empty slot and crashes later, when
   that method is called.
