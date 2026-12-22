//! Rust-only fields: `#[merge(native)]` keeps state il2cpp cannot
//! describe (`Vec`, `HashMap`, Rust structs with `Drop`) in a tail behind
//! the il2cpp fields. None of it is in the manifest: the macro exports the
//! tail's size and Merge grows the instance by it.
//!
//! A type with native fields is dropped like any Rust value when the GC
//! collects it: the macro generates the il2cpp finalizer that does so. Owned
//! fields need no code ([`HitHistory`]); for cleanup of its own, a type
//! implements `Drop` ([`NoteTracker`]), with or without native fields. The
//! parent's finalizer, if it has one, runs last.
//!
//! Native fields start zeroed and the GC does not scan them: use types for
//! which all-zero bytes are valid (`Option<Box<T>>`, integers) and keep
//! `Gc<T>` references in il2cpp fields.

use merge_rs_macros::merge_type;

merge_type! {
    /// No cleanup code: `history` is dropped, and its `Vec` freed, when the
    /// GC collects the component.
    #[merge("CordlMod", "CordlMod")]
    pub class HitHistory : bs_cordl::UnityEngine::MonoBehaviour {
        pub hits: i32,
        /// Plain Rust integer: zero-valid, nothing to drop.
        #[merge(native)]
        misses: u32,
        /// Owned Rust data, zero-valid as `None`; created on first use.
        /// Boxed on purpose: `Option<Box<_>>` is guaranteed `None` when
        /// zeroed, `Option<Vec<_>>` is not.
        #[allow(clippy::box_collection)]
        #[merge(native)]
        history: Option<Box<Vec<f32>>>,
    }

    export impl HitHistory {
        pub fn OnNoteHit(&mut self, accuracy: f32) {
            self.hits += 1;
            self.history.get_or_insert_with(Default::default).push(accuracy);
        }

        pub fn OnNoteMiss(&mut self) {
            self.misses += 1;
        }
    }
}

/// Plain Rust state owned by a [`NoteTracker`].
#[derive(Default)]
pub struct Session {
    hits: Vec<i32>,
    flushed: usize,
}

impl Session {
    fn record(&mut self, combo: i32) {
        self.hits.push(combo);
    }

    /// Hand finished data somewhere (a file, a stats service, ...).
    fn flush(&mut self) {
        self.flushed = self.hits.len();
    }
}

merge_type! {
    #[merge("CordlMod", "CordlMod")]
    pub class NoteTracker : bs_cordl::UnityEngine::MonoBehaviour {
        pub combo: i32,
        #[merge(native)]
        session: Option<Box<Session>>,
    }

    export impl NoteTracker {
        /// Unity message: create the native state when the component
        /// wakes up.
        pub fn Awake(&mut self) {
            self.session = Some(Box::default());
        }

        pub fn OnNoteHit(&mut self) {
            self.combo += 1;
            let combo = self.combo;
            if let Some(session) = self.session.as_mut() {
                session.record(combo);
            }
        }
    }
}

/// Runs when the GC collects the component, before the native fields are
/// dropped, so `session` is still alive here. This is il2cpp's finalizer
/// thread: do not touch Unity objects or other managed references.
impl Drop for NoteTracker {
    fn drop(&mut self) {
        if let Some(session) = self.session.as_mut() {
            session.flush();
        }
    }
}
