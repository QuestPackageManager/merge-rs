//! Example mod: a custom type against the real
//! [bs-cordl-rust](https://github.com/QuestPackageManager/bs-cordl-rust)
//! bindings - the common scenario.
//!
//! merge-rs translates binding paths to manifest names purely by
//! convention, so the declaration below is checked against the *actual*
//! generated types: a typo, or a namespace whose `cordl_class_*` feature
//! is not enabled, is a compile error - not a runtime metadata abort.
//!
//! To *override* a method, the parent must really declare it `virtual`:
//! vtable slots are what `overrides` links to. Unity's message methods
//! (`Start`, `Update`, ...) are NOT virtual - `MonoBehaviour` declares no
//! such methods - so those are plain exports (Unity dispatches messages
//! to the most-derived method by name). For real overrides this uses
//! `Zenject::Context`: the abstract class Zenject injects through, whose
//! `InstallInstallers` is a genuine slot override any custom context
//! makes.
//!
//! bs-cordl-rust generates structs, inherent methods, and trait *impls*
//! (`Type`, `RefType`, ...). Generated with cordl's `traits` feature, each
//! interface and abstract class also gets a contract trait of its
//! overridable methods, named `<Type>_Methods`, whose abstract methods
//! rustc then requires of any implementation. Published bindings predate
//! that, so this example uses the other supported source of `trait impl`
//! targets: a thin local trait whose name matches the parent or a declared
//! interface, like [`traits`] below. Either way, implementing the trait
//! type-checks each exported signature against the shape you declared and
//! exports the method as an override/implementation of the metadata method
//! of the same name.
//!
//! ```sh
//! cargo ndk -t arm64-v8a build --release
//! ```

#![allow(non_snake_case)]

/// Thin local traits mirroring the metadata methods worth overriding.
/// merge-rs matches `trait impl` blocks to the parent/interface by trait
/// name, so these names must spell the metadata type (`Context`,
/// `IDisposable`), not a module path into the bindings.
pub mod traits {
    /// The `Zenject.Context` virtuals this mod overrides.
    pub trait Context {
        fn InstallInstallers(&mut self);
    }

    /// `System.IDisposable`, declared as an interface below.
    pub trait IDisposable {
        fn Dispose(&self);
    }
}

pub mod context {
    use libil2cpp::Gc;
    use merge_rs_macros::merge_type;

    merge_type! {
        /// Parent and interface ride on the declaration itself:
        /// `: Parent, Interface, ...` (paths into the real generated
        /// bindings; `Zenject::Context` resolves only with the
        /// `Zenject+Context` feature enabled). `Context` is abstract, so
        /// this type is the concrete context a scene uses. Like cordl's
        /// binding types, this one derefs to its parent: `mod_context.
        /// get_Container()`, `mod_context.GetRootGameObjects()`, ... all
        /// resolve through the `Deref` chain, and `AsRef<Context>` upcasts.
        #[merge("CordlMod", "CordlMod")]
        pub class ModContext : bs_cordl::Zenject::Context, bs_cordl::System::IDisposable {
            /// `Gc<T>` unwraps to `T`, roots stripped: `UnityEngine.Transform`.
            pub transform: Gc<bs_cordl::UnityEngine::Transform>,
            /// `libil2cpp::Il2CppString` -> `System.String`.
            pub label: Gc<libil2cpp::Il2CppString>,
            /// C#'s `[Inject(Id = "settings", Optional = true)]`: Zenject
            /// fills the field in, or leaves it null.
            #[attribute(bs_cordl::Zenject::InjectAttribute(Id = "settings", Optional = true))]
            pub settings: Gc<bs_cordl::UnityEngine::Transform>,
        }

        export impl ModContext {
            /// `&self`: the generated shim converts the raw instance
            /// pointer; no receiver would mean a C# static.
            pub fn IsReady(&self) -> bool {
                true
            }

            /// Unity *message*, not a virtual: `MonoBehaviour` declares no
            /// `Start`, so there is no slot to override - plain exported
            /// method, dispatched to this type by name.
            pub fn Start(&mut self) {
                // Game code sending the `Start` message lands here.
            }
        }

        /// Matches the declared parent by name: exports a real vtable
        /// override of `Zenject.Context::InstallInstallers` (slot 6),
        /// automatically flagged `virtual`, signature-checked against the
        /// local trait.
        trait impl crate::traits::Context for ModContext {
            fn InstallInstallers(&mut self) {
                // Custom installer logic; Zenject calls this on every
                // Context in the scene.
            }
        }

        /// Every interface in `implements` requires a matching block: the
        /// runtime type fills the interface's slots with these exports.
        trait impl crate::traits::IDisposable for ModContext {
            fn Dispose(&self) {}
        }
    }
}

/// Rust-only (`#[merge(native)]`) fields and `Drop`.
pub mod native;
