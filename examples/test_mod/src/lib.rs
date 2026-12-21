//! Example mod: a custom `TestBehaviour` type with one native-backed method
//! and one declaration-only method, declared entirely through merge-rs
//! macros and emitted into `merge_types.json` at build time.
//!
//! Build the mod:
//!
//! ```sh
//! cargo ndk -t arm64-v8a build --release
//! ```
//!
//! Emit the manifest (host build, links this crate's lib):
//!
//! ```sh
//! cargo run -p test_mod --bin merge_manifest -- merge_types.test_mod.json libtest_mod.so
//! ```
//!
//! Ship `libtest_mod.so` + `merge_types.test_mod.json` in the qmod; Merge's
//! `LoadAll` finds the manifest in the mods directory before il2cpp
//! registers any metadata and creates the type.

#![allow(non_snake_case)]

use merge_rs::{CustomType, merge_impl};

/// A class in a new `TestMod` image, parented to an existing game type,
/// with an interface. The declared fields are laid out by il2cpp when the
/// class is first used - no manual size math.
#[derive(CustomType)]
#[merge(
    assembly = "TestMod",
    namespace = "TestMod",
    parent = "UnityEngine.Component",
    interfaces = ["System.IDisposable"],
)]
pub struct TestBehaviour {
    /// Inferred: `int32`.
    pub amount: i32,
    /// Explicit manifest ref (the Rust type is a placeholder).
    #[merge(type = "System.String")]
    pub label: *const core::ffi::c_void,
    #[merge(type = "UnityEngine.Transform")]
    pub transform: *const core::ffi::c_void,
}

/// A plain value type with two fields.
#[derive(CustomType)]
#[merge(
    assembly = "TestMod",
    namespace = "TestMod",
    type_enum = "valuetype",
    value_type = true
)]
pub struct TestPair {
    pub a: i32,
    pub b: f32,
}

#[merge_impl]
impl TestBehaviour {
    /// Manifest method `GetAmount`, backed by this exact export: Merge
    /// `dlsym`s `TestBehaviour_GetAmount` from `codeFile` and uses it as the
    /// method pointer. Raw pointers stand in for `this` because a
    /// `#[no_mangle]` fn cannot take `&self`.
    #[merge_method(
        flags = 0x6 | 0x80 | 0x100, // public | hidebysig | virtual
        overrides = "UnityEngine.Component::Finalize",
    )]
    #[unsafe(no_mangle)]
    pub extern "C" fn TestBehaviour_GetAmount(_this: *mut core::ffi::c_void) -> i32 {
        42
    }

    /// Declaration-only: `symbol = false` gives the manifest method a null
    /// implementation; hook or implement it later through quest-hook-rs.
    #[merge_method(name = "Dispose", symbol = false)]
    pub fn Dispose(&self) {}
}

/// Proof that the optional runtime `ffi` feature links: referencing any
/// wrapper pulls the C ABI symbols in, and `libmerge.so` becomes a real
/// `DT_NEEDED` entry resolved against scotland2's loaded instance.
#[cfg(all(target_os = "android", feature = "ffi"))]
#[unsafe(no_mangle)]
pub extern "C" fn test_mod_ffi_smoke() -> i32 {
    unsafe {
        merge_rs::ffi::initialize();
        merge_rs::ffi::find_type_definition_index("System", "Object")
    }
}
