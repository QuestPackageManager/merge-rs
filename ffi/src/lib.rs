//! Runtime access to the [Merge](https://github.com/Fernthedev/Merge) C ABI
//! (`libmerge.so`) for [merge-rs](https://github.com/QuestPackageManager/merge-rs)
//! mods: the safe wrapper layer over bindgen-generated `merge-capi.h`
//! bindings, with the raw declarations exported from the `ffi` module as an escape
//! hatch. The crate owns the whole generation pipeline (qpm2 externs,
//! bindgen of the capi header) privately in its
//! own build script - just depend on the crate and use the wrappers.
//!
//! This is the half of merge-rs that *cannot* be static. The build-time
//! manifest flow (`merge_type!` declarations -> `build.rs` ->
//! `merge_types.json`) pulls in no clang, no qpm2, and no Merge library;
//! this crate is only for what a static manifest cannot express:
//!
//! * **Referencing types defined elsewhere at runtime** - types created by
//!   C++ `custom-types`, by other Merge mods, or by the game itself - to
//!   read their definitions or use them as parents/interfaces for further
//!   runtime declarations (`ExistingType`).
//! * **Fully dynamic declarations**, where the shape of the type is not
//!   known until the mod runs (`create_types`, `create_assembly`, ...).
//!
//! Linking: like scotland2_rs (`feature = "link"`) and flamingo_rs, the
//! build script adds the restored `extern/libs` search path and
//! `-lmerge`, so the consumer's cdylib carries a `DT_NEEDED libmerge.so`
//! that resolves against the instance scotland2 has already dlopened -
//! Merge just has to be a declared qmod dependency so scotland2 loads it
//! first. No dlopen from Rust. The build therefore needs the restored
//! extern tree, which is also where the bindgen headers come from.
//!
//! Everything here is only meaningful after Merge has initialized its
//! metadata builder, i.e. from your mod's `load`/`late_load` stage, never
//! `setup`.
//!
//! ```
//! // The module only exists on Android targets, so keep the example in a
//! // target-gated module; doctests compile for the host.
//! #[cfg(feature = "ffi")]
//! mod example {
//!     use merge_rs_ffi::{
//!         create_assembly, create_image, create_types, initialize, types, ExistingType, NewType,
//!     };
//!
//!     pub fn declare_derived_type() {
//!         unsafe { initialize() };
//!         let custom = unsafe { ExistingType::find("GlobalNamespace", "CppDefinedType") }
//!             .expect("a C++ custom-types class");
//!         // custom.byval_type_index: usable as a parent/interface.
//!         let image = unsafe { create_image(create_assembly("MyMod"), "MyMod.dll") };
//!         let _idx = unsafe {
//!             create_types(
//!                 image,
//!                 &[NewType {
//!                     namespace: "MyMod",
//!                     name: "DerivedFromCpp",
//!                     parent: custom.byval_type_index,
//!                     interfaces: &[],
//!                     attrs: 0x101,
//!                     type_enum: types::CLASS,
//!                     value_type: false,
//!                 }],
//!             )
//!         };
//!     }
//! }
//! ```

/// The raw `bindgen`-generated Merge C ABI declarations, exported as an
/// escape hatch (like `flamingo_rs`'s `flamingo_c_api` or `scotland2_rs`'s
/// `scotland2_raw`); ordinary use goes through the safe wrappers at the
/// crate root.
#[cfg(feature = "ffi")]
#[allow(
    dead_code,
    non_camel_case_types,
    non_snake_case,
    non_upper_case_globals,
    clippy::all
)]
pub mod ffi {
    include!(concat!(env!("OUT_DIR"), "/merge_bindings.rs"));
}

/// The safe wrapper layer, plain module code over the exported `ffi`
/// bindings; re-exported at the crate root, where the documented API lives.
#[cfg(feature = "ffi")]
mod wrappers {

    // The link itself is the build script's (`rustc-link-lib=dylib=merge`
    // against the restored extern tree, scotland2_rs style); these
    // declarations resolve against the `libmerge.so` that entry pins,
    // which scotland2 has already dlopened as a qmod dependency.
    unsafe extern "C" {
        fn merge_initialize();
        fn merge_find_type_definition_index(
            namespaze: *mut ::std::os::raw::c_char,
            name: *mut ::std::os::raw::c_char,
        ) -> ::std::os::raw::c_int;
        fn merge_get_type_definition(
            idx: ::std::os::raw::c_int,
        ) -> *mut crate::ffi::Il2CppTypeDefinition;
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
            types: *mut crate::ffi::MergeTypeDefinition,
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

    pub use crate::ffi::{
        AssemblyIndex, FieldIndex, Il2CppTypeDefinition, Il2CppTypeEnum, ImageIndex,
        MergeTypeDefinition, MethodIndex, PropertyIndex, TypeDefinitionIndex, TypeIndex,
    };

    /// Named `Il2CppTypeEnum` values for [`NewType::type_enum`].
    /// Interfaces are `CLASS`/`VALUETYPE` with the interface attribute
    /// bit; the manifest's `typeEnum: "interface"` is handled by Merge.
    pub mod types {
        use crate::ffi::Il2CppTypeEnum as E;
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
    pub unsafe fn find_type_definition_index(namespace: &str, name: &str) -> TypeDefinitionIndex {
        let namespace = cstring(namespace);
        let name = cstring(name);
        // SAFETY: C ABI; the merge-capi.h signatures take `char *`
        // (non-const) but do not write through them; strings outlive the
        // call.
        unsafe {
            merge_find_type_definition_index(namespace.as_ptr() as *mut _, name.as_ptr() as *mut _)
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
        let name = cstring(name);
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
        let name = cstring(name);
        // SAFETY: C ABI; string outlives the call.
        unsafe { merge_create_assembly(name.as_ptr() as *mut _) }
    }

    /// `Merge::API::CreateImage`.
    ///
    /// # Safety
    /// See [`create_assembly`]; `assembly` must be valid.
    pub unsafe fn create_image(assembly: AssemblyIndex, name: &str) -> ImageIndex {
        let name = cstring(name);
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
            .map(|t| (cstring(t.namespace), cstring(t.name)))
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
            unsafe { find_method_definition_index(self.definition_index, name, parameter_count) }
        }
    }

    /// NUL-terminated helper for the C ABI.
    fn cstring(s: &str) -> std::ffi::CString {
        std::ffi::CString::new(s).unwrap_or_default()
    }
}

#[cfg(feature = "ffi")]
pub use wrappers::*;
