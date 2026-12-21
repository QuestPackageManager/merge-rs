//! The type schema: a const-friendly description of types, fields and
//! methods that the derive macros emit and [`crate::manifest`] serializes
//! into a `merge_types.json` manifest.
//!
//! Everything here is built from `&'static` data and const constructors so
//! the macros can materialize whole schemas in `static` initializers
//! (collected through the [`crate::registry`] distributed slices) with no
//! runtime registration code and no il2cpp in sight.
//!
//! The manifest format is defined by the Merge fork:
//! <https://github.com/Fernthedev/Merge/blob/dev/qpm2/shared/merge-types.schema.json>

/// A compile-time reference to a type in the manifest's type-reference
/// grammar: `"Ns.Name"`, a primitive shorthand, `"T[]"`, or `"T*"`.
///
/// Constructed with const functions so it can appear in `static`
/// initializers:
///
/// ```
/// use merge_rs::TypeRef;
/// const INT: TypeRef = TypeRef::named("int32");
/// const OBJ: TypeRef = TypeRef::class("System", "Object");
/// static INTS: &TypeRef = &TypeRef::array(&TypeRef::named("int32"));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypeRef {
    /// Used verbatim: a full `"Ns.Name"`, a bare global-namespace name, or a
    /// primitive shorthand (`void`, `bool`, `int32`, `float`, ...).
    Named(&'static str),
    /// Namespace and class name, serialized as `"Ns.Name"`. An empty
    /// namespace serializes as the bare name.
    Class {
        namespace: &'static str,
        name: &'static str,
    },
    /// `T[]`, a single dimensional array of the pointee.
    Array(&'static TypeRef),
    /// `T*`, a pointer to the pointee.
    Pointer(&'static TypeRef),
}

impl TypeRef {
    pub const fn named(name: &'static str) -> Self {
        Self::Named(name)
    }

    pub const fn class(namespace: &'static str, name: &'static str) -> Self {
        Self::Class { namespace, name }
    }

    pub const fn array(element: &'static TypeRef) -> Self {
        Self::Array(element)
    }

    pub const fn pointer(element: &'static TypeRef) -> Self {
        Self::Pointer(element)
    }

    /// Appends the manifest string form (unquoted) of this reference.
    pub fn write_str(&self, out: &mut String) {
        match self {
            Self::Named(name) => out.push_str(name),
            Self::Class { namespace, name } => {
                if !namespace.is_empty() {
                    out.push_str(namespace);
                    out.push('.');
                }
                out.push_str(name);
            }
            Self::Array(element) => {
                element.write_str(out);
                out.push_str("[]");
            }
            Self::Pointer(element) => {
                element.write_str(out);
                out.push('*');
            }
        }
    }

    /// The manifest string form, e.g. `"UnityEngine.Transform[]"`.
    pub fn to_ref_string(&self) -> String {
        let mut s = String::new();
        self.write_str(&mut s);
        s
    }
}

/// A declared field.
#[derive(Clone, Copy, Debug)]
pub struct FieldSchema {
    pub name: &'static str,
    pub ty: TypeRef,
    /// FieldAttributes (see il2cpp-tabledefs.h 21.1.5). Defaults to public
    /// (1) when the macro omits it.
    pub attrs: u16,
}

/// A declared method parameter.
#[derive(Clone, Copy, Debug)]
pub struct ParameterSchema {
    pub name: &'static str,
    pub ty: TypeRef,
    /// ParameterAttributes (il2cpp-tabledefs.h 22.1.12).
    pub attrs: u16,
}

/// A declared method. The implementation pointer is attached on the Merge
/// side via the manifest's `symbol` (dlsym'd from the manifest's
/// `codeFile`), or left null for declaration-only methods you hook later
/// with quest-hook-rs.
#[derive(Clone, Copy, Debug)]
pub struct MethodSchema {
    pub name: &'static str,
    pub return_ty: TypeRef,
    pub params: &'static [ParameterSchema],
    /// MethodAttributes.
    pub flags: u16,
    /// MethodImplAttributes.
    pub iflags: u16,
    /// Symbol name dlsym'd from the manifest's `codeFile` as the method
    /// implementation; `None` declares the method without a body.
    pub symbol: Option<&'static str>,
}

/// Everything the macros know about one custom type. Emitted as a `static`
/// into [`crate::registry::TYPES`].
#[derive(Clone, Copy, Debug)]
pub struct TypeSchema {
    /// The assembly/image the type is merged into.
    pub assembly: &'static str,
    pub namespace: &'static str,
    pub name: &'static str,
    /// `None` lets Merge default the parent to `System.Object`.
    pub parent: Option<TypeRef>,
    pub interfaces: &'static [TypeRef],
    pub fields: &'static [FieldSchema],
    /// TypeAttributes (wide: includes the layout bits above 0xFFFF).
    pub attrs: u32,
    /// `class`, `valuetype`, `interface`, ... (see the manifest schema).
    pub type_enum: &'static str,
    pub value_type: bool,
    /// Bytes added to the computed instance size (`OffsetSize`), e.g. for
    /// native-only tail fields.
    pub size_offset: i32,
}

/// A virtual-method override declared by a method: the base method being
/// overridden, in `"Ns.Base.Type::MethodName"` form as parsed by Merge.
pub type OverrideTarget = OverrideRef;

/// Split parts of an `"Ns.Base.Type::MethodName"` override reference.
#[derive(Clone, Copy, Debug)]
pub struct OverrideRef {
    pub base_namespace: &'static str,
    pub base_name: &'static str,
    pub base_method: &'static str,
}

impl OverrideRef {
    /// The manifest string form.
    pub fn to_ref_string(&self) -> String {
        let mut s = String::new();
        if !self.base_namespace.is_empty() {
            s.push_str(self.base_namespace);
            s.push('.');
        }
        s.push_str(self.base_name);
        s.push_str("::");
        s.push_str(self.base_method);
        s
    }
}

/// A method declared in a `#[merge_impl]` block, keyed to the type it belongs
/// to by namespace and name (the impl block cannot see the type's derive
/// attributes, so it goes through the [`crate::MergeNamed`] the derive
/// emits). Collected into [`crate::registry::METHODS`].
#[derive(Clone, Copy, Debug)]
pub struct MethodRegistration {
    pub namespace: &'static str,
    pub type_name: &'static str,
    pub method: &'static MethodSchema,
    pub overrides: Option<OverrideRef>,
}

// Compile-time constructors are const-callable even through trait generic
// parameters; keep that contract honest here.
const _: () = {
    let _ = TypeRef::class("A", "B");
    let _ = TypeRef::array(&TypeRef::named("int32"));
};
