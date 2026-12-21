//! Build-time manifest emitter: the `#[path]` argument compiles
//! `test_mod`'s lib source into this binary, so every
//! `#[derive(CustomType)]` registration is linked in for serialization.
//! See the crate docs for usage.

// The example cdylib also builds for Android; this bin is host-only logic,
// but a plain `fn main` compiles everywhere.

// Referenced only through merge_rs::emit_manifest_main!'s expansion (::clap
// paths); keeps Cargo's unused-dependency lint informed.
use clap as _;

#[cfg(not(target_os = "android"))]
merge_rs::emit_manifest_main!(
    #[path = "../lib.rs"]
    test_mod_lib
);

#[cfg(target_os = "android")]
fn main() {}
