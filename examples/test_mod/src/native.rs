//! A native field on a parentless type, dropped by the generated finalizer.

use std::collections::HashMap;

use merge_rs_macros::merge_type;

merge_type! {
    /// No parent means `System.Object`: the struct gets the bare object
    /// header as its prefix, so native fields work here too. The
    /// `HashMap` is Rust-only (never in the manifest) and starts as `None`
    /// in the zeroed instance; the macro-generated `Finalize` drops it, and
    /// with it every `String`, when the GC collects the object.
    #[merge(assembly = "TestMod", namespace = "TestMod")]
    pub class TestCache {
        pub lookups: i32,
        // Boxed on purpose: `Option<Box<_>>` is guaranteed `None` when
        // zeroed, `Option<HashMap<_>>` is not.
        #[allow(clippy::box_collection)]
        #[merge(native)]
        entries: Option<Box<HashMap<i32, String>>>,
    }

    export impl TestCache {
        pub fn Insert(&mut self, key: i32) {
            self.lookups += 1;
            self.entries
                .get_or_insert_with(Default::default)
                .insert(key, key.to_string());
        }

        pub fn Contains(&self, key: i32) -> bool {
            self.entries.as_ref().is_some_and(|e| e.contains_key(&key))
        }
    }
}
