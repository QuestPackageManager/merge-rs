//! Rust-only fields: `#[merge(native)]` keeps state il2cpp cannot
//! describe (`Vec`, `HashMap`, Rust structs with `Drop`) in a tail behind
//! the il2cpp fields. None of it is in the manifest: the macro exports the
//! tail's size and Merge grows the instance by it.
//!
//! The GC never runs Rust destructors, so a type with native fields gets a
//! `Finalize` override that drops them: generated when the type declares
//! none ([`HitHistory`]), or appended after the type's own ([`NoteTracker`]).
//!
//! Native fields start zeroed and the GC does not scan them: use types for
//! which all-zero bytes are valid (`Option<Box<T>>`, integers) and keep
//! `Gc<T>` references in il2cpp fields.

use merge_rs_macros::merge_type;

merge_type! {
    /// The generated finalizer. No `Finalize` here, so the macro emits
    /// `protected override Finalize`, which drops `misses` and `history`
    /// when the GC collects the component: the `Vec` is freed without any
    /// code in this type.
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
/// Plain Rust state with a `Drop` impl. As a native field it is dropped
/// by the type's finalizer, like any owned Rust value.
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

impl Drop for Session {
    fn drop(&mut self) {
        // Release whatever the session holds (handles, buffers, ...).
        // Runs on il2cpp's finalizer thread, after `Finalize` below.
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

        /// The type's own finalizer. The macro keeps this one instead of
        /// generating another, and its shim drops the native fields
        /// *after* the body returns: `session` is still alive here, and
        /// `Session::drop` runs right after. A finalizer must override
        /// `Object::Finalize` and take `&self`/`&mut self`; anything else
        /// is a compile error.
        #[merge(overrides = "System.Object::Finalize", family)]
        virtual fn Finalize(&mut self) {
            if let Some(session) = self.session.as_mut() {
                session.flush();
            }
        }
    }
}
