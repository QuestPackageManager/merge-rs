//! Owns the whole binding pipeline, inline (scotland2_rs / flamingo_rs
//! style): qpm2 restore of the `merge` + `libil2cpp` packages (through
//! `quest_build_helper`, the quest-hook-rs build helper) and bindgen of
//! the restored `merge-capi.h`. Runs only when the `ffi` feature is
//! enabled; writes an empty `merge_bindings.rs` otherwise, so the
//! `include!` in `src/lib.rs` stays valid on builds without the feature.
//!
//! The link follows the scotland2_rs / flamingo_rs pattern: a
//! `rustc-link-search` into the restored `extern/libs` plus
//! `rustc-link-lib=dylib=merge`, giving the consumer's cdylib a
//! `DT_NEEDED libmerge.so` resolved against the instance scotland2
//! dlopened (the mod declares `merge` as a qmod dependency).
//!
//! merge-rs is strictly a Rust library - it is never packaged as a qmod,
//! and it carries no qpm2.json of its own. The extern tree comes from the
//! consumer's project:
//!
//! * `MERGE_EXTERN_DIR` points at the consuming project's restored
//!   `extern/` (set it in the mod's `.cargo/config.toml` `[env]` so it
//!   reaches dependency build scripts, which run before the mod's own);
//! * inside the merge-rs workspace itself (development), the enclosing
//!   `qpm2.json` - which depends on `merge` and `libil2cpp` - is restored
//!   instead. Against a local Merge fork checkout, package it once
//!   (`qpm2 qpkg --no-build merge-0.1.0.qpkg`) and install it locally
//!   (`qpm2 install -p merge-0.1.0.qpkg`); restore then pulls it like any
//!   published package.
//!
//! The runtime linking model: the mod declares `merge` as a qmod
//! dependency so scotland2 dlopens `libmerge.so` before loading the mod;
//! the mod's undefined `merge_*` references then resolve against that
//! global instance. No `dlopen` from Rust, no link-time library.

use std::{
    env, fs,
    path::{Path, PathBuf},
};

/// The vendored `merge-capi.h` fallback, used only when the extern tree
/// predates qpkg-packaged headers; normally the restored
/// `extern/includes/merge/merge-capi.h` is what bindgen parses.
const CAPI_HEADER: &str = include_str!("include/merge-capi.h");
/// The bindgen entry header, including `merge-capi.h` from the restored
/// (or vendored-fallback) include path.
const WRAPPER_HEADER: &str = include_str!("include/merge_wrapper.h");

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-env-changed=MERGE_EXTERN_DIR");
    println!("cargo:rerun-if-env-changed=CARGO_NDK_SYSROOT_PATH");
    println!("cargo:rerun-if-env-changed=QPM2_PATH");

    let ffi = env::var_os("CARGO_FEATURE_FFI").is_some();
    if !ffi {
        // Keep the include! in src/lib.rs valid when the module is not
        // compiled anyway (builds without the feature).
        let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
        fs::write(out.join("merge_bindings.rs"), "")?;
        return Ok(());
    }

    let extern_dir = match env::var_os("MERGE_EXTERN_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => {
            // Development convenience: inside a source checkout, restore
            // the enclosing workspace's qpm2.json (which depends on
            // `merge` and `libil2cpp`). A published merge-rs-ffi
            // dependency has no such ancestor - consumer projects set
            // MERGE_EXTERN_DIR instead.
            let package_dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
            let workspace: PathBuf = package_dir
                .ancestors()
                .find(|dir| dir.join("qpm2.json").is_file())
                .map(PathBuf::from)
                .ok_or(
                    "no qpm2 project found. Set MERGE_EXTERN_DIR to your mod \
                     project's restored extern/ (a project depending on \
                     merge-rs declares the `merge` qpm2 dependency itself); \
                     merge-rs is a library, not a qmod, and resolves externs \
                     from its consumers.",
                )?;
            quest_build_helper::qpm::restore(&workspace, true)?.join("extern")
        }
    };

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    generate_bindings(&extern_dir, &out_dir)?;

    // Link the way flamingo_rs / scotland2_rs do: point rustc at the
    // extern tree's libs directory and request the library. The final
    // cdylib carries a `DT_NEEDED libmerge.so`, which resolves against
    // the instance scotland2 already dlopened (the mod declares `merge`
    // as a qmod dependency).
    let libs = extern_dir.join("libs");
    println!(
        "cargo:rerun-if-changed={}",
        libs.join("libmerge.so").display()
    );
    println!("cargo:rustc-link-search=native={}", libs.display());
    println!("cargo:rustc-link-lib=dylib=merge");
    Ok(())
}

/// Write the bindgen wrapper into `out_dir` and return it together with the
/// include path spelling `merge-capi.h`: the header restored from the
/// `merge` qpm2 package when present (so bindgen always sees the C ABI of
/// the exact `libmerge.so` being linked), else the vendored fallback
/// written next to the wrapper.
fn prepare_header(
    extern_dir: &Path,
    out_dir: &Path,
) -> Result<(PathBuf, PathBuf), Box<dyn std::error::Error>> {
    let dir = out_dir.join("merge-headers");
    fs::create_dir_all(&dir)?;
    let wrapper = dir.join("merge_wrapper.h");
    write_if_changed(&wrapper, WRAPPER_HEADER)?;
    println!("cargo:rerun-if-changed={}", wrapper.display());

    let restored = extern_dir.join("includes").join("merge");
    if restored.join("merge-capi.h").is_file() {
        // The header ships in the `merge` qpkg; watch it like a source.
        println!(
            "cargo:rerun-if-changed={}",
            restored.join("merge-capi.h").display()
        );
        Ok((wrapper, restored))
    } else {
        let vendored = dir.join("merge-capi.h");
        write_if_changed(&vendored, CAPI_HEADER)?;
        println!("cargo:rerun-if-changed={}", vendored.display());
        Ok((wrapper, dir))
    }
}

/// bindgen builder configured for the Merge C ABI: C++ parsing (the header
/// elides struct tags), the allowlist of the capi surface and the il2cpp
/// identifiers it uses, and the qpm2-restored libil2cpp include paths.
fn builder(
    extern_dir: &Path,
    wrapper: &Path,
    capi_dir: &Path,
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
        // The merge-capi.h include directory, ahead of the general one.
        .clang_arg(format!("-isystem{}", capi_dir.display()))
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

/// Emit the wrapper and generate `merge_bindings.rs` into `out_dir`,
/// returning its path.
fn generate_bindings(
    extern_dir: &Path,
    out_dir: &Path,
) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let (wrapper, capi_dir) = prepare_header(extern_dir, out_dir)?;
    let bindings = builder(extern_dir, &wrapper, &capi_dir)?.generate()?;
    let path = out_dir.join("merge_bindings.rs");
    bindings.write_to_file(&path)?;
    Ok(path)
}

fn write_if_changed(path: &Path, contents: &str) -> Result<(), Box<dyn std::error::Error>> {
    let existing = fs::read_to_string(path).ok();
    if existing.as_deref() != Some(contents) {
        fs::write(path, contents)?;
    }
    Ok(())
}
