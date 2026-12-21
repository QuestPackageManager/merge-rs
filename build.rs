//! Generates the Merge C ABI bindings and records the runtime link against
//! `libmerge.so` via [`merge_rs_build`] - the same helper consumer mods use
//! in their own build scripts. The `DT_NEEDED libmerge.so` entry itself
//! comes from the `#[link]` attribute in [`merge_capi_wrappers`], which
//! rustc replays into every dependent crate's final link; this script only
//! has to make `libmerge.so` findable (`-L native=` propagates) and stable.
//!
//! The runtime linking model: declare `merge` as a qmod dependency so
//! scotland2 dlopens `libmerge.so` first; the mod's `DT_NEEDED` entry then
//! resolves against that instance at load. No `dlopen` from Rust.
//!
//! This only matters for the optional runtime `ffi` feature on Android
//! targets. The core build-time product (derive macros -> merge_types.json)
//! needs no qpm2 restore, no clang, and no Merge library; without the
//! feature - or on host targets, where `src/ffi.rs` is not compiled - this
//! script does nothing.

fn main() -> Result<(), Box<dyn std::error::Error>> {
    if cfg!(feature = "ffi") && std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("android") {
        merge_rs_build::setup(merge_rs_build::Options::default())?;
    }
    Ok(())
}
