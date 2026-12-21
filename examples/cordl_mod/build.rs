//! Emits `merge_types.json` into OUT_DIR from this package's `merge_type!`
//! blocks (`mergegen` parses the source; no emit binary, no registration).

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // The `.so` Merge dlsym's the manifest method `symbol`s from.
    mergegen::emit_manifests("libcordl_mod.so")
}
