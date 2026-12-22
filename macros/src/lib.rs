//! Procedural macros for [merge-rs](https://github.com/QuestPackageManager/merge-rs).
//!
//! The manifest itself is produced at build time by
//! [`mergegen`](https://docs.rs/mergegen)'s `emit_manifests`, which parses
//! your `merge_type!` blocks directly (through `mergegen`, the same parser
//! this macro expands from), so the macro contributes no registration data
//! at runtime or link time.
//! Its job is the compile-time half of the same block:
//!
//! * validate every attribute and signature (errors carry real spans);
//! * emit the struct and impls, plus the `MERGE_NAMESPACE`/`MERGE_NAME` consts,
//!   `merge_class()` and a `libil2cpp::Type` impl;
//! * generate a `#[unsafe(no_mangle)] extern "C"` shim per exported
//!   method, under the symbol the build-script manifest records;
//! * existence-check every binding path the attributes reference.

use proc_macro::TokenStream;
use syn::parse_macro_input;

/// Declare an il2cpp type in the Merge manifest, with its exported
/// methods, in one block:
///
/// ```ignore
/// merge_type! {
///     // `: Parent, Interface, ...` names the parent and interfaces on
///     // the declaration (`Zenject::Context` is abstract, has real
///     // virtuals); the type also derefs to its parent, like cordl.
///     #[merge("MyMod", "MyNamespace", sealed)] // TypeAttributes (optional)
///     pub class Foo : bs_cordl::Zenject::Context, bs_cordl::System::IDisposable {                          // `class` = reference type (`struct` = value type)
///         x: i32,                              // inferred: int32
///         y: Gc<bs_cordl::UnityEngine::Transform>, // Gc unwrapped, roots stripped
///         #[merge(type = "System.String")]     // explicit manifest ref
///         label: *const core::ffi::c_void,
///     }
///
///     export impl Foo {
///         fn Awake(&self) { .. }               // message receiver: plain export
///         fn Make(count: i32) -> Foo { .. }    // no receiver => C# static
///     }
///
///     // Thin local traits named like the metadata types (bindings crates
///     // do not generate traits): the name links the block to the parent.
///     trait impl crate::traits::Context for Foo {
///         fn InstallInstallers(&mut self) { .. } // exported; overrides the parent's real virtual
///     }
///
///     trait impl crate::traits::IDisposable for Foo {
///         fn Dispose(&self) { .. }             // every `implements` entry requires such a block
///     }
/// }
///
/// impl Foo {
///     fn helper(&self) { .. } // plain Rust: never exported, never in the manifest
/// }
/// ```
///
/// Container options (`#[merge(...)]` on the struct): the positional
/// sugar `("Assembly", "Namespace")`, plus `assembly` (default: the
/// crate name, `-` -> `_`), `namespace`,
/// `name`, `parent` / `inherits` (type-ref string or binding path),
/// The `: Parent, Iface, ...` clause is sugar for (and conflicts with)
/// `parent` / `implements`; a path-form parent additionally emits cordl's
/// parent chain (`Deref`/`DerefMut`/`AsRef`/`AsMut` to the parent type).
/// Container options also cover `interfaces` / `implements` (array; each
/// interface requires a matching
/// `trait impl` block), `attributes` (TypeAttributes - flag words like
/// `sealed, serializable` or integers; default public + layout for the
/// declared kind), `type_enum` (`class`/`valuetype`/...) and `value_type`
/// (the `class`/`struct` keyword already picks these), `size_offset`,
/// `runtime_namespace` (a function path that `merge_class()` calls for the
/// namespace to find the class in; the manifest is unaffected).
///
/// Field options (`#[merge(...)]` on each field): `type` / `ty` (manifest
/// ref or binding path; inferred from the Rust type when omitted), `name`,
/// `attributes` (FieldAttributes: `private | initonly` or integers; default
/// public).
///
/// Method options: signature flag words `virtual fn` (fill a base vtable
/// slot) and `new fn` (claim a fresh one), in any order and around `pub` -
/// spelling `#[merge(virtual)]` / `#[merge(newslot)]`; `#[merge(...)]` takes `name`
/// (default the Rust fn name), flag words (`virtual`, `final`, `newslot`,
/// ... ORed onto the defaults: public | hidebysig | static-from-receiver;
/// `trait impl` methods are always virtual, plus final | newslot for
/// interfaces), `flags` (raw replacement: `virtual | newslot`, or an integer),
/// `iflags`, `symbol` (default `__merge_<Type>_<name>`, the generated
/// shim), `overrides = "Ns.Base.Type::MethodName"` (implied for `trait
/// impl` methods, which must target the parent or a declared interface).
/// Per-parameter `#[merge(ty = "...")]` overrides the manifest type of one
/// parameter.
///
/// Every binding path (`inherits = bs_cordl::Ns::Type`, `implements =
/// [...]`, field `type = Ns::Type`, parameter `ty = ...`) is
/// existence-checked in this crate - typos and disabled cordl namespace
/// features are compile errors - while the manifest emitter reads them
/// from source text alone and never needs the bindings.
///
/// Numeric values must be literal expressions (`16`, `0x6 | 0x80`): the
/// build script parses source without type information, so const paths are
/// rejected in both the macro and the emitter.
#[proc_macro]
pub fn merge_type(input: TokenStream) -> TokenStream {
    let def = parse_macro_input!(input as mergegen::merge_type::Def);
    // Which types the manifest gives a finalizer, from the build script.
    let finalized = std::env::var(mergegen::scan::FINALIZED_ENV)
        .is_ok_and(|list| list.split(',').any(|ty| def.item.ident == ty));
    mergegen::merge_type::expand(&def, finalized).into()
}
