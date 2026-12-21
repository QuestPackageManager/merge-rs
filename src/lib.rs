//! Build-time il2cpp type declarations for the
//! [Merge](https://github.com/Fernthedev/Merge) qmod, from Rust.
//!
//! The workflow follows the lapiz_rs / SongCore-oxidize practice of keeping
//! il2cpp itself out of the Rust code: nothing here talks to the game at
//! compile time. Instead, [`CustomType`] derives and [`merge_impl`] method
//! declarations collect type schemas into link-time registries
//! ([`registry`]), and a small emit binary (see [`emit_manifest_main`])
//! serializes them into a `merge_types.json` manifest **at build time**.
//! Merge loads that manifest before il2cpp initializes and builds the
//! types through its C++ API.
//!
//! ```ignore
//! use merge_rs::{CustomType, merge_impl};
//!
//! #[derive(CustomType)]
//! #[merge(assembly = "MyMod", namespace = "MyMod", parent = "System.Object")]
//! struct MyComponent {
//!     amount: i32,
//!     #[merge(type = "System.String")]
//!     label: (),
//! }
//!
//! #[merge_impl]
//! impl MyComponent {
//!     #[merge_method(flags = 0x6 | 0x80, overrides = "System.Object::ToString")]
//!     fn GetAmount(&self) -> i32 { 0 }
//! }
//! ```
//!
//! What cannot live in a static manifest - referencing types other systems
//! created (C++ custom-types, other mods, the game) and fully dynamic
//! declarations - goes through the runtime [`ffi`] module, an opt-in behind
//! the `ffi` cargo feature (Android targets only). It declares the
//! merge-capi functions directly (bindgen-generated); the `DT_NEEDED
//! libmerge.so` on the mod resolves against the instance scotland2 loads
//! first as a declared qmod dependency. The manifest flow above needs none
//! of that.

#[cfg(all(target_os = "android", feature = "ffi"))]
pub mod ffi;
pub mod manifest;
pub mod registry;
pub mod schema;

pub use linkme;

pub use merge_rs_macros::{CustomType, merge_impl};

#[cfg(all(target_os = "android", feature = "ffi"))]
pub use ffi::{ExistingType, NewType, types};
pub use manifest::{assembly_names, manifest_json, manifests, write_manifests};
pub use registry::{METHODS, TYPES};
pub use schema::{
    FieldSchema, MethodRegistration, MethodSchema, OverrideRef, ParameterSchema, TypeRef,
    TypeSchema,
};

/// Implemented by every `#[derive(CustomType)]` type: the identity the
/// [`merge_impl`] blocks use to attach methods to the right manifest entry.
///
/// The derive emits this; you normally never write it by hand.
pub trait MergeNamed {
    /// The manifest namespace the type is declared in.
    const NAMESPACE: &'static str;
    /// The manifest type name.
    const NAME: &'static str;
}

/// Writes the manifests for every type registered into this binary.
///
/// clap CLI: `merge_manifest [OUT] [CODE_FILE]`, where `OUT` defaults to
/// `merge_types.json` (a file when a single assembly is registered, a
/// directory otherwise) and `CODE_FILE` is the optional `.so` Merge resolves
/// method symbols from.
///
/// The registry lives in the *executable*: a lib crate linked as an rlib
/// contributes its `#[derive(CustomType)]` registrations only if the linker
/// keeps them, which it is free not to do. So point the macro at the
/// declaring lib's source and it is compiled into the emit binary directly
/// (the usual layout):
///
/// ```ignore
/// // src/bin/merge_manifest.rs
/// merge_rs::emit_manifest_main!(#[path = "../lib.rs"] mymod_lib);
/// ```
///
/// The bare `emit_manifest_main!()` form works when this binary already
/// references the declaring crate's types itself.
#[macro_export]
macro_rules! emit_manifest_main {
    ( $(#[path = $lib_path:expr] $lib_mod:ident),+ $(,)? ) => {
        $(
            // Compile the declaring crate's source *into this binary*: a
            // lib linked as an rlib contributes nothing until something
            // references it, and the linker may drop registration objects
            // even then - so the registrations are built directly into the
            // emit binary, which is the only bulletproof way to see every
            // #[derive(CustomType)].
            #[allow(dead_code, non_snake_case, clippy::all)]
            #[path = $lib_path]
            mod $lib_mod;
        )+

        $crate::emit_manifest_main!();
    };
    () => {
        fn main() {
            /// Emit merge_types.json manifests for the Merge qmod.
            #[derive(::clap::Parser)]
            #[command(version, about)]
            struct Args {
                /// Output path: the manifest file with one registered
                /// assembly, otherwise the output directory receiving one
                /// `merge_types.<assembly>.json` per assembly.
                #[arg(default_value = "merge_types.json")]
                out: ::std::path::PathBuf,

                /// Optional shared library the manifest's method symbols are
                /// dlsym'd from by Merge (`codeFile`), e.g. `libmymod.so`.
                code_file: Option<::std::path::PathBuf>,
            }
            let args = <Args as ::clap::Parser>::parse();
            // Touch the registries from *this* binary: the __start/__stop
            // section references make the linker scan every archive for the
            // linkme sections, pulling each crate's registration objects in
            // even when nothing else references them (an rlib member nothing
            // references is otherwise never linked, and its registrations
            // would silently vanish).
            ::std::hint::black_box(&*$crate::TYPES);
            ::std::hint::black_box(&*$crate::METHODS);
            let code_file = args
                .code_file
                .as_ref()
                .and_then(|p| p.to_str())
                .map(::std::string::ToString::to_string);
            let count = $crate::write_manifests(&args.out, code_file.as_deref())
                .unwrap_or_else(|e| panic!("merge-rs: writing {:?} failed: {e}", args.out));
            println!("merge-rs: wrote {count} types to {}", args.out.display());
        }
    };
}

/// Instantiates the safe wrapper layer for the Merge C ABI on top of a
/// bindgen bindings module generated from `merge-capi.h`.
///
/// merge-rs's own [`ffi`] module uses this on bindings generated by the
/// `merge-rs-build` crate during merge-rs's build. Consumer mods (like
/// SongCore) that run `merge_rs_build::setup` in **their own** `build.rs`
/// apply it to their generated module instead:
///
/// ```ignore
/// mod merge_bindings {
///     #![allow(dead_code, non_camel_case_types, non_snake_case, non_upper_case_globals)]
///     include!(env!("MERGE_BINDINGS"));
/// }
/// merge_rs::merge_capi_wrappers!(merge_bindings);
/// // now: merge_bindings::ExistingType::find(..), create_types(..), ...
/// ```
#[macro_export]
macro_rules! merge_capi_wrappers {
    ($bindings:ident) => {
        // Declare the ABI through `#[link]` and call these declarations:
        // rustc replays `#[link]` native libraries into the final
        // cdylib/binary link of any dependent crate, guaranteeing the
        // `DT_NEEDED libmerge.so` entry (build-script link flags only reach
        // the emitting crate's own link; the build script still supplies
        // the `-L native=` search path, which does propagate).
        #[link(name = "merge", kind = "dylib")]
        unsafe extern "C" {
            fn merge_initialize();
            fn merge_find_type_definition_index(
                namespaze: *mut ::std::os::raw::c_char,
                name: *mut ::std::os::raw::c_char,
            ) -> ::std::os::raw::c_int;
            fn merge_get_type_definition(
                idx: ::std::os::raw::c_int,
            ) -> *mut $bindings::Il2CppTypeDefinition;
            fn merge_find_method_definition_index(
                type_idx: ::std::os::raw::c_int,
                name: *mut ::std::os::raw::c_char,
                param_count: u16,
            ) -> ::std::os::raw::c_int;
            fn merge_create_sz_array_type(element: ::std::os::raw::c_int) -> ::std::os::raw::c_int;
            fn merge_create_pointer_type(type_: ::std::os::raw::c_int) -> ::std::os::raw::c_int;
            fn merge_create_assembly(name: *mut ::std::os::raw::c_char) -> ::std::os::raw::c_int;
            fn merge_create_image(
                assembly: ::std::os::raw::c_int,
                name: *mut ::std::os::raw::c_char,
            ) -> ::std::os::raw::c_int;
            fn merge_create_types(
                image: ::std::os::raw::c_int,
                types: *mut $bindings::MergeTypeDefinition,
                types_count: ::std::os::raw::c_int,
            ) -> ::std::os::raw::c_int;
            fn merge_offset_size(type_: ::std::os::raw::c_int, size_offset: ::std::os::raw::c_int);
            fn merge_set_method_overrides(
                type_: ::std::os::raw::c_int,
                overriding_count: u32,
                overriding: *mut ::std::os::raw::c_int,
                virtual_methods: *mut ::std::os::raw::c_int,
            );
        }

        pub use self::$bindings::{
            AssemblyIndex, FieldIndex, Il2CppTypeDefinition, Il2CppTypeEnum, ImageIndex,
            MergeTypeDefinition, MethodIndex, PropertyIndex, TypeDefinitionIndex, TypeIndex,
        };

        /// Named `Il2CppTypeEnum` values for [`NewType::type_enum`].
        /// Interfaces are `CLASS`/`VALUETYPE` with the interface attribute
        /// bit; the manifest's `typeEnum: "interface"` is handled by Merge.
        pub mod types {
            use super::$bindings::Il2CppTypeEnum as E;
            pub const VOID: E = E::IL2CPP_TYPE_VOID;
            pub const BOOLEAN: E = E::IL2CPP_TYPE_BOOLEAN;
            pub const CHAR: E = E::IL2CPP_TYPE_CHAR;
            pub const I1: E = E::IL2CPP_TYPE_I1;
            pub const U1: E = E::IL2CPP_TYPE_U1;
            pub const I2: E = E::IL2CPP_TYPE_I2;
            pub const U2: E = E::IL2CPP_TYPE_U2;
            pub const I4: E = E::IL2CPP_TYPE_I4;
            pub const U4: E = E::IL2CPP_TYPE_U4;
            pub const I8: E = E::IL2CPP_TYPE_I8;
            pub const U8: E = E::IL2CPP_TYPE_U8;
            pub const R4: E = E::IL2CPP_TYPE_R4;
            pub const R8: E = E::IL2CPP_TYPE_R8;
            pub const STRING: E = E::IL2CPP_TYPE_STRING;
            pub const PTR: E = E::IL2CPP_TYPE_PTR;
            pub const BYREF: E = E::IL2CPP_TYPE_BYREF;
            pub const VALUETYPE: E = E::IL2CPP_TYPE_VALUETYPE;
            pub const CLASS: E = E::IL2CPP_TYPE_CLASS;
            pub const VAR: E = E::IL2CPP_TYPE_VAR;
            pub const ARRAY: E = E::IL2CPP_TYPE_ARRAY;
            pub const GENERICINST: E = E::IL2CPP_TYPE_GENERICINST;
            pub const I: E = E::IL2CPP_TYPE_I;
            pub const U: E = E::IL2CPP_TYPE_U;
            pub const FNPTR: E = E::IL2CPP_TYPE_FNPTR;
            pub const OBJECT: E = E::IL2CPP_TYPE_OBJECT;
            pub const SZARRAY: E = E::IL2CPP_TYPE_SZARRAY;
            pub const MVAR: E = E::IL2CPP_TYPE_MVAR;
        }

        /// `Merge::API::Initialize`; idempotent, call before anything else
        /// here.
        ///
        /// # Safety
        /// Must run in the game process, after Merge's own mod setup.
        pub unsafe fn initialize() {
            // SAFETY: C ABI, no arguments, documented idempotent.
            unsafe { merge_initialize() }
        }

        /// `Merge::API::FindTypeDefinitionIndex`: the metadata definition
        /// index of an existing type, or a negative value when not found.
        ///
        /// # Safety
        /// Metadata must be initialized ([`initialize`]).
        pub unsafe fn find_type_definition_index(
            namespace: &str,
            name: &str,
        ) -> TypeDefinitionIndex {
            let namespace = $crate::__merge_cstring(namespace);
            let name = $crate::__merge_cstring(name);
            // SAFETY: C ABI; the merge-capi.h signatures take `char *`
            // (non-const) but do not write through them; strings outlive the
            // call.
            unsafe {
                merge_find_type_definition_index(
                    namespace.as_ptr() as *mut _,
                    name.as_ptr() as *mut _,
                )
            }
        }

        /// The live metadata definition at `index`, or `None` for an invalid
        /// index.
        ///
        /// # Safety
        /// Metadata must be initialized; the reference is only stable while
        /// no further metadata mutation happens (Merge's added types are
        /// append-only, so existing entries do not move).
        pub unsafe fn get_type_definition(
            index: TypeDefinitionIndex,
        ) -> Option<&'static Il2CppTypeDefinition> {
            // SAFETY: C ABI; null result checked.
            let def = unsafe { merge_get_type_definition(index) };
            unsafe { def.as_ref() }
        }

        /// `Merge::API::FindMethodDefinitionIndex`: a method on an existing
        /// type definition by name and parameter count, or a negative value.
        ///
        /// # Safety
        /// Metadata must be initialized.
        pub unsafe fn find_method_definition_index(
            type_definition_index: TypeDefinitionIndex,
            name: &str,
            parameter_count: u16,
        ) -> MethodIndex {
            let name = $crate::__merge_cstring(name);
            // SAFETY: C ABI, valid string outliving the call.
            unsafe {
                merge_find_method_definition_index(
                    type_definition_index,
                    name.as_ptr() as *mut _,
                    parameter_count,
                )
            }
        }

        /// `Merge::API::CreateSZArrayType`.
        ///
        /// # Safety
        /// Metadata must be initialized; `element` must be a valid
        /// `TypeIndex`.
        pub unsafe fn create_sz_array_type(element: TypeIndex) -> TypeIndex {
            // SAFETY: C ABI; element index validity is the caller's
            // contract.
            unsafe { merge_create_sz_array_type(element) }
        }

        /// `Merge::API::CreatePointerType`.
        ///
        /// # Safety
        /// Metadata must be initialized; `pointee` must be a valid
        /// `TypeIndex`.
        pub unsafe fn create_pointer_type(pointee: TypeIndex) -> TypeIndex {
            // SAFETY: C ABI; element index validity is the caller's
            // contract.
            unsafe { merge_create_pointer_type(pointee) }
        }

        /// `Merge::API::CreateAssembly`.
        ///
        /// # Safety
        /// Metadata must be initialized, and no other thread may mutate
        /// metadata.
        pub unsafe fn create_assembly(name: &str) -> AssemblyIndex {
            let name = $crate::__merge_cstring(name);
            // SAFETY: C ABI; string outlives the call.
            unsafe { merge_create_assembly(name.as_ptr() as *mut _) }
        }

        /// `Merge::API::CreateImage`.
        ///
        /// # Safety
        /// See [`create_assembly`]; `assembly` must be valid.
        pub unsafe fn create_image(assembly: AssemblyIndex, name: &str) -> ImageIndex {
            let name = $crate::__merge_cstring(name);
            // SAFETY: C ABI; string outlives the call.
            unsafe { merge_create_image(assembly, name.as_ptr() as *mut _) }
        }

        /// A runtime type declaration for [`create_types`].
        #[derive(Clone, Copy, Debug)]
        pub struct NewType<'a> {
            pub namespace: &'a str,
            pub name: &'a str,
            /// Metadata `TypeIndex` of the parent; use
            /// [`ExistingType::byval_type_index`] to reference an existing
            /// type, or -1 for none.
            pub parent: TypeIndex,
            /// Interfaces as metadata `TypeIndex` values.
            pub interfaces: &'a [TypeIndex],
            /// TypeAttributes (low 16 bits, as the C ABI takes).
            pub attrs: u16,
            /// One of the values in the [`types`] module.
            pub type_enum: Il2CppTypeEnum,
            pub value_type: bool,
        }

        /// `Merge::API::CreateTypes`: declares types at runtime through the
        /// Merge C ABI (the fully dynamic path; prefer the build-time
        /// manifest when the shape is static). Returns the first new
        /// `TypeDefinitionIndex`.
        ///
        /// # Safety
        /// Call after [`initialize`], in the game process, with no
        /// concurrent metadata mutation. Parent/interface indices must be
        /// valid.
        pub unsafe fn create_types(image: ImageIndex, decls: &[NewType]) -> TypeDefinitionIndex {
            // CStrings must outlive the C call: collect first, then build
            // the raw array pointing into them.
            let names: Vec<(::std::ffi::CString, ::std::ffi::CString)> = decls
                .iter()
                .map(|t| {
                    (
                        $crate::__merge_cstring(t.namespace),
                        $crate::__merge_cstring(t.name),
                    )
                })
                .collect();
            let raw: Vec<MergeTypeDefinition> = names
                .iter()
                .zip(decls)
                .map(|((ns, name), t)| MergeTypeDefinition {
                    namespaze: ns.as_ptr() as *mut _,
                    name: name.as_ptr() as *mut _,
                    parent: t.parent,
                    attrs: t.attrs,
                    typeEnum: t.type_enum,
                    valueType: t.value_type,
                    interfaces: t.interfaces.as_ptr() as *mut _,
                    interfacesCount: t.interfaces.len() as i32,
                })
                .collect();
            // SAFETY: C ABI; `raw` and the CStrings it points into outlive
            // the call.
            unsafe { merge_create_types(image, raw.as_ptr() as *mut _, raw.len() as i32) }
        }

        /// `Merge::API::OffsetSize`: grow the instance size of a definition,
        /// e.g. for native-only fields appended after the managed layout.
        ///
        /// # Safety
        /// See [`create_types`].
        pub unsafe fn offset_size(type_definition_index: TypeDefinitionIndex, size_offset: i32) {
            // SAFETY: C ABI, plain integers.
            unsafe { merge_offset_size(type_definition_index, size_offset) }
        }

        /// `Merge::API::SetMethodOverrides`: map overriding method indices
        /// onto the virtual methods they override (parallel arrays).
        ///
        /// # Safety
        /// See [`create_types`]; all indices must be valid and parallel.
        pub unsafe fn set_method_overrides(
            type_definition_index: TypeDefinitionIndex,
            overriding: &[MethodIndex],
            virtual_methods: &[MethodIndex],
        ) {
            assert_eq!(overriding.len(), virtual_methods.len());
            // SAFETY: C ABI; equal-length slices, plain integers.
            unsafe {
                merge_set_method_overrides(
                    type_definition_index,
                    overriding.len() as u32,
                    overriding.as_ptr() as *mut _,
                    virtual_methods.as_ptr() as *mut _,
                )
            }
        }

        /// A type that exists in the metadata at runtime without this crate
        /// having declared it: a C++ `custom-types` class, a type merged by
        /// another mod, or a game class.
        #[derive(Clone, Copy, Debug)]
        pub struct ExistingType {
            /// The metadata `TypeDefinitionIndex`.
            pub definition_index: TypeDefinitionIndex,
            /// The metadata `TypeIndex` of the by-value type: what Merge
            /// wants for parents, interfaces and field types.
            pub byval_type_index: TypeIndex,
        }

        impl ExistingType {
            /// Looks the type up through Merge's metadata view.
            ///
            /// # Safety
            /// Metadata must be initialized ([`initialize`]).
            pub unsafe fn find(namespace: &str, name: &str) -> Option<Self> {
                let definition_index = unsafe { find_type_definition_index(namespace, name) };
                if definition_index < 0 {
                    return None;
                }
                let def = unsafe { get_type_definition(definition_index)? };
                Some(Self {
                    definition_index,
                    byval_type_index: def.byvalTypeIndex,
                })
            }

            /// A method on this type, by name and parameter count.
            ///
            /// # Safety
            /// See [`find`].
            pub unsafe fn find_method(&self, name: &str, parameter_count: u16) -> MethodIndex {
                // SAFETY: forwarded contract.
                unsafe {
                    find_method_definition_index(self.definition_index, name, parameter_count)
                }
            }
        }
    };
}

/// Internal: NUL-terminated helper for the C ABI. Not API; used by
/// [`merge_capi_wrappers!`].
#[doc(hidden)]
pub fn __merge_cstring(s: &str) -> std::ffi::CString {
    std::ffi::CString::new(s).unwrap_or_default()
}
