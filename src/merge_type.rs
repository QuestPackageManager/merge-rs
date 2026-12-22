//! The `merge_type!` block: one declaration unit for a Merge custom type.
//!
//! ```ignore
//! merge_type! {
//!     // `overrides` needs a parent that really declares the method
//!     // `virtual` (Zenject's abstract `Context` does; MonoBehaviour's
//!     // message methods like Start/Awake do NOT - export those plainly).
//!     #[merge("MyMod", "MyNamespace")]
//!     pub class Foo : bs_cordl::Zenject::Context {
//!         x: Gc<Il2CppString>,
//!     }
//!
//!     export impl Foo {
//!         fn Awake(&self) { .. }              // instance method (plain export)
//!         fn Make() -> Foo { .. }             // no receiver => C# static
//!     }
//!
//!     trait impl crate::traits::Context for Foo {
//!         fn InstallInstallers(&mut self) { .. } // exported + override-linked
//!     }
//! }
//! ```
//!
//! * the **struct** declares the manifest type (fields, parent, interfaces);
//! * **`export impl`** blocks contain the IL2CPP-visible methods: the macro
//!   emits them as plain Rust *and* generates a `#[unsafe(no_mangle)]
//!   extern "C"` shim per method whose symbol lands in the manifest -
//!   Merge `dlsym`s the shim, so the body can use safe Rust (`&self`,
//!   `Gc<T>`) freely;
//! * **`trait impl`** blocks are exported too, and each method's
//!   `overrides` is filled from the trait path (which must name the
//!   declared parent or one of the declared interfaces); emitting the real
//!   `impl Trait for Type` also type-checks every signature;
//! * anything else (plain `impl Foo`, other items) does not belong in the
//!   block - write it outside, where Merge cannot see it.
//!
//! The receiver decides static-ness: a Rust receiver means an instance
//! method (the shim passes the raw instance pointer back in); no receiver
//! means a C# static (the shim takes no instance argument). Default
//! method flags: Public | HideBySig, plus Static for statics.
//! The default symbol is [`symbol`], called by both the macro (which emits
//! the shim) and the build-script scanner (which writes the manifest), so
//! the two cannot drift.

use crate::tabledefs::{
    METHOD_ATTRIBUTE_ABSTRACT, METHOD_ATTRIBUTE_ASSEM, METHOD_ATTRIBUTE_FAM_AND_ASSEM,
    METHOD_ATTRIBUTE_FAM_OR_ASSEM, METHOD_ATTRIBUTE_FAMILY, METHOD_ATTRIBUTE_FINAL,
    METHOD_ATTRIBUTE_HIDE_BY_SIG, METHOD_ATTRIBUTE_MEMBER_ACCESS_MASK, METHOD_ATTRIBUTE_NEW_SLOT,
    METHOD_ATTRIBUTE_PRIVATE, METHOD_ATTRIBUTE_PUBLIC, METHOD_ATTRIBUTE_RT_SPECIAL_NAME,
    METHOD_ATTRIBUTE_SPECIAL_NAME, METHOD_ATTRIBUTE_STATIC, METHOD_ATTRIBUTE_VIRTUAL,
};
use proc_macro2::{Ident, Span};
use quote::quote;
use syn::parse::{Parse, ParseStream};
use syn::spanned::Spanned;
use syn::{FnArg, ItemImpl, ItemStruct, Pat, ReturnType, Signature, Type};

use crate::attrs::Kvs;
use crate::custom_attributes;
use crate::model::{self, Decl, Method, Param, TypeCheck};
use crate::parse;

/// Options of `#[merge(...)]` on an exported method.
const METHOD_ALLOWED: &[&str] = &["name", "flags", "iflags", "symbol", "overrides"];

/// A parsed `merge_type!` block, ready to expand.
pub struct Def {
    /// The manifest declaration (container options, fields, methods).
    pub decl: Decl,
    /// The struct with its `#[merge(...)]` helper stripped, as emitted.
    pub item: ItemStruct,
    /// The emitted impl blocks (helper attributes stripped).
    pub impls: Vec<ItemImpl>,
    /// Generated export shims, one per exported method.
    pub shims: Vec<Shim>,
}

/// One exported method: everything the macro needs to emit its shim.
pub struct Shim {
    /// The `#[unsafe(no_mangle)]` symbol (`__merge_Foo_Make`).
    pub symbol: String,
    /// The full qualified call expression path, `<Foo as Trait>::name` or
    /// `Foo::name` (an expression path: a bare `<T as Trait>` is a type,
    /// not a path, so the method segment is part of it).
    pub qualified: syn::ExprPath,
    /// The declared struct, for casting the raw instance pointer.
    pub struct_ident: Ident,
    /// The exported method's (generic-free) signature.
    pub sig: Signature,
    /// Manifest parameter names, in signature order.
    pub arg_names: Vec<Ident>,
    /// How the shim passes the instance (`None` for statics).
    pub recv: Recv,
    /// The method is the type's own finalizer: the shim calls the parent's
    /// after it.
    pub finalizer: bool,
}

/// How an exported method receives the instance, translated to the shim's
/// raw `*mut c_void` first parameter.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Recv {
    /// C# static: no instance parameter.
    Static,
    /// `&self` / `&mut self`: the shim reborrows `&mut *(_this.cast())`
    /// (which coerces down to `&self`).
    Borrow,
    /// `self` by value: the shim moves out with `ptr::read`.
    Value,
}

impl Parse for Def {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let (mut item, is_class, inherit) = item_struct_or_class(input)?;
        let is_helper = |a: &&syn::Attribute| custom_attributes::is_helper(a);
        let attrs: Vec<syn::Attribute> = item.attrs.iter().filter(is_helper).cloned().collect();
        let mut decl =
            parse::decl_from(&attrs, &item.ident, &struct_data(&item), is_class, &inherit)?;
        // The helper attributes are consumed here; everything else passes
        // on. (A function-like macro has no helper-attribute registration,
        // so they must not survive into the output.)
        item.attrs.retain(|a| !custom_attributes::is_helper(a));
        for field in item.fields.iter_mut() {
            field.attrs.retain(|a| !custom_attributes::is_helper(a));
        }
        // The manifest was read from the fields as written; only now does
        // the Rust struct get the runtime's layout.
        apply_layout(&mut item, &decl);

        let mut impls = Vec::new();
        let mut shims = Vec::new();
        // Last path segments of the `trait impl` blocks, to require every
        // declared interface to have one.
        let mut implemented: Vec<String> = Vec::new();
        while !input.is_empty() {
            let kind = block_kind(input)?;
            let ahead = input.fork();
            let _: Vec<syn::Attribute> = ahead.call(syn::Attribute::parse_outer)?;
            let (mut item_impl, marks) = match kind {
                BlockKind::Export => {
                    parse_export_kw(&ahead)?;
                    parse_impl_virtual(&ahead)?
                }
                BlockKind::Trait => {
                    ahead.parse::<syn::Token![trait]>()?;
                    let (mut item_impl, marks) = parse_impl_virtual(&ahead)?;
                    for item in &mut item_impl.items {
                        if let syn::ImplItem::Fn(f) = item {
                            f.vis = syn::Visibility::Inherited;
                        }
                    }
                    (item_impl, marks)
                }
            };
            syn::parse::discouraged::Speculative::advance_to(input, &ahead);

            let trait_base = match kind {
                BlockKind::Export => None,
                BlockKind::Trait => {
                    let trait_path = trait_impl_path(&item_impl)?;
                    let trait_name = trait_path
                        .segments
                        .last()
                        .map(|s| s.ident.to_string())
                        .unwrap_or_default();
                    let (base, is_interface) = resolve_trait_base(&decl, &trait_name)?;
                    implemented.push(trait_name);
                    Some((base, is_interface))
                }
            };
            let (methods, exported) = export_methods(
                &mut item_impl,
                &item.ident,
                &decl.name,
                trait_base.as_ref().map(|(b, i)| (b.as_str(), *i)),
                &marks,
                &mut decl.type_checks,
            )?;
            decl.methods.extend(methods);
            shims.extend(exported);
            impls.push(item_impl);
        }

        if let Some(method) = model::misplaced_property_attributes(&decl.methods) {
            return Err(syn::Error::new_spanned(
                &item.ident,
                format!(
                    "`{}` has a `property:` attribute, but it is no accessor of a property: \
                     those are `get_X() -> T` and `set_X(T)`, with the same `T`",
                    method.rust_ident
                ),
            ));
        }

        // `implements` is a promise the manifest makes to the runtime: the
        // type fills the interface's method slots. Every interface must
        // therefore carry a `trait impl` block exporting its methods, or
        // the declared type loads with dangling interface slots.
        for iface in &decl.interfaces {
            let want = base_name(last_name(iface));
            if !implemented.iter().any(|t| trait_base_name(t) == want) {
                return Err(syn::Error::new_spanned(
                    &item.ident,
                    format!(
                        "`{}` declares `implements = [\"{iface}\"]`, but no `trait impl ...` \
                         block for `{want}` exports its methods; implement the interface (or \
                         drop it from `implements`), or the runtime type has no implementation \
                         for it",
                        item.ident
                    ),
                ));
            }
        }

        if !decl.native_fields.is_empty() {
            attach_finalizer(&mut decl, &item.ident, &shims)?;
        }

        Ok(Self {
            decl,
            item,
            impls,
            shims,
        })
    }
}

enum BlockKind {
    Export,
    Trait,
}

/// Classify the next block (`export impl ...` / `impl Trait for ...`),
/// without consuming, and reject anything else with the helpful message.
fn block_kind(input: ParseStream) -> syn::Result<BlockKind> {
    let ahead = input.fork();
    if ahead.call(syn::Attribute::parse_outer).is_ok() {
        // Probes run on forks so a failed attempt leaves `ahead` unmoved.
        // (`export` lexes as an identifier; `trait` is a keyword.)
        if parse_export_kw(&ahead.fork()).is_ok() {
            return Ok(BlockKind::Export);
        }
        let probe = ahead.fork();
        if probe.parse::<syn::Token![trait]>().is_ok() && takes_trait_impl(&probe) {
            return Ok(BlockKind::Trait);
        }
    }
    let unknown: proc_macro2::TokenStream = input.parse()?;
    Err(syn::Error::new_spanned(
        unknown,
        "merge_type! takes the struct, `export impl`, and `trait impl` \
         blocks only; put plain impls and helpers outside the block",
    ))
}

/// Parse an `impl` block, accepting merge's signature flag words `virtual`
/// and `new` (`virtual fn`, `new fn`, or `virtual new fn` in any order and
/// around `pub`). They mean `#[merge(virtual)]` and `#[merge(newslot)]`:
/// fill a base vtable slot vs claim a fresh one. `virtual` is a Rust
/// reserved word `syn` rejects (and `new fn` would parse as a fn named
/// `new`), so the body's top-level tokens are rebuilt without the words
/// and the marked method names come back for the flag layer to OR in.
fn parse_impl_virtual(input: ParseStream) -> syn::Result<(ItemImpl, Vec<Mark>)> {
    use proc_macro2::Delimiter;
    use proc_macro2::TokenTree;
    let mut toks: Vec<TokenTree> = Vec::new();
    let mut marks: Vec<Mark> = Vec::new();
    while !input.is_empty() {
        let tt: TokenTree = input.parse()?;
        let g = match &tt {
            TokenTree::Group(g) if g.delimiter() == Delimiter::Brace => g,
            _ => {
                toks.push(tt);
                continue;
            }
        };
        let trees: Vec<TokenTree> = g.stream().into_iter().collect();
        let mut body: Vec<TokenTree> = Vec::with_capacity(trees.len());
        let mut i = 0;
        while i < trees.len() {
            if let TokenTree::Ident(w) = &trees[i]
                && (w == "virtual" || w == "new")
            {
                // Walk a run of flag words and qualifiers (`virtual`,
                // `new`, `pub`, `pub(crate)`, `const`, ...) looking for
                // the `fn` they mark. Each flag word counts once.
                let mut j = i;
                let mut kw_virtual = false;
                let mut kw_new = false;
                let mut fn_at = None;
                while let Some(next) = trees.get(j) {
                    match next {
                        TokenTree::Ident(w) if w == "virtual" && !kw_virtual => {
                            kw_virtual = true;
                            j += 1;
                        }
                        TokenTree::Ident(w) if w == "new" && !kw_new => {
                            kw_new = true;
                            j += 1;
                        }
                        TokenTree::Ident(w)
                            if w == "pub"
                                || w == "const"
                                || w == "async"
                                || w == "unsafe"
                                || w == "extern" =>
                        {
                            j += 1;
                            if trees.get(j).is_some_and(|p| {
                                matches!(p, TokenTree::Group(pg)
                                    if pg.delimiter() == Delimiter::Parenthesis)
                            }) {
                                j += 1;
                            }
                        }
                        TokenTree::Ident(f) if f == "fn" => {
                            fn_at = Some(j);
                            break;
                        }
                        _ => break,
                    }
                }
                if let Some(fn_at) = fn_at {
                    if let Some(TokenTree::Ident(name)) = trees.get(fn_at + 1) {
                        marks.push(Mark {
                            name: name.clone(),
                            virtual_: kw_virtual,
                            newslot: kw_new,
                        });
                    }
                    // Keep the qualifiers, drop the flag words themselves.
                    for tree in &trees[i..fn_at] {
                        let flag = matches!(tree, TokenTree::Ident(w)
                            if (w == "virtual" && kw_virtual) || (w == "new" && kw_new));
                        if !flag {
                            body.push(tree.clone());
                        }
                    }
                    i = fn_at;
                    continue;
                }
            }
            body.push(trees[i].clone());
            i += 1;
        }
        let mut rebuilt = proc_macro2::Group::new(
            Delimiter::Brace,
            body.into_iter().collect::<proc_macro2::TokenStream>(),
        );
        rebuilt.set_span(g.span());
        toks.push(TokenTree::Group(rebuilt));
        break;
    }
    let item: ItemImpl = syn::parse2(toks.into_iter().collect())?;
    Ok((item, marks))
}

/// A method's merge-only signature flag words: the fn name plus `virtual`
/// (fill a base vtable slot) and `new` (claim a fresh one).
#[derive(Clone)]
struct Mark {
    name: Ident,
    virtual_: bool,
    newslot: bool,
}

/// Parse a `struct` item, accepting merge's `class` keyword for reference
/// types (`pub class Foo { ... }`). `class` is a Rust reserved word, so
/// `syn` never parses it as an identifier and `Token![class]` does not
/// exist; the item's tokens are collected until the declaration's body,
/// with the keyword swapped for `struct` before parsing. Everything past
/// the keyword is ordinary Rust and checked by `ItemStruct::parse`.
fn item_struct_or_class(
    input: ParseStream,
) -> syn::Result<(ItemStruct, bool, Vec<parse::InheritEntry>)> {
    use proc_macro2::TokenTree;
    let mut toks: Vec<TokenTree> = Vec::new();
    let mut is_class = false;
    let mut saw_kw = false;
    while !input.is_empty() {
        let tt: TokenTree = input.parse()?;
        match &tt {
            // The declaration keyword, swapped when it is merge's `class`.
            TokenTree::Ident(id) if !saw_kw && id == "class" => {
                is_class = true;
                saw_kw = true;
                // A keyword ident cannot be built with `Ident::new`, but a
                // token stream may carry one; `quote!` bakes the `struct`
                // keyword at compile time.
                toks.extend(quote::quote!(struct));
                continue;
            }
            TokenTree::Ident(id)
                if !saw_kw && (id == "struct" || id == "enum" || id == "union") =>
            {
                saw_kw = true;
            }
            // The named-fields body (or the enum-like bodies that fail
            // below) closes the item; `;` closes unit and tuple structs.
            TokenTree::Group(g) if saw_kw && g.delimiter() == proc_macro2::Delimiter::Brace => {
                toks.push(tt);
                break;
            }
            TokenTree::Punct(p) if p.as_char() == ';' => {
                toks.push(tt);
                break;
            }
            _ => {}
        }
        toks.push(tt);
    }
    let inherit = split_inherit_clause(&mut toks)?;
    let item: ItemStruct = syn::parse2(toks.into_iter().collect())?;
    Ok((item, is_class, inherit))
}

/// Split a `Name: Parent, Interface, ...` inheritance clause out of a
/// collected declaration's tokens (removing it, so what is left parses as
/// an ordinary Rust struct) and parse the entries. The scan is purely
/// token-level: `:` at angle-bracket depth zero starts the clause (which
/// a top-level `where` or the item terminator ends), and `->` inside
/// generic bounds is skipped so its `>` cannot fake a close.
fn split_inherit_clause(
    toks: &mut Vec<proc_macro2::TokenTree>,
) -> syn::Result<Vec<parse::InheritEntry>> {
    use proc_macro2::TokenTree;
    let depth_of = |t: &TokenTree, d: usize| -> usize {
        match t {
            TokenTree::Punct(p) if p.as_char() == '<' => d + 1,
            TokenTree::Punct(p) if p.as_char() == '>' => d.saturating_sub(1),
            _ => d,
        }
    };
    let arrow_at = |i: usize| {
        matches!(&toks[i], TokenTree::Punct(p) if p.as_char() == '-')
            && toks
                .get(i + 1)
                .is_some_and(|n| matches!(n, TokenTree::Punct(np) if np.as_char() == '>'))
    };
    let mut depth = 0usize;
    let mut colon: Option<usize> = None;
    let mut i = 0;
    while i < toks.len() {
        if arrow_at(i) {
            i += 2;
            continue;
        }
        if matches!(&toks[i], TokenTree::Punct(p) if p.as_char() == ':') && depth == 0 {
            colon = Some(i);
            break;
        }
        depth = depth_of(&toks[i], depth);
        i += 1;
    }
    let Some(colon) = colon else {
        return Ok(Vec::new());
    };
    // The clause ends at a top-level `where` or the item terminator (the
    // always-last token, which is never part of the clause).
    let mut d = 0usize;
    let mut end = colon + 1;
    while end + 1 < toks.len() {
        if arrow_at(end) {
            end += 2;
            continue;
        }
        if matches!(&toks[end], TokenTree::Ident(id) if id == "where") && d == 0 {
            break;
        }
        d = depth_of(&toks[end], d);
        end += 1;
    }
    // Split the region at top-level commas.
    let mut entries: Vec<parse::InheritEntry> = Vec::new();
    let mut cur: Vec<TokenTree> = Vec::new();
    let mut d = 0usize;
    let mut j = colon + 1;
    while j < end {
        if arrow_at(j) {
            cur.push(toks[j].clone());
            cur.push(toks[j + 1].clone());
            j += 2;
            continue;
        }
        if matches!(&toks[j], TokenTree::Punct(p) if p.as_char() == ',') && d == 0 {
            entries.push(parse_entry(std::mem::take(&mut cur))?);
            j += 1;
            continue;
        }
        d = depth_of(&toks[j], d);
        cur.push(toks[j].clone());
        j += 1;
    }
    if !cur.is_empty() || entries.is_empty() {
        entries.push(parse_entry(cur)?);
    }
    toks.drain(colon..end);
    Ok(entries)
}

fn parse_entry(toks: Vec<proc_macro2::TokenTree>) -> syn::Result<parse::InheritEntry> {
    let ts: proc_macro2::TokenStream = toks.into_iter().collect();
    if ts.is_empty() {
        return Err(syn::Error::new(
            proc_macro2::Span::call_site(),
            "expected a parent or interface (`: Parent, Interface, ...`)",
        ));
    }
    syn::parse2::<parse::InheritEntry>(ts.clone()).map_err(|_| {
        syn::Error::new_spanned(
            ts,
            "inheritance entries are binding paths (`Ns::Type`) or manifest strings",
        )
    })
}

/// Paths under a binding root name a generated binding type, so the
/// derived metadata name must equal what the type itself reports: every
/// corddlian type implements `libil2cpp::Type` with its true
/// `NAMESPACE`/`CLASS_NAME`, and the comparison runs at compile time.
/// The path table becomes a guess the compiler grades: a lossy mangling
/// or plain mistranslation is an error here, not a metadata abort in
/// game. Paths outside the binding roots (hand-written types, manifest
/// strings) are name-less as far as this check goes and skip it.
fn name_assert(tc: &TypeCheck) -> Option<proc_macro2::TokenStream> {
    let first = tc.path.path.segments.first()?.ident.to_string();
    if !parse::is_binding_root(&first) {
        return None;
    }
    let path = &tc.path;
    let span = path.span();
    let definition = parse::definition_ref(&tc.ref_name);
    let (ns, name) = definition.rsplit_once('.').unwrap_or(("", definition));
    let ns = syn::LitStr::new(ns, span);
    let name = syn::LitStr::new(name, span);
    let msg = syn::LitStr::new(
        &format!(
            "merge_type!: derived `{}` but it does not match this type's              libil2cpp::Type NAMESPACE/CLASS_NAME",
            tc.ref_name
        ),
        span,
    );
    Some(quote! {
        const _: () = {
            const fn __merge_streq(a: &str, b: &str) -> bool {
                let (a, b) = (a.as_bytes(), b.as_bytes());
                if a.len() != b.len() {
                    return false;
                }
                let mut i = 0;
                while i < a.len() {
                    if a[i] != b[i] {
                        return false;
                    }
                    i += 1;
                }
                true
            }
            const __MERGE_NS: &str = <#path as ::libil2cpp::Type>::NAMESPACE;
            const __MERGE_NAME: &str = <#path as ::libil2cpp::Type>::CLASS_NAME;
            const _: () = assert!(
                __merge_streq(__MERGE_NS, #ns) && __merge_streq(__MERGE_NAME, #name),
                #msg
            );
        };
    })
}

/// What makes a method virtual in the runtime type's method table.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Origin<'a> {
    /// Plain exported method.
    Plain,
    /// `virtual` / `new` flag words on the signature.
    Keyword { virtual_: bool, newslot: bool },
    /// `trait impl` method: fills the named trait type's slot (interface
    /// implementation vs parent virtual).
    Trait {
        /// Metadata name of the trait type being implemented.
        base: &'a str,
        iface: bool,
    },
}

/// `MethodAttributes` bits spellable by name as bare options or in
/// `flags =` expressions (`#[merge(virtual, final)]`,
/// `flags = virtual | newslot`). Access bits are alternatives; the default
/// is `public`, and `static` is implied by - and checked against - the
/// signature's receiver.
const METHOD_FLAGS: &[(&str, u32)] = &[
    ("virtual", METHOD_ATTRIBUTE_VIRTUAL),
    ("final", METHOD_ATTRIBUTE_FINAL),
    ("hidebysig", METHOD_ATTRIBUTE_HIDE_BY_SIG),
    ("newslot", METHOD_ATTRIBUTE_NEW_SLOT),
    ("static", METHOD_ATTRIBUTE_STATIC),
    ("abstract", METHOD_ATTRIBUTE_ABSTRACT),
    ("specialname", METHOD_ATTRIBUTE_SPECIAL_NAME),
    ("rtspecialname", METHOD_ATTRIBUTE_RT_SPECIAL_NAME),
    ("public", METHOD_ATTRIBUTE_PUBLIC),
    ("private", METHOD_ATTRIBUTE_PRIVATE),
    ("family", METHOD_ATTRIBUTE_FAMILY),
    ("assembly", METHOD_ATTRIBUTE_ASSEM),
    ("famorassem", METHOD_ATTRIBUTE_FAM_OR_ASSEM),
    ("famandassem", METHOD_ATTRIBUTE_FAM_AND_ASSEM),
];

/// Give the struct the managed instance layout, so the `&Self` the shims
/// cast from a raw instance pointer sees its fields where il2cpp put them.
///
/// Always `#[repr(C)]` (declaration order, C alignment: what il2cpp's own
/// field layout follows). A reference type additionally gets the
/// cordl-style `__cordl_parent` prefix: the parent binding (in a
/// `ManuallyDrop`: the parent's own `Finalize` drops it) when the parent
/// is a Rust path, or the bare object header (`klass`, `monitor`) for the
/// default `System.Object` parent. A string parent has no Rust type to
/// measure, so it gets no prefix; value types are unboxed and have none.
fn apply_layout(item: &mut ItemStruct, decl: &crate::model::Decl) {
    if !item.attrs.iter().any(|a| a.path().is_ident("repr")) {
        item.attrs.push(syn::parse_quote!(#[repr(C)]));
    }
    if decl.value_type {
        return;
    }
    let prefix_ty: Type = match (&decl.parent_path, &decl.parent) {
        (Some(p), _) => syn::parse_quote!(::core::mem::ManuallyDrop<#p>),
        (None, None) => syn::parse_quote!(::libil2cpp::Il2CppObject),
        (None, Some(_)) => return,
    };
    let field: syn::Field = syn::Field {
        attrs: vec![syn::parse_quote!(#[doc(hidden)])],
        vis: syn::Visibility::Inherited,
        mutability: syn::FieldMutability::None,
        ident: Some(Ident::new("__cordl_parent", Span::call_site())),
        colon_token: Some(Default::default()),
        ty: prefix_ty,
    };
    match &mut item.fields {
        syn::Fields::Named(f) => f.named.insert(0, field),
        syn::Fields::Unnamed(f) => f.unnamed.insert(
            0,
            syn::Field {
                ident: None,
                colon_token: None,
                ..field
            },
        ),
        syn::Fields::Unit => {
            item.fields = syn::Fields::Named(syn::parse_quote!({ #field }));
            item.semi_token = None;
        }
    }
}

/// libil2cpp's `Type` for the declared type, with `merge_class` as its class,
/// so that `Gc<T>`, casts and calls with it as an argument work. A reference
/// type also gets `AsRef`/`AsMut<Il2CppObject>`, and so `RefType`: every
/// instance begins with the object header. It gets the same upcasts to each
/// interface declared as a path. Generic types are skipped (their
/// C# generics cannot be named here).
fn il2cpp_type(
    item: &ItemStruct,
    decl: &Decl,
    runtime_namespace: &proc_macro2::TokenStream,
) -> Option<proc_macro2::TokenStream> {
    if !item.generics.params.is_empty() {
        return None;
    }
    let ident = &item.ident;
    let namespace = syn::LitStr::new(&decl.namespace, Span::call_site());
    let name = syn::LitStr::new(&decl.name, Span::call_site());
    let getter = quote! {{
        <Self>::merge_class().unwrap_or_else(|| {
            ::core::panic!(
                "class {}.{} not found: is the Merge qmod installed, and is the type's manifest \
                 shipped next to the mod?",
                #runtime_namespace,
                <Self>::MERGE_NAME,
            )
        })
    }};
    if decl.value_type {
        return Some(quote! {
            ::libil2cpp::unsafe_impl_value_type!(in ::libil2cpp for #ident => #namespace.#name #getter);
        });
    }
    // A parent of `Il2CppObject` itself already gives these impls through
    // the parent chain.
    let parent_is_object = decl
        .parent_path
        .as_ref()
        .and_then(|p| p.path.segments.last())
        .is_some_and(|s| s.ident == "Il2CppObject");
    let object = (!parent_is_object).then(|| {
        quote! {
            #[automatically_derived]
            impl ::core::convert::AsRef<::libil2cpp::Il2CppObject> for #ident {
                #[inline]
                fn as_ref(&self) -> &::libil2cpp::Il2CppObject {
                    // SAFETY: every instance begins with the object header.
                    unsafe { &*::core::ptr::from_ref(self).cast::<::libil2cpp::Il2CppObject>() }
                }
            }

            #[automatically_derived]
            impl ::core::convert::AsMut<::libil2cpp::Il2CppObject> for #ident {
                #[inline]
                fn as_mut(&mut self) -> &mut ::libil2cpp::Il2CppObject {
                    // SAFETY: as in `as_ref`.
                    unsafe { &mut *::core::ptr::from_mut(self).cast::<::libil2cpp::Il2CppObject>() }
                }
            }
        }
    });
    // Upcasts to the declared interfaces, as cordl gives its own types:
    // cordl declares an interface as the bare object header, which every
    // instance begins with. So `NonNullGc::type_cast` reaches them.
    let interfaces = decl.interface_paths.iter().map(|iface| {
        quote! {
            #[automatically_derived]
            impl ::core::convert::AsRef<#iface> for #ident {
                #[inline]
                fn as_ref(&self) -> &#iface {
                    // SAFETY: an interface view is the object header.
                    unsafe { &*::core::ptr::from_ref(self).cast::<#iface>() }
                }
            }

            #[automatically_derived]
            impl ::core::convert::AsMut<#iface> for #ident {
                #[inline]
                fn as_mut(&mut self) -> &mut #iface {
                    // SAFETY: as in `as_ref`.
                    unsafe { &mut *::core::ptr::from_mut(self).cast::<#iface>() }
                }
            }
        }
    });
    Some(quote! {
        ::libil2cpp::unsafe_impl_reference_type!(in ::libil2cpp for #ident => #namespace.#name #getter);
        #object
        #( #interfaces )*
    })
}

/// The struct's `syn::Data`, for the shared container parser.
fn struct_data(item: &ItemStruct) -> syn::Data {
    let fields = match &item.fields {
        syn::Fields::Named(f) => syn::Fields::Named(syn::FieldsNamed {
            brace_token: f.brace_token,
            named: f.named.clone(),
        }),
        syn::Fields::Unnamed(f) => syn::Fields::Unnamed(syn::FieldsUnnamed {
            paren_token: f.paren_token,
            unnamed: f.unnamed.clone(),
        }),
        syn::Fields::Unit => syn::Fields::Unit,
    };
    syn::Data::Struct(syn::DataStruct {
        struct_token: item.struct_token,
        fields,
        semi_token: item.semi_token,
    })
}

/// `export` is a reserved keyword, so syn has no token for it; match it as
/// an identifier.
fn parse_export_kw(input: ParseStream) -> syn::Result<Ident> {
    let ident: Ident = input.parse()?;
    if ident == "export" {
        Ok(ident)
    } else {
        Err(syn::Error::new(ident.span(), "expected `export impl`"))
    }
}

/// Whether a fork starts with `impl ... for ...` (a trait impl).
fn takes_trait_impl(input: ParseStream) -> bool {
    let ahead = input.fork();
    if ahead.parse::<syn::Token![impl]>().is_err() {
        return false;
    }
    // Skip the trait path, then look for `for`.
    ahead.parse::<syn::Path>().is_ok() && ahead.peek(syn::Token![for])
}

/// The trait path of an `impl Trait for Type` (checked to be a trait impl
/// on the plain-named declared struct).
fn trait_impl_path(item: &ItemImpl) -> syn::Result<syn::Path> {
    match (&item.trait_, &*item.self_ty) {
        (Some((_, path, _)), Type::Path(self_ty))
            if self_ty.qself.is_none() && self_ty.path.segments.len() == 1 =>
        {
            Ok(path.clone())
        }
        _ => Err(syn::Error::new_spanned(
            item,
            "`trait impl` takes `impl TraitPath for TheStruct`",
        )),
    }
}

/// The metadata name a `trait impl`'s methods override, and whether it is
/// an interface (vs the parent's virtuals): the declared parent's spelling
/// or the matching declared interface's spelling. Anything else silently
/// mislinks the method table, so it is an error. Compares last path
/// segments only (the trait is cordl's contract trait or a thin local
/// trait, not the bindings' type, so full spellings differ by design) and
/// strips generic arity (`IDictionary_2` implements ``IDictionary`2``).
fn resolve_trait_base(decl: &Decl, trait_name: &str) -> syn::Result<(String, bool)> {
    if let Some(parent) = &decl.parent
        && base_name(last_name(parent)) == trait_base_name(trait_name)
    {
        return Ok((parent.clone(), false));
    }
    if let Some(iface) = decl
        .interfaces
        .iter()
        .find(|i| base_name(last_name(i)) == trait_base_name(trait_name))
    {
        return Ok((iface.clone(), true));
    }
    Err(syn::Error::new(
        Span::call_site(),
        format!(
            "`trait impl {trait_name} for {}` overrides methods of `{trait_name}`, but `{}` \
             declares it neither as the parent (`{}`) nor in `implements = {:?}`; point the \
             block at the parent or a declared interface",
            decl.name,
            decl.name,
            decl.parent.as_deref().unwrap_or("none"),
            decl.interfaces,
        ),
    ))
}

/// The last name in a type reference, without type arguments.
fn last_name(reference: &str) -> &str {
    let definition = parse::definition_ref(reference);
    definition.rsplit('.').next().unwrap_or(definition)
}

/// A type name without generic arity: ``List`1`` and `List_1` both spell
/// the definition `List`.
fn base_name(name: &str) -> &str {
    let name = name.split('`').next().unwrap_or(name);
    match name.rfind('_') {
        Some(i) if i > 0 && name[i + 1..].bytes().all(|b| b.is_ascii_digit()) => &name[..i],
        _ => name,
    }
}

/// The type a trait of this name implements: cordl's generated contract
/// traits end in `_Methods` (`Context_Methods` implements `Context`), and
/// thin local traits spell the type's name directly.
fn trait_base_name(name: &str) -> &str {
    base_name(name.strip_suffix("_Methods").unwrap_or(name))
}

/// Convert every method of one impl block into a manifest method plus a
/// generated shim, stripping helper attributes for emission.
/// `trait_base` is the metadata name of the trait (and whether it is an
/// interface), for `overrides` and the implementation flags.
fn export_methods(
    item: &mut ItemImpl,
    struct_ident: &Ident,
    decl_name: &str,
    trait_base: Option<(&str, bool)>,
    marks: &[Mark],
    type_checks: &mut Vec<TypeCheck>,
) -> syn::Result<(Vec<Method>, Vec<Shim>)> {
    match &*item.self_ty {
        Type::Path(p)
            if p.qself.is_none()
                && p.path.segments.len() == 1
                && p.path.segments[0].ident == *struct_ident => {}
        other => {
            return Err(syn::Error::new_spanned(
                other,
                "merge_type! impls must target the declared struct by plain name",
            ));
        }
    }
    let trait_path = trait_base
        .is_some()
        .then(|| trait_impl_path(item))
        .transpose()?;

    let mut methods = Vec::new();
    let mut shims = Vec::new();
    for impl_item in &mut item.items {
        let syn::ImplItem::Fn(rust_fn) = impl_item else {
            return Err(syn::Error::new_spanned(
                impl_item,
                "exported impls contain methods only",
            ));
        };
        // Fully qualified call path: `<Foo as Trait>::name` for trait
        // impls, `Foo::name` otherwise; the qualified form also
        // disambiguates when inherent and trait fns share a name.
        let fn_ident = &rust_fn.sig.ident;
        let qualified: syn::ExprPath = match (&trait_path, &item.self_ty) {
            (Some(p), ty) => syn::parse_quote!(<#ty as #p>::#fn_ident),
            (None, _) => syn::parse_quote!(#struct_ident::#fn_ident),
        };
        let origin = match trait_base {
            Some((base, iface)) => Origin::Trait { base, iface },
            // A `trait impl` block's virtual bit is implied; otherwise the
            // signature's `virtual` / `new` words may set the bits.
            None => match marks.iter().find(|m| m.name == rust_fn.sig.ident) {
                Some(m) => Origin::Keyword {
                    virtual_: m.virtual_,
                    newslot: m.newslot,
                },
                None => Origin::Plain,
            },
        };
        let (method, shim) = exported_method(
            &rust_fn.attrs,
            &rust_fn.sig,
            decl_name,
            struct_ident,
            qualified,
            origin,
            type_checks,
        )?;
        methods.push(method);
        shims.push(shim);
        // Helper attributes are manifest inputs, not real Rust attributes.
        rust_fn.attrs.retain(|a| !custom_attributes::is_helper(a));
        for arg in &mut rust_fn.sig.inputs {
            if let FnArg::Typed(t) = arg {
                t.attrs.retain(|a| !custom_attributes::is_helper(a));
            }
        }
    }
    Ok((methods, shims))
}

/// One exported method: manifest data + shim blueprint.
fn exported_method(
    attrs: &[syn::Attribute],
    sig: &Signature,
    decl_name: &str,
    struct_ident: &Ident,
    qualified: syn::ExprPath,
    origin: Origin<'_>,
    type_checks: &mut Vec<TypeCheck>,
) -> syn::Result<(Method, Shim)> {
    let fn_span = sig.ident.span();
    if sig.unsafety.is_some() || sig.asyncness.is_some() || sig.variadic.is_some() {
        return Err(syn::Error::new(
            fn_span,
            "exported methods cannot be unsafe, async, or variadic \
             (the generated shim is the unsafe boundary)",
        ));
    }
    if !sig.generics.params.is_empty() || sig.generics.where_clause.is_some() {
        return Err(syn::Error::new(
            sig.generics.span(),
            "exported methods cannot be generic",
        ));
    }

    // The receiver decides static-ness and how the instance arrives.
    let recv = match sig.inputs.first() {
        Some(FnArg::Receiver(r)) => {
            if r.colon_token.is_some() {
                return Err(syn::Error::new_spanned(
                    r,
                    "typed `self` receivers (arbitrary_self_types) are not exported; \
                     use `&self` / `&mut self` / `self`",
                ));
            }
            if r.reference.is_none() {
                Recv::Value
            } else {
                Recv::Borrow
            }
        }
        _ => Recv::Static,
    };

    // Manifest parameters, in signature order.
    let mut params: Vec<Param> = Vec::new();
    let mut arg_names: Vec<Ident> = Vec::new();
    for arg in &sig.inputs {
        let FnArg::Typed(t) = arg else { continue };
        let pname = match t.pat.as_ref() {
            Pat::Ident(pi) => pi.ident.clone(),
            _ => Ident::new(&format!("arg{}", params.len()), t.span()),
        };
        let mut kvs = Kvs::collect(&t.attrs, "merge")?;
        let ty = match parse::take_param_typeref(&mut kvs, type_checks)? {
            Some(s) => s,
            None => parse::type_to_ref_string(&t.ty)?,
        };
        kvs.reject_remaining("merge", &["ty", "type"])?;
        params.push(Param {
            name: pname.to_string(),
            ty,
            custom_attributes: custom_attributes::collect(&t.attrs, type_checks)?,
        });
        arg_names.push(pname);
    }

    let return_ty = match &sig.output {
        ReturnType::Default => "void".to_string(),
        ReturnType::Type(_, ty) => parse::type_to_ref_string(ty)?,
    };

    // Method options.
    let mut kvs = Kvs::collect(attrs, "merge")?;
    let name = kvs
        .take_str("name")?
        .unwrap_or_else(|| sig.ident.to_string());
    // `MethodAttributes`, ECMA bits: public, and the static bit from the
    // signature. Implementing a class virtual or an interface method is
    // always an override/implementation - the runtime's slot binding keys
    // on exactly these bits - so a `trait impl` method gets virtual (plus
    // final + newslot for interfaces, as C# compiles implicit interface
    // implementations) without being asked.
    let mut flags = METHOD_ATTRIBUTE_PUBLIC | METHOD_ATTRIBUTE_HIDE_BY_SIG;
    if recv == Recv::Static {
        flags |= METHOD_ATTRIBUTE_STATIC;
    }
    match origin {
        Origin::Plain => {}
        Origin::Keyword { virtual_, newslot } => {
            if virtual_ {
                flags |= METHOD_ATTRIBUTE_VIRTUAL;
            }
            if newslot {
                flags |= METHOD_ATTRIBUTE_NEW_SLOT;
            }
        }
        Origin::Trait { base: _, iface } => {
            flags |= METHOD_ATTRIBUTE_VIRTUAL;
            if iface {
                flags |= METHOD_ATTRIBUTE_FINAL | METHOD_ATTRIBUTE_NEW_SLOT;
            }
        }
    }
    // Bare flag words (`#[merge(virtual, final)]`) OR onto the defaults,
    // except access words, which are alternatives to each other and
    // replace the default `public`; `flags = ...` (literals or
    // `virtual | newslot`) replaces everything.
    for word in kvs.take_flag_words() {
        match METHOD_FLAGS.iter().find(|(n, _)| word == *n) {
            Some((_, bit)) if bit & !METHOD_ATTRIBUTE_MEMBER_ACCESS_MASK == 0 => {
                flags = (flags & !METHOD_ATTRIBUTE_MEMBER_ACCESS_MASK) | *bit;
            }
            Some((_, bit)) => flags |= *bit,
            None => {
                return Err(syn::Error::new(
                    word.span(),
                    format!(
                        "unknown method flag `{word}`; expected one of {}",
                        METHOD_FLAGS
                            .iter()
                            .map(|(n, _)| *n)
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                ));
            }
        }
    }
    if let Some(n) = kvs.take_int_with_names("flags", METHOD_FLAGS)? {
        flags = n as u32;
    }
    // Virtual dispatch needs an instance to dispatch on, and a vtable
    // slot to claim or fill - a static method has neither.
    if flags & METHOD_ATTRIBUTE_STATIC != 0
        && flags & (METHOD_ATTRIBUTE_VIRTUAL | METHOD_ATTRIBUTE_NEW_SLOT) != 0
    {
        return Err(syn::Error::new(
            fn_span,
            "`virtual`/`new` and `static` are mutually exclusive: a static method \
             has no instance to dispatch on and no vtable slot",
        ));
    }
    // The static bit must agree with the signature however it was set.
    if (flags & METHOD_ATTRIBUTE_STATIC != 0) != (recv == Recv::Static) {
        return Err(syn::Error::new(
            fn_span,
            format!(
                "`static` and the method's receiver disagree: {} receiver",
                if recv == Recv::Static {
                    "a static method needs no"
                } else {
                    "an instance method has"
                }
            ),
        ));
    }
    let iflags = kvs
        .take_int("iflags")?
        .unwrap_or(0)
        .try_into()
        .unwrap_or(0u32);
    let overrides = match kvs.take_str_span("overrides")? {
        // An explicit override always wins (e.g. a base method under a
        // different name than the Rust fn).
        Some((s, span)) => Some(parse::parse_override(&s).map_err(|e| syn::Error::new(span, e))?),
        None => match origin {
            Origin::Trait { base, .. } => {
                // Methods belong to the definition of a generic type.
                Some(format!("{}::{}", parse::definition_ref(base), sig.ident))
            }
            Origin::Plain | Origin::Keyword { .. } => None,
        },
    };
    let symbol_attr = kvs.take_symbol("symbol")?;
    kvs.reject_remaining("merge", METHOD_ALLOWED)?;
    let symbol = match symbol_attr {
        Some(Some(s)) => s,
        // `symbol = false` makes no sense: exporting is the body.
        Some(None) => {
            return Err(syn::Error::new(
                fn_span,
                "exported methods always have a body; keep the method out of \
                 the exported impl to declare it without one",
            ));
        }
        None => symbol(decl_name, &name),
    };

    let attributes = custom_attributes::collect_with_property(attrs, type_checks)?;
    let method = Method {
        name,
        return_ty,
        params,
        flags: flags as i64,
        iflags: iflags as i64,
        symbol: Some(symbol.clone()),
        overrides,
        rust_ident: sig.ident.to_string(),
        custom_attributes: attributes.own,
        property_attributes: attributes.property,
    };
    let finalizer = recv == Recv::Borrow
        && method.params.is_empty()
        && method
            .overrides
            .as_deref()
            .is_some_and(|o| o.ends_with("::Finalize"));
    let shim = Shim {
        symbol,
        qualified,
        struct_ident: struct_ident.clone(),
        sig: sig.clone(),
        arg_names,
        recv,
        finalizer,
    };
    Ok((method, shim))
}

/// The default export symbol for a method: deterministic from the declared
/// type name and the manifest method name, so the macro-generated shim and
/// the build-script manifest always agree. Characters outside
/// `[A-Za-z0-9_]` become `_` (symbols must be link-safe; C# names allow
/// more).
pub fn symbol(type_name: &str, method_name: &str) -> String {
    let sanitize = |s: &str| {
        s.chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect::<String>()
    };
    format!("__merge_{}_{}", sanitize(type_name), sanitize(method_name))
}

impl Shim {
    /// The generated `#[unsafe(no_mangle)] extern "C"` entry point. The
    /// signature mirrors the Rust method, so every parameter type must be
    /// ABI-transparent; `#[repr(transparent)]` pointer newtypes (`Gc<T>`,
    /// `NonNull<T>`) are, and generated bindings' structs mirror their
    /// managed layout. The attribute silences
    /// `improper_ctypes_definitions` for anything else - the same trust
    /// the cordl call-ins already place in codegen layout.
    pub fn to_tokens(&self) -> proc_macro2::TokenStream {
        let Self {
            symbol,
            qualified,
            struct_ident,
            sig,
            arg_names,
            recv,
            finalizer,
        } = self;
        let ident = Ident::new(symbol, Span::call_site());
        // The extern signature replaces the Rust receiver with the raw
        // instance pointer; typed parameters are mirrored as written.
        let inputs: Vec<proc_macro2::TokenStream> = sig
            .inputs
            .iter()
            .filter(|a| !matches!(a, FnArg::Receiver(_)))
            .map(|a| quote! { #a, })
            .collect();
        let output = &sig.output;
        let (recv_decl, call_args) = match recv {
            Recv::Static => (quote! {}, quote! { #( #arg_names ),* }),
            Recv::Borrow => (
                quote! { _this: *mut ::core::ffi::c_void, },
                quote! {
                    &mut *(_this.cast::<#struct_ident>()) #(, #arg_names)*
                },
            ),
            Recv::Value => (
                quote! { _this: *mut ::core::ffi::c_void, },
                quote! {
                    ::core::ptr::read(_this.cast::<#struct_ident>()) #(, #arg_names)*
                },
            ),
        };
        let body = if *finalizer {
            let parent_finalize = parent_finalize(struct_ident);
            quote! { unsafe { #qualified(#call_args); #parent_finalize } }
        } else {
            quote! { unsafe { #qualified(#call_args) } }
        };
        quote! {
            #[doc(hidden)]
            #[allow(
                non_snake_case,
                missing_abi,
                unused_variables,
                improper_ctypes_definitions,
                clippy::missing_safety_doc,
                clippy::not_unsafe_ptr_arg_deref
            )]
            #[unsafe(no_mangle)]
            pub extern "C" fn #ident(#recv_decl #(#inputs)*) #output {
                // SAFETY: Merge calls this through the manifest-declared
                // symbol with the raw instance pointer (instance methods)
                // and ABI-compatible arguments, exactly mirroring this
                // signature - the contract of `merge_types.json` symbols.
                #body
            }
        }
    }
}

/// The emitted items plus the manifest-identity consts, binding-path
/// checks, and export shims: what the `merge_type!` macro expands to.
///
/// `finalized`: the build script gave the type a `Finalize` in the manifest
/// (it is in [`crate::scan::EmitOut::finalized`]). Types with native fields
/// always have one.
pub fn expand(def: &Def, finalized: bool) -> proc_macro2::TokenStream {
    let Def {
        decl,
        item,
        impls,
        shims,
    } = def;
    let ident = &item.ident;
    let namespace = &decl.namespace;
    let name = &decl.name;
    let typeref_checks: Vec<_> = decl
        .type_checks
        .iter()
        .map(|tc| {
            let path = &tc.path;
            let name_check = name_assert(tc);
            quote! {
                let _ = __merge_typeref_check::<#path>;
                #name_check
            }
        })
        .collect();
    let shim_toks: Vec<_> = shims.iter().map(Shim::to_tokens).collect();
    let native_size = native_size_static(item, decl);
    let finalizer = if finalized || !decl.native_fields.is_empty() {
        if let Err(e) = reject_by_value(shims) {
            return e.to_compile_error();
        }
        finalizer_shim(ident, decl)
    } else {
        drop_check(item, decl)
    };
    let runtime_namespace = match &decl.runtime_namespace {
        Some(path) => quote!(::core::convert::AsRef::<str>::as_ref(&#path())),
        None => quote!(Self::MERGE_NAMESPACE),
    };
    let il2cpp_type = il2cpp_type(item, decl, &runtime_namespace);
    // cordl-style parent chain (`cordl_parent!`): a declared type has the
    // parent's fields as its memory prefix, so the view references the
    // runtime hands out (raw instance pointers cast to `&Self`) also span
    // the parent's view - `Deref` therefore gives every inherited method,
    // and `AsRef`/`AsMut` the explicit upcast. Skipped when the parent is
    // a bare manifest string (no Rust type to name).
    let parent = decl.parent_path.as_ref().map(|p| {
        quote! {
            #[automatically_derived]
            impl ::core::ops::Deref for #ident {
                type Target = #p;
                #[inline]
                fn deref(&self) -> &#p {
                    // The reference is a view over the GC object's field
                    // region, which begins with the parent's fields.
                    unsafe { &*::core::ptr::from_ref(self).cast::<#p>() }
                }
            }

            #[automatically_derived]
            impl ::core::ops::DerefMut for #ident {
                #[inline]
                fn deref_mut(&mut self) -> &mut #p {
                    unsafe { &mut *::core::ptr::from_mut(self).cast::<#p>() }
                }
            }

            #[automatically_derived]
            impl ::core::convert::AsRef<#p> for #ident {
                #[inline]
                fn as_ref(&self) -> &#p {
                    unsafe { &*::core::ptr::from_ref(self).cast::<#p>() }
                }
            }

            #[automatically_derived]
            impl ::core::convert::AsMut<#p> for #ident {
                #[inline]
                fn as_mut(&mut self) -> &mut #p {
                    unsafe { &mut *::core::ptr::from_mut(self).cast::<#p>() }
                }
            }
        }
    });
    quote! {
        #item

        #( #impls )*

        #parent

        // Manifest identity as inherent consts: readable from Rust (e.g. to
        // build runtime `NewType` declarations through merge-rs-ffi). The
        // expansion references no merge-rs crate, only core, std and
        // libil2cpp.
        #[automatically_derived]
        impl #ident {
            /// The manifest namespace this type was declared in.
            pub const MERGE_NAMESPACE: &'static str = #namespace;
            /// The manifest type name this type was declared with.
            pub const MERGE_NAME: &'static str = #name;

            /// The class that Merge created for this type, or `None` if
            /// there is none (yet). Found by name on the first success,
            /// then cached.
            pub fn merge_class() -> ::core::option::Option<&'static ::libil2cpp::Il2CppClass> {
                static CLASS: ::std::sync::OnceLock<&'static ::libil2cpp::Il2CppClass> =
                    ::std::sync::OnceLock::new();
                if let ::core::option::Option::Some(class) = CLASS.get() {
                    return ::core::option::Option::Some(class);
                }
                let class = ::libil2cpp::Il2CppClass::find(#runtime_namespace, Self::MERGE_NAME)?;
                ::core::option::Option::Some(*CLASS.get_or_init(|| class))
            }
        }

        #il2cpp_type

        // Every binding path the attributes referenced is existence-checked
        // here: a typo, or a cordl namespace feature left off, is a compile
        // error in the declaring crate - while the manifest emitter keeps
        // working from source text alone, without the bindings present.
        #[doc(hidden)]
        #[allow(dead_code, unused)]
        const _: () = {
            fn __merge_typeref_check<__T: ?::core::marker::Sized>() {}
            #( #typeref_checks )*
        };

        #native_size

        #finalizer

        #( #shim_toks )*
    }
}

/// Whether the type declares a `Finalize()` itself.
fn declares_finalize(decl: &Decl) -> bool {
    decl.methods
        .iter()
        .any(|m| m.name == "Finalize" && m.params.is_empty())
}

/// Give the type a `Finalize` override in the manifest (il2cpp registers
/// objects of a type with one for finalization); [`finalizer_shim`] is its
/// body. `Drop` is the only cleanup hook of such a type, so a hand-written
/// `Finalize` is rejected.
fn attach_finalizer(decl: &mut Decl, struct_ident: &Ident, shims: &[Shim]) -> syn::Result<()> {
    if declares_finalize(decl) {
        return Err(syn::Error::new_spanned(
            struct_ident,
            format!(
                "`{struct_ident}` gets its `Finalize` from the macro, which drops the \
                 instance; put the cleanup in `impl Drop for {struct_ident}`, outside the block"
            ),
        ));
    }
    reject_by_value(shims)?;
    decl.generated_finalizer = true;
    decl.methods.push(Method {
        name: "Finalize".to_string(),
        return_ty: "void".to_string(),
        params: Vec::new(),
        // `protected override void Finalize()`
        flags: i64::from(
            METHOD_ATTRIBUTE_FAMILY | METHOD_ATTRIBUTE_VIRTUAL | METHOD_ATTRIBUTE_HIDE_BY_SIG,
        ),
        iflags: 0,
        symbol: Some(symbol(&decl.name, "Finalize")),
        overrides: Some("System.Object::Finalize".to_string()),
        rust_ident: "Finalize".to_string(),
        custom_attributes: Vec::new(),
        property_attributes: Vec::new(),
    });
    Ok(())
}

/// A by-value shim would `ptr::read` the instance and drop that copy, and
/// the finalizer would then drop the same instance again.
fn reject_by_value(shims: &[Shim]) -> syn::Result<()> {
    match shims.iter().find(|s| s.recv == Recv::Value) {
        Some(shim) => Err(syn::Error::new(
            shim.sig.ident.span(),
            "a type with native fields or a `Drop` impl cannot take `self` by value: the \
             call would drop an instance the GC still owns; use `&self` or `&mut self`",
        )),
        None => Ok(()),
    }
}

impl Def {
    /// Give a type without native fields a finalizer, because it or its
    /// parent implements `Drop`. The scanner calls this: the `impl` is
    /// outside the block, so the block alone does not show it.
    pub(crate) fn finalize(&mut self) -> syn::Result<()> {
        if self.decl.value_type {
            return Err(syn::Error::new_spanned(
                &self.item.ident,
                "`Drop` on a value type never runs: il2cpp copies values freely and does not \
                 finalize them; make it a `class`",
            ));
        }
        if !self.item.generics.params.is_empty() {
            return Err(syn::Error::new_spanned(
                &self.item.ident,
                "a generic type cannot implement `Drop`: its finalizer needs one exported symbol",
            ));
        }
        attach_finalizer(&mut self.decl, &self.item.ident, &self.shims)
    }
}

/// Call the `Finalize` of the parent on `_this`, as the C# compiler does at
/// the end of every `~Foo()`.
fn parent_finalize(struct_ident: &Ident) -> proc_macro2::TokenStream {
    quote! {
        // The parent of the declared class, not of the instance's, which may
        // be a subclass.
        if let ::core::option::Option::Some(__parent) =
            <#struct_ident>::merge_class().and_then(|__class| __class.parent())
            && let ::core::result::Result::Ok(__finalize) =
                __parent.find_method_unchecked("Finalize", 0)
        {
            // Like the runtime, ignore what a finalizer throws.
            let _ = __finalize.invoke_raw(_this, &mut []);
        }
    }
}

/// The body of the manifest's `Finalize`: drops the instance as a Rust
/// value (its own `Drop` impl if it has one, then its fields), then calls
/// the parent's `Finalize`: the finalizer of a C# parent, or the `Drop` of a
/// declared one.
fn finalizer_shim(struct_ident: &Ident, decl: &Decl) -> proc_macro2::TokenStream {
    let fields = decl
        .native_fields
        .iter()
        .map(|f| Ident::new(f, Span::call_site()));
    let sym = Ident::new(&symbol(&decl.name, "Finalize"), Span::call_site());
    let parent_finalize = parent_finalize(struct_ident);
    quote! {
        #[doc(hidden)]
        #[allow(non_snake_case, clippy::not_unsafe_ptr_arg_deref)]
        #[unsafe(no_mangle)]
        pub extern "C" fn #sym(_this: *mut ::core::ffi::c_void) {
            // SAFETY: il2cpp's finalizer thread calls this once the object
            // is unreachable, with the raw instance pointer. The native
            // fields are zeroed afterwards, a state they must accept, so
            // finalizing again (`ReRegisterForFinalize`) does not drop
            // their old values twice.
            unsafe {
                let __this = _this.cast::<#struct_ident>();
                ::core::ptr::drop_in_place(__this);
                #( ::core::ptr::write_bytes(::core::ptr::addr_of_mut!((*__this).#fields), 0, 1); )*
                #parent_finalize
            }
        }
    }
}

/// For a type the build script gave no finalizer: a compile error if the
/// compiler knows it needs dropping after all (the scanner reads source
/// text, so it misses an `impl Drop` that another macro writes, or a parent
/// from another crate), instead of a `Drop` that silently never runs.
fn drop_check(item: &ItemStruct, decl: &Decl) -> proc_macro2::TokenStream {
    if decl.value_type || !item.generics.params.is_empty() {
        return quote! {};
    }
    let ident = &item.ident;
    let message = format!(
        "`{ident}` or its parent implements `Drop`, but the build script gave `{ident}` no \
         finalizer to run it. Call `mergegen::emit_manifests` from build.rs, and write \
         `impl Drop for {ident}` (it may be empty) directly in a file under src"
    );
    // The parent is in a `ManuallyDrop`, so ask about it separately.
    let parent = decl.parent_path.iter();
    quote! {
        const _: () = ::core::assert!(
            !::core::mem::needs_drop::<#ident>() #( && !::core::mem::needs_drop::<#parent>() )*,
            #message
        );
    }
}

/// The exported `int32` Merge reads as the native tail's size (the
/// manifest's `sizeOffsetSymbol`): everything past the last il2cpp field,
/// alignment padding included, so il2cpp allocates every byte `&Self`
/// spans. Only the compiler knows these sizes, hence a symbol rather than
/// a number in the manifest.
fn native_size_static(
    item: &ItemStruct,
    decl: &crate::model::Decl,
) -> Option<proc_macro2::TokenStream> {
    let symbol = decl.size_offset_symbol.as_ref()?;
    let syn::Fields::Named(named) = &item.fields else {
        return None;
    };
    let first_native = named.named.iter().position(|f| {
        f.ident
            .as_ref()
            .is_some_and(|i| decl.native_fields.contains(&i.to_string()))
    })?;
    // The layout prefix guarantees an il2cpp field (at least the parent)
    // before the tail.
    let last = &named.named[first_native.checked_sub(1)?];
    let (last_ident, last_ty) = (last.ident.as_ref()?, &last.ty);
    let ident = &item.ident;
    let sym = Ident::new(symbol, Span::call_site());
    Some(quote! {
        #[doc(hidden)]
        #[allow(non_upper_case_globals)]
        #[unsafe(no_mangle)]
        pub static #sym: i32 = {
            let managed_end = ::core::mem::offset_of!(#ident, #last_ident)
                + ::core::mem::size_of::<#last_ty>();
            (::core::mem::size_of::<#ident>() - managed_end) as i32
        };
    })
}
