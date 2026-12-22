//! Source-tree scanning: find every `merge_type!` block in a package's
//! `src/` and emit the manifests (one `<crate>.json`). This is what a mod's
//! `build.rs` runs (through `mergegen::emit_manifests`) - no emitted
//! registration code, no binary to execute, purely syntactic and
//! deterministic. The block is parsed with `crate::merge_type::Def`, the
//! very parser the proc macro expands from, so a shim symbol and its
//! manifest entry cannot disagree.

use std::path::{Path, PathBuf};

use crate::merge_type::Def;
use crate::model::{self, Decl};

/// The variable [`crate::emit_manifests`] passes [`EmitOut::finalized`] to
/// the `merge_type!` macro in, comma-separated.
pub const FINALIZED_ENV: &str = "MERGE_FINALIZED";

/// Every `.rs` file under `dir`, recursively, sorted by path (so manifest
/// order is stable across machines and rebuilds). Also used by build scripts
/// to register `rerun-if-changed` for exactly the scanned files.
pub fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)?.flatten().collect();
    entries.sort_by_key(|e| e.path());
    for entry in entries {
        let path = entry.path();
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            rust_files(&path, out)?;
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
    Ok(())
}

/// Scan every Rust file under `package_dir/src`.
///
/// On success: the declarations, methods included (source order
/// preserved), plus warnings (duplicate names, unparsed blocks).
/// On error: one message per invalid block (with file, line and column),
/// so a build failure lists every problem at once.
pub fn scan_source_tree(package_dir: &Path) -> Result<(Vec<Decl>, Vec<String>), Vec<String>> {
    let src = package_dir.join("src");
    let mut files = Vec::new();
    if src.is_dir() {
        rust_files(&src, &mut files)
            .map_err(|e| vec![format!("merge-rs: reading sources failed: {e}")])?;
    }
    files.sort();

    let mut found = Found::default();
    let mut errors: Vec<String> = Vec::new();

    for file in &files {
        let Ok(text) = std::fs::read_to_string(file) else {
            continue;
        };
        let Ok(parsed) = syn::parse_file(&text) else {
            continue; // Not valid Rust (or generated code): never a manifest source.
        };
        scan_items(&parsed.items, &display(file), &mut found, &mut errors);
    }

    finalize_dropped(&mut found, &mut errors);

    if !errors.is_empty() {
        return Err(errors);
    }
    let decls: Vec<Decl> = found.defs.into_iter().map(|(_, def)| def.decl).collect();

    // Duplicate Rust names in one package would make the manifest identity
    // ambiguous; the first declaration wins and says so.
    let mut warnings = Vec::new();
    let mut seen: Vec<&str> = Vec::new();
    for decl in &decls {
        if seen.contains(&decl.rust_ident.as_str()) {
            warnings.push(format!(
                "type `{}` is declared twice in this package",
                decl.rust_ident
            ));
        }
        seen.push(&decl.rust_ident);
    }

    Ok((decls, warnings))
}

/// Whether a macro path spells `merge_type` (`merge_type`,
/// `merge_rs_macros::merge_type`, `::mergegen::merge_type`, ...).
fn is_merge_type(path: &syn::Path) -> bool {
    path.segments
        .last()
        .is_some_and(|s| s.ident == "merge_type" && s.arguments.is_empty())
}

/// What a scan collects.
#[derive(Default)]
struct Found {
    /// Each declaration with the file it is in.
    defs: Vec<(String, Def)>,
    /// The type names of all `impl Drop for ..` items, declared types or not.
    dropped: Vec<String>,
}

/// The type name of an `impl Drop for Type`.
fn drop_impl(item: &syn::ItemImpl) -> Option<String> {
    let (_, path, _) = item.trait_.as_ref()?;
    let syn::Type::Path(ty) = item.self_ty.as_ref() else {
        return None;
    };
    let ident = &ty.path.segments.last()?.ident;
    (path.segments.last()?.ident == "Drop").then(|| ident.to_string())
}

/// Give a `Finalize` to every declared type that implements `Drop`, and to
/// the types derived from one (il2cpp decides per class whether to finalize
/// its instances; the derived `Finalize` calls the parent's). Impls are
/// matched by type name alone: on a coincidence the extra finalizer drops
/// nothing, and the macro turns a missed one into a compile error.
fn finalize_dropped(found: &mut Found, errors: &mut Vec<String>) {
    let full_name = |d: &Decl| match d.namespace.as_str() {
        "" => d.name.clone(),
        ns => format!("{ns}.{}", d.name),
    };
    let mut done = vec![false; found.defs.len()];
    let mut finalized: Vec<String> = Vec::new();
    loop {
        let before = finalized.len();
        for ((file, def), done) in found.defs.iter_mut().zip(&mut done) {
            let native = !def.decl.native_fields.is_empty();
            let derived = def
                .decl
                .parent
                .as_ref()
                .is_some_and(|p| finalized.contains(p));
            if *done || !(native || derived || found.dropped.contains(&def.decl.rust_ident)) {
                continue;
            }
            *done = true;
            finalized.push(full_name(&def.decl));
            // Native fields already brought their finalizer.
            if !native && let Err(e) = def.finalize() {
                errors.push(at(file, &e));
            }
        }
        if finalized.len() == before {
            return;
        }
    }
}

fn scan_items(items: &[syn::Item], file: &str, found: &mut Found, errors: &mut Vec<String>) {
    use syn::Item;
    for item in items {
        match item {
            Item::Macro(m) if is_merge_type(&m.mac.path) => {
                // The exact parser the proc macro expands from.
                match syn::parse2::<Def>(m.mac.tokens.clone()) {
                    Ok(def) => found.defs.push((file.to_string(), def)),
                    Err(e) => errors.push(at(file, &e)),
                }
            }
            Item::Mod(m) => {
                if let Some((_, inner)) = &m.content {
                    scan_items(inner, file, found, errors);
                }
            }
            Item::Impl(i) => found.dropped.extend(drop_impl(i)),
            _ => {}
        }
    }
}

/// `file:line:col: message` for a syn error.
fn at(file: &str, e: &syn::Error) -> String {
    let span = e.span();
    let start = span.start();
    format!("{file}:{}:{}: {e}", start.line, start.column + 1)
}

fn display(path: &Path) -> String {
    path.display().to_string()
}

/// Result of a manifest emission.
#[derive(Debug)]
pub struct EmitOut {
    /// The manifest files written.
    pub files: Vec<PathBuf>,
    /// Total types written across all manifests.
    pub type_count: usize,
    /// Rust names of the types with a generated `Finalize`; the macro needs
    /// them to export its body.
    pub finalized: Vec<String>,
    /// Non-fatal problems (orphan methods, duplicate names, no sources).
    pub warnings: Vec<String>,
}

/// Scan `package_dir/src` and write the manifests into `out_dir`:
///
/// * no declarations: writes nothing and warns;
/// * one assembly: `out_dir/<crate>.json`;
/// * several assemblies: `out_dir/<crate>.<assembly>.json` each.
///
/// The stem is the package name from `Cargo.toml` (fallback
/// `merge_types`), so every mod ships its **own** manifest file - `chroma.json`
/// for the chroma crate - and mods sharing the Mods directory never
/// overwrite each other's manifest. Merge's `LoadAll` loads every `*.json`
/// in the tree that carries a `schemaVersion`.
///
/// `code_file` is the optional `.so` Merge dlsym's method `symbol`s from.
pub fn emit(
    package_dir: &Path,
    out_dir: &Path,
    code_file: Option<&str>,
) -> Result<EmitOut, Vec<String>> {
    let (decls, mut warnings) = scan_source_tree(package_dir)?;
    let mut files = Vec::new();
    if decls.is_empty() {
        warnings.push(format!(
            "no `merge_type!` blocks found under {}; nothing emitted",
            package_dir.join("src").display()
        ));
        return Ok(EmitOut {
            files,
            type_count: 0,
            finalized: Vec::new(),
            warnings,
        });
    }
    std::fs::create_dir_all(out_dir).map_err(|e| {
        vec![format!(
            "merge-rs: creating {} failed: {e}",
            out_dir.display()
        )]
    })?;
    let stem = manifest_stem(package_dir);
    clear_stale(out_dir, &stem);
    // Types that name no assembly go into one named after the crate
    // (`my-mod` -> `my_mod.dll`), so mods never share a default image.
    let crate_name = stem.replace('-', "_");
    let mut decls = decls;
    for decl in &mut decls {
        if decl.assembly.is_empty() {
            decl.assembly = crate_name.clone();
        }
    }
    let assemblies = model::assembly_names(&decls);
    if assemblies.len() == 1 {
        let path = out_dir.join(format!("{stem}.json"));
        write(
            &path,
            &model::manifest_json(assemblies[0], code_file, &decls),
        )?;
        files.push(path);
    } else {
        for assembly in assemblies {
            let scoped: Vec<Decl> = decls
                .iter()
                .filter(|d| d.assembly == assembly)
                .cloned()
                .collect();
            let path = out_dir.join(format!("{stem}.{assembly}.json"));
            write(&path, &model::manifest_json(assembly, code_file, &scoped))?;
            files.push(path);
        }
    }
    Ok(EmitOut {
        files,
        type_count: decls.len(),
        finalized: decls
            .iter()
            .filter(|d| d.generated_finalizer)
            .map(|d| d.rust_ident.clone())
            .collect(),
        warnings,
    })
}

/// Remove this emitter's own previous outputs from `out_dir` - the legacy
/// `merge_types*.json` naming and any `<stem>[.<assembly>].json` (renamed
/// assemblies included). OUT_DIR survives rebuilds, and since Merge loads
/// every manifest-marked JSON, a stale leftover would declare types twice.
fn clear_stale(out_dir: &Path, stem: &str) {
    let is_stale = |name: &str| -> bool {
        name.ends_with(".json") && (name.starts_with("merge_types") || name.starts_with(stem))
    };
    if let Ok(entries) = std::fs::read_dir(out_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file()
                && is_stale(
                    path.file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .as_ref(),
                )
            {
                let _ = std::fs::remove_file(&path);
            }
        }
    }
}

/// The package name from `<package_dir>/Cargo.toml` (naive scan of the
/// `[package]` section; no toml dependency), or `merge_types` when there is
/// nothing to read - the legacy manifest stem.
fn manifest_stem(package_dir: &Path) -> String {
    let mut in_package = false;
    if let Ok(toml) = std::fs::read_to_string(package_dir.join("Cargo.toml")) {
        for line in toml.lines() {
            let line = line.trim();
            if line.starts_with('[') {
                in_package = line == "[package]";
                continue;
            }
            if in_package
                && let Some(rest) = line
                    .strip_prefix("name")
                    .and_then(|r| r.trim_start().strip_prefix('='))
            {
                let name = rest.trim().trim_matches('\'').trim_matches('"');
                if !name.is_empty() {
                    return name.to_string();
                }
            }
        }
    }
    "merge_types".to_string()
}

fn write(path: &Path, contents: &str) -> Result<(), Vec<String>> {
    // Avoid touching the mtime when nothing changed: rebuilds of unchanged
    // sources should not look like manifest changes.
    if std::fs::read_to_string(path).ok().as_deref() != Some(contents) {
        std::fs::write(path, contents)
            .map_err(|e| vec![format!("merge-rs: writing {} failed: {e}", path.display())])?;
    }
    Ok(())
}
