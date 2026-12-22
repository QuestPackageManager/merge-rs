# merge_type! diagnostics → fixes

Match the error text, then apply the fix. Errors from `build.rs` come with
`file:line:col` from `mergegen`. They are the same parser errors as the macro's.

| Error contains | Cause | Fix |
| --- | --- | --- |
| `does not match this type's libil2cpp::Type NAMESPACE/CLASS_NAME` (E0080) | The path translates to a different metadata name than the binding reports (e.g. `Il2CppReflectionType` is really `System.RuntimeType`). | Point at the binding of the real type, or set `#[merge(type = "Ns.Real")]` on that field or param. |
| unresolved import / `cannot find type` on a `bs_cordl::...` path | The bs-cordl feature is off. | Add `"Ns+Type"` (parent, or methods called) or `"cordl_class_Ns+Type"` (struct only). |
| `declares implements = [..], but no trait impl ... block for X` | Interface without implementation. | Add `trait impl crate::traits::X for Ty { .. }` with the interface's methods, or drop the interface. |
| `trait impl X for Ty overrides methods of X, but Ty declares it neither as the parent ... nor in implements` | Trait name does not match the parent or an interface. | Rename the local trait to the C# type name. For a grandparent's virtual, use an `export impl` with `#[merge(overrides = "Ns.Declaring::Method")] virtual fn`. |
| `merge_type! takes the struct, export impl, and trait impl blocks only` | Helper fn, const or plain impl inside the macro. | Move it below the macro. |
| `merge_type! impls must target the declared struct by plain name` | `impl super::Ty` or a generic. | Write `export impl Ty`. |
| `trait impl takes impl TraitPath for TheStruct` | Malformed trait block. | `trait impl path::Trait for Ty { .. }` |
| `exported methods cannot be unsafe, async, or variadic` | — | Make the method safe. Put `unsafe { }` inside the body. |
| `exported methods cannot be generic` | — | One concrete method per instantiation, or a non-exported generic helper. |
| `virtual/new and static are mutually exclusive` | `virtual fn` without a receiver. | Add `&self`/`&mut self`, or drop `virtual`. |
| `static` and the method's receiver disagree | `flags = ...` or `static` contradicts the receiver. | Let the receiver decide. Drop `static` from the flags. |
| `unknown method flag` / `unknown type flag` | Typo or unsupported word. | Use a listed word or a raw int literal. |
| `generic types need an explicit type string` | Generic that is not `Gc<T>`/`Name_N<..>`. | `#[merge(type = "...")]` (field) or `#[merge(ty = "...")]` (param). |
| `a field cannot be a managed ref` | A `ByRef<T>` field. | Store the value, or a raw pointer. |
| `attribute values are literals, ...` | A const or an enum member as a value. | Its number: `1`, or `1 as Path::To::Enum` for an `object` parameter. |
| `` `X` has a `property:` attribute, but it is no accessor`` | The method is not `get_X() -> T` / `set_X(T)`, or the two types differ. | Fix the signature, or drop `property:`. |
| In game: `Attribute Ns.X has no constructor for the N given arguments` | Wrong arguments, or optional ones left out. | Give all of them, in order, with the C# types. |
| `type path is only a bindings-crate prefix` | Path like `bs_cordl::Foo` where `Foo` is only a module. | Write the full type path. |
| `tuple-struct fields need #[merge(name = "...")]` | Unnamed field. | Use named fields. |
| `declare the parent/interfaces either in the : clause or with parent = / implements =` | Both forms used. | Keep the `:` clause. |
| `merge takes at most two positional options` | Extra positional string. | `#[merge("Assembly", "Namespace", name = "...")]` |
| `il2cpp field after native field` | A managed field follows a `#[merge(native)]` one. | Move native fields to the end. |
| `native fields need the parent as a binding path` | String parent. Its size is unknown. | Use the bs-cordl path for the parent. |
| `native fields need a reference type` | `#[merge(native)]` on a `struct` (value type). | Make it a `class`, or drop the native field. |
| `native fields need a named-field struct` | Tuple struct. | Use named fields. |
| `X gets its Finalize from the macro` | A hand-written `Finalize` on a type with native fields or a `Drop` impl. | Move the body to `impl Drop for X`, outside the block. |
| `a type with native fields or a Drop impl cannot take self by value` | An exported method with a `self` receiver. | `&self` or `&mut self` |
| `X or its parent implements Drop, but the build script gave X no finalizer` | The build script did not see the impl: no `emit_manifests` in build.rs, an impl written by a macro, or a parent from another crate. | Write `impl Drop for X` (it may be empty) directly in a file under `src`. |
| `Drop on a value type never runs` | `Drop` on a `struct`. | Make it a `class`. |
| `unknown field flag` | A bare word other than `native`. | `#[merge(native)]` |
| `integer literal out of range` / `unsupported binary operator` / named const in flags | The build script evaluates literals only. | Use literal ints joined with `\|`. |

## Runtime (Merge log, `adb logcat | grep -i merge`)

| Log line | Cause | Fix |
| --- | --- | --- |
| `override base Ns.T not found` | `overrides` names a type absent from metadata. | Fix the namespace or type. Nested types and other mods' types must exist before Merge runs. |
| `base method M on Ns.T not found with N parameters` | M is declared on an ancestor of T, or the arity differs. | Name the **declaring** type in `overrides`. Match the parameter count, receiver excluded. |
| `bad overrides reference` | Missing `::`. | `"Ns.Type::Method"` |
| `needs size symbol __merge_T__native_size, which the codeFile does not export` (abort) | The `.so` is stale or `codeFile` is wrong. | Rebuild and ship the `.so` together with the manifest. Check `codeFile` in `build.rs`. |
| Crash calling a method on the custom type | Missing `__merge_*` export, or an empty vtable slot from one of the errors above. | `llvm-nm -D` the `.so`. Fix the logged override errors. |
