//! build-script helpers for [merge-rs](https://github.com/QuestPackageManager/merge-rs),
//! so consumer mods (SongCore-style) generate the Merge C ABI bindings in
//! **their own** `build.rs` instead of relying on merge-rs's build script.
//!
//! Typical consumer `build.rs`:
//!
//! ```no_run
//! fn main() -> Result<(), Box<dyn std::error::Error>> {
//!     // One call: qpm2 restore (or MERGE_EXTERN_DIR), bindgen, and the
//!     // libmerge.so link when building for Android.
//!     let bindings = merge_rs_build::setup(merge_rs_build::Options::default())?;
//!     println!("cargo:rustc-env=MERGE_BINDINGS={}", bindings.display());
//!     Ok(())
//! }
//! ```
//!
//! and in the consumer's library:
//!
//! ```ignore
//! mod merge_bindings {
//!     #![allow(dead_code, non_camel_case_types, non_snake_case, non_upper_case_globals)]
//!     include!(env!("MERGE_BINDINGS"));
//! }
//! merge_rs::merge_capi_wrappers!(merge_bindings);
//! ```
//!
//! which instantiates merge-rs's safe wrapper layer (`ExistingType`,
//! `create_types`, ...) on top of the generated module.

use std::{
    env, fs,
    path::{Path, PathBuf},
};

/// The vendored `merge-capi.h` (mirrors the Merge fork's `shared/merge-capi.h`,
/// dev/qpm2 branch).
pub const CAPI_HEADER: &str = include_str!("../include/merge-capi.h");
/// The bindgen entry header including [`CAPI_HEADER`].
pub const WRAPPER_HEADER: &str = include_str!("../include/merge_wrapper.h");

/// Options for [`setup`].
pub struct Options {
    /// Crate directory whose `qpm2.json` is restored when `MERGE_EXTERN_DIR`
    /// is unset. Defaults to `CARGO_MANIFEST_DIR`.
    pub package_dir: PathBuf,
    /// Where to write the bindings; `merge_bindings.rs` is created inside.
    /// Defaults to `OUT_DIR`.
    pub out_dir: PathBuf,
    /// Emit the `libmerge.so` link flags when building for Android.
    /// Defaults to true.
    pub link: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            package_dir: PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()),
            out_dir: PathBuf::from(env::var_os("OUT_DIR").unwrap()),
            link: true,
        }
    }
}

/// Restore the qpm2 dependencies (or take them from a parent project) and
/// generate the bindings; on Android also emit the `libmerge.so` link.
/// Returns the path of the written `merge_bindings.rs`.
pub fn setup(options: Options) -> Result<PathBuf, Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-env-changed=MERGE_EXTERN_DIR");
    println!("cargo:rerun-if-env-changed=MERGE_LIB_DIR");
    println!("cargo:rerun-if-env-changed=CARGO_NDK_SYSROOT_PATH");
    println!("cargo:rerun-if-env-changed=QPM2_PATH");

    let extern_dir = extern_dir(&options.package_dir)?;
    let bindings = generate_bindings(&extern_dir, &options.out_dir)?;
    if options.link && env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("android") {
        link(&extern_dir)?;
    }
    Ok(bindings)
}

/// Resolve the qpm2 `extern/` directory: `MERGE_EXTERN_DIR` if set (point it
/// at a parent project's restore output), otherwise a `qpm2 restore` of
/// `package_dir/qpm2.json` into `OUT_DIR/qpm` (the checkout is never
/// modified).
pub fn extern_dir(package_dir: &Path) -> Result<PathBuf, Box<dyn std::error::Error>> {
    match env::var_os("MERGE_EXTERN_DIR") {
        Some(path) => Ok(PathBuf::from(path)),
        None => Ok(quest_build_helper::qpm::restore(package_dir, true)?.join("extern")),
    }
}

/// Write the vendored headers into `dir` (idempotent) and return the wrapper
/// path to feed bindgen.
pub fn emit_headers(dir: &Path) -> Result<PathBuf, Box<dyn std::error::Error>> {
    fs::create_dir_all(dir)?;
    write_if_changed(&dir.join("merge-capi.h"), CAPI_HEADER)?;
    let wrapper = dir.join("merge_wrapper.h");
    write_if_changed(&wrapper, WRAPPER_HEADER)?;
    println!(
        "cargo:rerun-if-changed={}",
        dir.join("merge-capi.h").display()
    );
    println!("cargo:rerun-if-changed={}", wrapper.display());
    Ok(wrapper)
}

/// bindgen builder configured for the Merge C ABI: C++ parsing (the header
/// elides struct tags), the allowlist of the capi surface and the il2cpp
/// identifiers it uses, and the qpm2-restored libil2cpp include paths.
pub fn builder(
    extern_dir: &Path,
    wrapper: &Path,
) -> Result<bindgen::Builder, Box<dyn std::error::Error>> {
    // libil2cpp publishes its include roots through toolchain.json, which
    // sits next to the extern directory.
    let qpm_root = extern_dir
        .parent()
        .filter(|p| p.join("toolchain.json").is_file())
        .map(Path::to_path_buf)
        .or_else(|| {
            // MERGE_EXTERN_DIR may point at the package dir rather than
            // extern/ itself.
            extern_dir
                .join("toolchain.json")
                .is_file()
                .then(|| extern_dir.to_path_buf())
        });

    let mut builder = bindgen::Builder::default()
        .generate_cstr(true)
        // merge-capi.h is C++ (extern "C" guarded): it elides struct tags in
        // self-references, which a C parse rejects.
        .clang_arg("-xc++")
        .clang_arg("-std=c++20")
        .clang_args([
            "-include",
            "stdint.h",
            "-include",
            "stdbool.h",
            "-include",
            "stddef.h",
        ])
        .clang_arg(format!("-isystem{}", extern_dir.join("includes").display()))
        .header(wrapper.display().to_string())
        .allowlist_function("merge_.*")
        .allowlist_type("Merge.*")
        // The il2cpp identifiers merge-capi.h traffics in.
        .allowlist_type(
            "Il2CppTypeDefinition|Il2CppType|Il2CppTypeEnum|Il2CppMethodPointer|\
             InvokerMethod|\
             AssemblyIndex|ImageIndex|TypeDefinitionIndex|TypeIndex|MethodIndex|\
             FieldIndex|PropertyIndex|StringIndex|GenericContainerIndex",
        )
        .default_enum_style(bindgen::EnumVariation::Rust {
            non_exhaustive: true,
        })
        // Edition-2024: bindgen's own unsafe fn bodies would otherwise warn
        // (unsafe_op_in_unsafe_fn) in every consumer.
        .wrap_unsafe_ops(true)
        .derive_debug(true)
        .derive_copy(true);

    match &qpm_root {
        Some(root) => {
            let toolchain_json = root.join("toolchain.json");
            println!("cargo:rerun-if-changed={}", toolchain_json.display());
            let raw: serde_json::Value =
                serde_json::from_str(&fs::read_to_string(&toolchain_json)?)?;
            for key in ["includePaths", "systemIncludes"] {
                let flag = if key == "includePaths" {
                    "-I"
                } else {
                    "-isystem"
                };
                if let Some(paths) = raw["compileOptions"][key].as_array() {
                    for path in paths.iter().filter_map(|p| p.as_str()) {
                        builder = builder.clang_arg(format!("{flag}{}", root.join(path).display()));
                    }
                }
            }
        }
        None => {
            // No toolchain.json: the plain qpm2 header layout.
            builder = builder.clang_arg(format!(
                "-isystem{}",
                extern_dir.join("includes/libil2cpp/libil2cpp").display()
            ));
        }
    }

    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("android")
        && let Some(sysroot) = env::var_os("CARGO_NDK_SYSROOT_PATH")
    {
        builder = builder.clang_arg(format!("--sysroot={}", Path::new(&sysroot).display()));
    }
    // No CargoCallbacks: the restored headers are written while the build
    // script runs, and watching them would rerun it on every build.
    Ok(builder)
}

/// Emit the headers and generate `merge_bindings.rs` into `out_dir`,
/// returning its path.
pub fn generate_bindings(
    extern_dir: &Path,
    out_dir: &Path,
) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let wrapper = emit_headers(&out_dir.join("merge-headers"))?;
    let bindings = builder(extern_dir, &wrapper)?.generate()?;
    let path = out_dir.join("merge_bindings.rs");
    bindings.write_to_file(&path)?;
    Ok(path)
}

/// The libmerge.so search order for a consumer project:
/// 1. `MERGE_LIB_DIR`, if set;
/// 2. the parent project's restore output, `<CARGO_MANIFEST_DIR>/extern/libs`
///    (a project depending on merge-rs declares the `merge` qpm2 dependency
///    itself and passes `extern_dir` here);
/// 3. a sibling `../Merge/build` checkout, for developing against a local
///    Merge fork.
pub fn link(extern_dir: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(dir) = env::var_os("MERGE_LIB_DIR") {
        candidates.push(dir.into());
    }
    if let Some(manifest_dir) = env::var_os("CARGO_MANIFEST_DIR") {
        let manifest_dir = PathBuf::from(manifest_dir);
        candidates.push(manifest_dir.join("extern").join("libs"));
        // A sibling `../Merge/build` checkout, for developing against a
        // local Merge fork from the crate root.
        candidates.push(manifest_dir.join("..").join("Merge").join("build"));
    }
    // The caller's directory is tried both directly (a library dir) and as
    // a qpm2 restore root (which holds `libs/`).
    candidates.push(extern_dir.to_path_buf());
    candidates.push(extern_dir.join("libs"));

    // Some network/ntfs mounts mishandle `..` lookups; clean the
    // candidates lexically (and resolve symlinks only when the path is
    // already `..`-free) so the probe below never traverses a `..`.
    let candidates: Vec<PathBuf> = candidates.iter().map(|p| normalize(p)).collect();

    let lib_dir = candidates
        .iter()
        .find(|dir| dir.join("libmerge.so").is_file())
        .ok_or_else(|| {
            format!(
                "libmerge.so not found in {} (set MERGE_LIB_DIR, or build the \
                 Merge fork / restore a published `merge` package before \
                 linking for Android)",
                candidates
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        })?;
    println!(
        "cargo:rerun-if-changed={}",
        lib_dir.join("libmerge.so").display()
    );
    println!("cargo:rustc-link-search=native={}", lib_dir.display());
    // Rust links cdylibs allowing undefined symbols, and the default
    // --as-needed then drops the DT_NEEDED entry entirely. The merge_*
    // references must bind against libmerge.so (whose already-loaded
    // instance scotland2 dlopened as a qmod dependency), so pin it:
    // no-as-needed keeps NEEDED even when the linker treats references as
    // ignorable.
    println!("cargo:rustc-link-arg=-Wl,--no-as-needed");
    println!("cargo:rustc-link-lib=dylib=merge");
    Ok(())
}

/// Lexically normalize a path: resolve `.` and cancel `dir/..` pairs
/// without touching the filesystem, so probes never need a `..` lookup
/// (which some network/ntfs mounts mishandle). Leading `..` of a relative
/// path are kept; trailing `..` of an absolute path are dropped.
fn normalize(path: &Path) -> PathBuf {
    let mut parts: Vec<std::ffi::OsString> = Vec::new();
    for comp in path.components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => match parts.last() {
                Some(last) if last != ".." => {
                    parts.pop();
                }
                _ if path.is_relative() => parts.push(comp.as_os_str().to_os_string()),
                _ => {}
            },
            other => parts.push(other.as_os_str().to_os_string()),
        }
    }
    parts.iter().collect()
}

fn write_if_changed(path: &Path, contents: &str) -> Result<(), Box<dyn std::error::Error>> {
    let existing = fs::read_to_string(path).ok();
    if existing.as_deref() != Some(contents) {
        fs::write(path, contents)?;
    }
    Ok(())
}
