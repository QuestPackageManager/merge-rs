//! Manifest generator for the [Merge](https://github.com/Fernthedev/Merge)
//! qmod - the cbindgen of Merge manifests (one `<crate>.json` per mod): a *build-dependency* library your
//! mod's `build.rs` calls, which parses your source for the same
//! `merge_type!` blocks the
//! [`merge-rs-macros`](https://docs.rs/merge-rs-macros) crate expands, and
//! writes the manifests into `OUT_DIR`. No CLI binary, no registration code,
//! fully deterministic, and nothing talks to the game at compile time.
//!
//! ```no_run
//! // build.rs
//! fn main() -> Result<(), Box<dyn std::error::Error>> {
//!     mergegen::emit_manifests("libmymod.so")
//! }
//! ```
//!
//! The manifest format is defined by the Merge fork:
//! <https://github.com/Fernthedev/Merge/blob/dev/json-types/shared/merge-types.schema.json>
//!
//! Runtime C ABI access (referencing types other systems created, dynamic
//! declarations) lives in the separate
//! [`merge-rs-ffi`](https://docs.rs/merge-rs-ffi) crate, which also owns the
//! bindgen pipeline for the vendored `merge-capi.h`.

use std::{
    env,
    path::{Path, PathBuf},
};

pub mod attrs;
pub mod custom_attributes;
pub mod merge_type;
pub mod model;
pub mod parse;
pub mod scan;
pub mod tabledefs;

/// Write the package's manifests (`<crate>.json`, see [`scan::emit`]),
/// straight from source:
/// every `merge_type!` block under `<CARGO_MANIFEST_DIR>/src` is parsed and
/// serialized into `OUT_DIR`. The build re-runs whenever any scanned source
/// file changes, so the manifests in `OUT_DIR` are always current; take
/// `MERGE_MANIFEST_DIR` from the environment when packaging to find them.
///
/// `code_file` is the `.so` Merge dlsym's manifest method `symbol`s from,
/// e.g. `"libmymod.so"` (use [`emit_manifests_at`] with `None` for
/// manifest-only mods).
///
/// Typical mod `build.rs`:
///
/// ```no_run
/// fn main() -> Result<(), Box<dyn std::error::Error>> {
///     mergegen::emit_manifests("libmymod.so")
/// }
/// ```
pub fn emit_manifests(code_file: &str) -> Result<(), Box<dyn std::error::Error>> {
    emit_manifests_at(
        &PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()),
        &PathBuf::from(env::var_os("OUT_DIR").unwrap()),
        Some(code_file),
    )
}

/// [`emit_manifests`] with explicit directories (and `code_file: None`).
pub fn emit_manifests_at(
    package_dir: &Path,
    out_dir: &Path,
    code_file: Option<&str>,
) -> Result<(), Box<dyn std::error::Error>> {
    // Re-run whenever any scanned source changes: cargo only tracks
    // explicitly-listed rerun paths, so enumerate the same files the
    // scanner reads.
    let mut sources = Vec::new();
    scan::rust_files(&package_dir.join("src"), &mut sources).unwrap_or_default();
    for file in &sources {
        println!("cargo:rerun-if-changed={}", file.display());
    }

    let out = scan::emit(package_dir, out_dir, code_file).map_err(|errors| {
        for e in &errors {
            eprintln!("{e}");
        }
        "mergegen: invalid `merge_type!` declarations (see errors above)"
    })?;
    for warning in &out.warnings {
        println!("cargo:warning=mergegen: {warning}");
    }
    println!(
        "cargo:rustc-env={}={}",
        scan::FINALIZED_ENV,
        out.finalized.join(",")
    );
    println!("cargo:rustc-env=MERGE_MANIFEST_DIR={}", out_dir.display());
    for (i, file) in out.files.iter().enumerate() {
        println!("cargo:rustc-env=MERGE_MANIFEST_{i}={}", file.display());
    }
    Ok(())
}
