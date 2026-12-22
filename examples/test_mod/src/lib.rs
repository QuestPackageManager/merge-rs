//! Example mod: custom types declared entirely through merge-rs macros,
//! naming types with plain manifest strings. See the sibling `cordl_mod`
//! example for the same declarations against generated bindings.
//!
//! ```sh
//! # builds the cdylib and writes test_mod.json into its OUT_DIR
//! cargo ndk -t arm64-v8a build --release
//! ```
//!
//! The manifests land in `$(cargo env MERGE_MANIFEST_DIR)`; ship
//! `libtest_mod.so` + `test_mod.json` in the qmod. Merge's `LoadAll`
//! finds the manifest in the mods directory before il2cpp registers any
//! metadata and creates the types.

#![allow(non_snake_case)]

use merge_rs_macros::merge_type;

/// Local stand-in for the C# `System.IDisposable` that `TestBehaviour`
/// declares below. `implements` requires a matching `trait impl`, and
/// implementing a real trait type-checks the exported signature.
pub trait IDisposable {
    fn Dispose(&self);
}

merge_type! {
    /// A class in a new `TestMod` image, parented to an existing game type,
    /// with an interface. The declared fields are laid out by il2cpp when
    /// the class is first used - no manual size math. `export impl` methods
    /// get generated `extern "C"` shims; the bodies are plain safe Rust.
    #[merge("TestMod", "TestMod", parent = "UnityEngine.Component",
            implements = ["System.IDisposable"])]
    pub class TestBehaviour {
        /// Inferred: `int32`.
        pub amount: i32,
        /// Explicit manifest ref (the Rust type is a placeholder).
        #[merge(type = "System.String")]
        pub label: *const core::ffi::c_void,
        #[merge(type = "UnityEngine.Transform")]
        pub transform: *const core::ffi::c_void,
    }

    export impl TestBehaviour {
        /// A plain export (not an override): exported plainly, dispatched
        /// by name like a Unity message receiver.
        pub fn GetAmount(&self) -> i32 {
            self.amount
        }

        /// An explicit override of a base virtual. `Finalize` is one of
        /// the few real virtuals on the default parent `System.Object`
        /// (Unity message methods are not virtual). In `trait impl`
        /// blocks the `overrides` target is derived from the trait +
        /// method name; here it is spelled out. Merge dlsym's the
        /// generated `__merge_TestBehaviour_Finalize` shim from `codeFile`
        /// and uses it as the method pointer.
        #[merge(overrides = "System.Object::Finalize")]
        virtual fn Finalize(&self) {}

        /// Static (no receiver): the C# method takes no instance and the
        /// default flags carry the Static bit.
        pub fn Create(amount: i32) -> TestBehaviour {
            TestBehaviour {
                amount,
                label: core::ptr::null(),
                transform: core::ptr::null(),
            }
        }
    }

    /// `implements = ["System.IDisposable"]` requires this block: the
    /// declared interface's methods are exported as overrides of
    /// `System.IDisposable::Dispose`.
    trait impl IDisposable for TestBehaviour {
        fn Dispose(&self) {
            // Real teardown would go here.
        }
    }
}

impl TestBehaviour {
    /// Plain Rust: never exported, never in the manifest.
    pub fn doubled(&self) -> i32 {
        self.amount * 2
    }
}

merge_type! {
    /// A plain value type with two fields: the `struct` keyword already
    /// spells that (`type_enum`/`value_type` exist for corner cases).
    #[merge(assembly = "TestMod", namespace = "TestMod")]
    pub struct TestPair {
        pub a: i32,
        pub b: f32,
    }
}

/// Rust-only (`#[merge(native)]`) fields and their generated finalizer.
pub mod native;
