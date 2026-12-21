# merge-rs

Rust-side companion to [Merge](https://github.com/Fernthedev/Merge): derive
macros that declare il2cpp types **at build time** and export them as a
`merge_types.json` manifest, which the Merge qmod loads before il2cpp
finishes initializing to materialize the types.

This follows the lapiz_rs / SongCore-oxidize practice of keeping il2cpp FFI
out of the Rust build entirely: the macros emit plain const data, a tiny
emit binary serializes it to JSON, and Merge does the metadata work in C++.

```
#[derive(CustomType)]          #[merge_impl] + #[merge_method]
  registers a TypeSchema         register MethodRegistrations
            \                        /
             linkme distributed slices (registry)
                        |
        src/bin/merge_manifest.rs  (cargo run, at build time)
                        |
                merge_types.json
                        |
      Merge::Json::LoadAll() -> Merge::API -> game metadata
```

## Using it from a mod

Declare types in your lib crate. Add both crates to your `Cargo.toml`
(linkme's attribute expands to paths in the consuming crate, so it must be
a direct dependency):

```toml
[dependencies]
merge-rs = "0.1"
linkme = "0.3"   # the derive registers through linkme distributed slices
clap = "4"       # only for the emit binary's emit_manifest_main! CLI
```

```rust
use merge_rs::{CustomType, merge_impl};

#[derive(CustomType)]
#[merge(assembly = "MyMod", namespace = "MyMod", parent = "UnityEngine.Component")]
pub struct MyBehaviour {
    pub amount: i32,                       // inferred: int32
    #[merge(type = "System.String")]
    pub label: *const core::ffi::c_void,   // explicit manifest ref
}

#[merge_impl]
impl MyBehaviour {
    #[merge_method(
        flags = 0x6 | 0x80 | 0x100,        // public | hidebysig | virtual
        overrides = "UnityEngine.Component::Finalize",
    )]
    #[unsafe(no_mangle)]
    pub extern "C" fn MyBehaviour_GetAmount(_this: *mut core::ffi::c_void) -> i32 { 42 }

    #[merge_method(symbol = false)]        // declaration-only, hook later
    pub fn Dispose(&self) {}
}
```

Emit the manifest from a bin target. The macro compiles your lib's source
into the emit binary, because a plain rlib dependency can have its
registration objects dropped by the linker:

```rust
// src/bin/merge_manifest.rs
merge_rs::emit_manifest_main!(#[path = "../lib.rs"] mymod_lib);
```

```sh
cargo run --bin merge_manifest -- merge_types.mymod.json libmymod.so
cargo ndk -t arm64-v8a build --release
```

Ship `libmymod.so` and `merge_types.mymod.json` in the qmod (`fileCopies`).
Merge scans the mods directory (`merge_types*.json` at the top level, or one
`merge_types.json` per mod folder) and builds everything before any game
code sees the metadata.

## Macro reference

### `#[derive(CustomType)]` on a struct

`#[merge(...)]` container options: `assembly` (image name, `<assembly>.dll`),
`namespace`, `name`, `parent` (type-ref string; Merge defaults to
`System.Object`), `interfaces` (array), `attributes` (TypeAttributes,
default `0x100021`), `type_enum` (`class`/`valuetype`/`interface`/...),
`value_type`, `size_offset` (extra instance bytes for native-only tail data;
declared fields are laid out by il2cpp, so you almost never need this).

`#[merge(...)]` field options: `type` (manifest type-ref; inferred from
Rust primitives — `i32`→`int32`, `f32`→`float`, `String`→`string`,
pointers→`T*`, arrays→`T[]`, `()`→`void`, dotted paths
`System::String`→`System.String`), `name`, `attributes`.

### `#[merge_impl]` on an impl block

Methods tagged `#[merge_method(...)]` join the manifest; other items pass
through untouched. Options: `name`, `return_type`, `param_types` (or
per-parameter `#[merge(ty = "...")]`), `flags`, `iflags`, `symbol` (string,
or `false` for declaration-only; default the fn's name, pair with
`#[unsafe(no_mangle)] pub extern "C"`), `overrides =
"Ns.Base.Type::MethodName"`. A first argument named `_this` is treated as
the raw instance stand-in and is not a manifest parameter.

### Multi-assembly output

One `merge_types.json` file carries exactly one assembly (Merge's format).
With types in several assemblies, the emitter writes
`merge_types.<assembly>.json` per assembly into the given directory - Merge
loads them all.

## Runtime: external / dynamic types (optional, `features = ["ffi"]`)

Everything above this section is all most mods need: the build-time
manifest flow pulls in no clang, no qpm2, and no Merge library. What
*cannot* be static - referencing types other systems created (C++
custom-types, other mods, the game) and fully dynamic declarations - goes
through the `ffi` module, an opt-in cargo feature that generates the
Merge C ABI bindings and links `libmerge.so` the way scotland2 provides
it: declare `merge` as a qmod dependency so scotland2 dlopens it first,
and the mod's `DT_NEEDED` entry resolves against that instance at load -
no `dlopen` at runtime.

```rust
use merge_rs::ffi::{ExistingType, create_assembly, create_image, create_types, initialize, NewType, types};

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

### Generating the bindings in your own build.rs (SongCore-style)

If your mod already runs qpm2/bindgen in its `build.rs`, skip merge-rs's
built-in bindings and generate your own with the same helper crate
merge-rs's build script uses (`merge-rs-build`, the vendored
`merge-capi.h` plus a configured bindgen builder):

```rust
// your build.rs (Android target; guard accordingly)
fn main() -> Result<(), Box<dyn std::error::Error>> {
    // qpm2 restore (or MERGE_EXTERN_DIR) + bindgen + libmerge.so search
    // path; see merge_rs_build::Options for the knobs.
    let bindings = merge_rs_build::setup(Default::default())?;
    println!("cargo:rustc-env=MERGE_BINDINGS={}", bindings.display());
    Ok(())
}
```

```rust
// your lib.rs
mod merge_bindings {
    #![allow(dead_code, non_camel_case_types, non_snake_case, non_upper_case_globals)]
    include!(env!("MERGE_BINDINGS"));
}
merge_rs::merge_capi_wrappers!(merge_bindings); // same safe API, your bindings
```

The wrappers carry the `#[link(name = "merge")]` attribute, so the final
cdylib gets both `-lmerge` (rustc replays it from the crate metadata) and
the `DT_NEEDED libmerge.so` entry; the build script only has to contribute
the library search path. Point `MERGE_EXTERN_DIR` at your project's
restored `extern/` to share one restore, and declare the `merge` qpm2
dependency there so `libmerge.so` lands in `extern/libs`.

## Building this repo

Pure Rust, builds on any host:

```sh
cargo test          # macro pipeline tests
cargo clippy
```

The example mod in `examples/test_mod` is a workspace member; it builds for
the host (manifest emission) and, with `cargo ndk -t arm64-v8a build
--release`, as an Android cdylib.

## Related

- [Merge fork (`dev/qpm2`)](https://github.com/Fernthedev/Merge/tree/dev/qpm2) -
  loads the manifests; schema in
  [`shared/merge-types.schema.json`](https://github.com/Fernthedev/Merge/blob/dev/qpm2/shared/merge-types.schema.json)
- [quest-hook-rs](https://github.com/quest-dev/quest-hook-rs) - runtime
  il2cpp FFI for actually *using* the types once they exist.
