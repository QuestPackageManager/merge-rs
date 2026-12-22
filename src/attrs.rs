//! Parsing of `#[name(key = value, ...)]` attribute lists.
//!
//! Unlike token-emitting derive helpers, everything here resolves to
//! concrete Rust values at parse time: the manifest is written by a build
//! script that never type-checks the crate, so attribute expressions must
//! be evaluable from the tokens alone (`16`, `0x6 | 0x80`, `-1`). Type-ref
//! options may also hold Rust paths (`crate::UnityEngine::Transform`), kept
//! as expressions for [`crate::parse::path_to_ref_string`] to translate.

use syn::ext::IdentExt;
use syn::parse::{Parse, ParseStream};
use syn::punctuated::Punctuated;
use syn::spanned::Spanned;
use syn::{Expr, ExprArray, ExprLit, ExprPath, Ident, Lit, LitInt, Token};

/// One evaluated attribute value.
#[derive(Clone, Debug)]
pub enum Value {
    Str(String),
    Bool(bool),
    Num(i64),
    /// A Rust path used as a type reference (`parent = crate::Ns::Type`).
    Path(ExprPath),
    /// An integer expression held unevaluated: it may name flags
    /// (`flags = hidebysig | 0x100`), resolved by
    /// [`Kvs::take_int_with_names`] where the names are known.
    Expr(Expr),
    /// A `|`-separated list of flag names and literals (`virtual | 0x100`)
    /// that never parses as a Rust expression (the names are keywords),
    /// captured by [`FlagList`].
    FlagList(FlagList),
    /// Raw array elements: string literals or paths, typed at take time.
    Array(ExprArray),
}

struct Kv {
    key: Ident,
    /// Span of the value expression, for diagnostics on parse failures.
    span: proc_macro2::Span,
    value: Value,
}

/// One parsed attribute argument: `key = value`, or a bare positional
/// value (only the leading run of bare values is meaningful, e.g.
/// `#[merge("Assembly", "Namespace", ...)]`).
enum Entry {
    Pair(Kv),
    Positional {
        span: proc_macro2::Span,
        value: Value,
    },
    /// A bare keyword option (`virtual`, `final`, ...): a single word
    /// delimited by the list end or a comma. Reserved words are tokens but
    /// never parse as expressions, so they cannot be pairs or positionals.
    Flag(Ident),
}

/// Classify an expression as an attribute value.
fn classify(expr: &Expr) -> syn::Result<Value> {
    Ok(match expr {
        Expr::Lit(ExprLit {
            lit: Lit::Str(s), ..
        }) => Value::Str(s.value()),
        Expr::Lit(ExprLit {
            lit: Lit::Bool(b), ..
        }) => Value::Bool(b.value()),
        Expr::Path(p) => Value::Path(p.clone()),
        Expr::Array(a) => Value::Array(a.clone()),
        other => match eval_int_expr(other) {
            Ok(n) => Value::Num(n),
            // Not constant on its own: keep it for a flag-aware take
            // (`flags = virtual | 0x100`), or report at take time.
            Err(_) => Value::Expr(other.clone()),
        },
    })
}

/// A `|`-separated list of bare terms: any word (including keywords like
/// `virtual`) or an integer literal expression.
#[derive(Clone, Debug)]
pub struct FlagList {
    pub terms: Vec<(Option<Ident>, Expr)>,
}

impl Parse for FlagList {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let mut terms = Vec::new();
        loop {
            let ahead = input.fork();
            let name = Ident::parse_any(&ahead).ok().filter(|id| *id != "_");
            if let Some(name) = name {
                syn::parse::discouraged::Speculative::advance_to(input, &ahead);
                terms.push((Some(name), syn::parse_quote!(0)));
            } else {
                terms.push((None, input.parse()?));
            }
            if input.parse::<Token![|]>().is_err() {
                return Ok(Self { terms });
            }
        }
    }
}

impl Parse for Entry {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        // `type` is a keyword, so parse keys with syn's "any identifier",
        // backtracking when the `=` does not follow (a bare positional).
        let ahead = input.fork();
        let is_pair = match Ident::parse_any(&ahead) {
            // A lone `_` is not a key.
            Ok(key) if key != "_" => ahead.parse::<Token![=]>().is_ok(),
            _ => false,
        };
        if is_pair {
            let key = Ident::parse_any(input)?;
            input.parse::<Token![=]>()?;
            // Flag names are keywords, which never parse as expressions;
            // on a failure that a `|`-separated flag list explains, retry
            // as one (`flags = virtual | 0x100`).
            let span = input.span();
            let value = match input.parse::<Expr>() {
                Ok(expr) => classify(&expr)?,
                Err(expr_err) => match input.parse::<FlagList>() {
                    Ok(list) => Value::FlagList(list),
                    Err(_) => return Err(expr_err),
                },
            };
            return Ok(Entry::Pair(Kv { key, span, value }));
        }
        // A bare word, `virtual` or `final`: a flag keyword.
        let ahead = input.fork();
        if let Ok(word) = Ident::parse_any(&ahead)
            && (ahead.is_empty() || ahead.peek(Token![,]))
        {
            // `Ident::parse_any`: flag words like `virtual` are keywords.
            let _ = Ident::parse_any(input)?;
            return Ok(Entry::Flag(word));
        }
        let expr: Expr = input.parse()?;
        Ok(Entry::Positional {
            span: expr.span(),
            value: classify(&expr)?,
        })
    }
}

/// The parsed entries of one or more attributes with the same name.
/// `take_*` consumes a key; whatever remains after all takes is rejected,
/// so typos are errors.
pub struct Kvs {
    entries: Vec<Entry>,
    /// Keys already consumed through an alias (`inherits` -> `parent`).
    used: Vec<String>,
}

impl Kvs {
    /// Collect every `#[name(...)]` attribute on an item into one set.
    pub fn collect(attrs: &[syn::Attribute], name: &str) -> syn::Result<Self> {
        let mut entries = Vec::new();
        for attr in attrs {
            if !attr.path().is_ident(name) {
                continue;
            }
            match &attr.meta {
                // A bare `#[name]` (or `#[name = ...]`, caught by
                // reject_remaining's caller) carries no options.
                syn::Meta::List(_) => {
                    let nested =
                        attr.parse_args_with(Punctuated::<Entry, Token![,]>::parse_terminated)?;
                    entries.extend(nested);
                }
                syn::Meta::Path(_) => {}
                syn::Meta::NameValue(nv) => {
                    return Err(syn::Error::new_spanned(
                        nv,
                        format!("`{name}` takes options in parentheses, e.g. `{name}(..)`"),
                    ));
                }
            }
        }
        for i in 0..entries.len() {
            for j in (i + 1)..entries.len() {
                if let (Entry::Pair(a), Entry::Pair(b)) = (&entries[i], &entries[j])
                    && a.key == b.key
                {
                    return Err(syn::Error::new(
                        b.key.span(),
                        format!("duplicate `{}` option", a.key),
                    ));
                }
            }
        }
        Ok(Self {
            entries,
            used: Vec::new(),
        })
    }

    /// Pop string values in source order: `#[merge("Assembly", "Ns", ...)]`.
    /// Only the leading run of bare values counts; a bare value after any
    /// `key = value` pair is an error at `reject_remaining` time.
    pub fn take_positional_strings(&mut self) -> syn::Result<Vec<String>> {
        let mut out = Vec::new();
        while let Some(Entry::Positional { value, span }) = self.entries.first() {
            match value {
                Value::Str(s) => out.push(s.clone()),
                _ => {
                    return Err(syn::Error::new(
                        *span,
                        "positional options must be string literals",
                    ));
                }
            }
            self.entries.remove(0);
        }
        Ok(out)
    }

    /// Consume every bare keyword option, in order (validated by the
    /// caller against its flag table).
    pub fn take_flag_words(&mut self) -> Vec<Ident> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < self.entries.len() {
            if matches!(self.entries[i], Entry::Flag(_)) {
                if let Entry::Flag(id) = self.entries.remove(i) {
                    out.push(id);
                }
            } else {
                i += 1;
            }
        }
        out
    }

    /// Record an alias use (`inherits` for `parent`) so a later take of the
    /// canonical key cannot double up.
    pub fn mark_used(&mut self, key: &str) {
        self.used.push(key.to_string());
    }

    fn take(&mut self, key: &str) -> syn::Result<Option<Kv>> {
        if self.used.iter().any(|k| k == key) {
            return Err(syn::Error::new(
                proc_macro2::Span::call_site(),
                format!("`{key}` is set twice (also via an alias)"),
            ));
        }
        let pos = self.entries.iter().position(|e| match e {
            Entry::Pair(kv) => kv.key == key,
            Entry::Positional { .. } | Entry::Flag(_) => false,
        });
        let Some(pos) = pos else {
            return Ok(None);
        };
        let kv = match self.entries.remove(pos) {
            Entry::Pair(kv) => kv,
            // `take` only positions Pair entries.
            Entry::Positional { .. } | Entry::Flag(_) => unreachable!(),
        };
        Ok(Some(kv))
    }

    fn take_of<T>(
        &mut self,
        key: &str,
        expected: &str,
        f: impl FnOnce(Value) -> Option<T>,
    ) -> syn::Result<Option<T>> {
        match self.take(key)? {
            Some(kv) => match f(kv.value) {
                Some(v) => Ok(Some(v)),
                None => Err(syn::Error::new(
                    kv.key.span(),
                    format!("`{key}` must be {expected}"),
                )),
            },
            None => Ok(None),
        }
    }

    pub fn take_str(&mut self, key: &str) -> syn::Result<Option<String>> {
        Ok(self.take_str_span(key)?.map(|(s, _)| s))
    }

    /// Like [`Self::take_str`], additionally returning the value's span.
    pub fn take_str_span(&mut self, key: &str) -> syn::Result<Option<(String, proc_macro2::Span)>> {
        match self.take(key)? {
            Some(kv) => match kv.value {
                Value::Str(s) => Ok(Some((s, kv.span))),
                _ => Err(syn::Error::new(
                    kv.key.span(),
                    format!("`{key}` must be a string literal"),
                )),
            },
            None => Ok(None),
        }
    }

    /// A type reference: a string literal, or a Rust path translated by
    /// `path` (`crate::UnityEngine::Transform` -> `"UnityEngine.Transform"`).
    pub fn take_typeref_with(
        &mut self,
        key: &str,
        path: &mut dyn FnMut(&ExprPath) -> syn::Result<String>,
    ) -> syn::Result<Option<String>> {
        match self.take(key)? {
            Some(kv) => match kv.value {
                Value::Str(s) => Ok(Some(s)),
                Value::Path(p) => Ok(Some(path(&p)?)),
                _ => Err(syn::Error::new(
                    kv.key.span(),
                    format!("`{key}` must be a string literal or a Rust path"),
                )),
            },
            None => Ok(None),
        }
    }

    /// An array of type references: each element a string literal or path.
    pub fn take_typeref_array_with(
        &mut self,
        key: &str,
        path: &mut dyn FnMut(&ExprPath) -> syn::Result<String>,
    ) -> syn::Result<Option<Vec<String>>> {
        match self.take(key)? {
            Some(kv) => match kv.value {
                Value::Array(arr) => {
                    let mut out = Vec::new();
                    for elem in &arr.elems {
                        match elem {
                            Expr::Lit(ExprLit {
                                lit: Lit::Str(s), ..
                            }) => out.push(s.value()),
                            Expr::Path(p) => out.push(path(p)?),
                            other => {
                                return Err(syn::Error::new_spanned(
                                    other,
                                    format!(
                                        "`{key}` must be an array of string literals or Rust paths"
                                    ),
                                ));
                            }
                        }
                    }
                    Ok(Some(out))
                }
                _ => Err(syn::Error::new(
                    kv.key.span(),
                    format!("`{key}` must be an array of string literals or Rust paths"),
                )),
            },
            None => Ok(None),
        }
    }

    /// A Rust path, kept as written (`crate::names::namespace`).
    pub fn take_path(&mut self, key: &str) -> syn::Result<Option<ExprPath>> {
        self.take_of(key, "a Rust path", |v| match v {
            Value::Path(p) => Some(p),
            _ => None,
        })
    }

    pub fn take_bool(&mut self, key: &str) -> syn::Result<Option<bool>> {
        self.take_of(key, "`true` or `false`", |v| match v {
            Value::Bool(b) => Some(b),
            _ => None,
        })
    }

    pub fn take_int(&mut self, key: &str) -> syn::Result<Option<i64>> {
        self.take_of(key, "an integer literal expression", |v| match v {
            Value::Num(n) => Some(n),
            _ => None,
        })
    }

    /// An integer option that also resolves bare names from `names`
    /// (`flags = virtual | final`); plain literal expressions work too.
    pub fn take_int_with_names(
        &mut self,
        key: &str,
        names: &[(&str, u32)],
    ) -> syn::Result<Option<i64>> {
        let Some(kv) = self.take(key)? else {
            return Ok(None);
        };
        let path_expr;
        let expr = match &kv.value {
            Value::Num(n) => return Ok(Some(*n)),
            Value::Path(p) => {
                path_expr = Expr::Path(p.clone());
                &path_expr
            }
            Value::Expr(e) => e,
            Value::FlagList(list) => {
                let mut acc: Option<i64> = None;
                for (name, expr) in &list.terms {
                    let bit = match name {
                        Some(name) => names
                            .iter()
                            .find(|(n, _)| name == *n)
                            .map(|(_, b)| i64::from(*b))
                            .ok_or_else(|| {
                                syn::Error::new(
                                    name.span(),
                                    format!(
                                        "unknown flag `{name}`; expected one of {}",
                                        names
                                            .iter()
                                            .map(|(n, _)| *n)
                                            .collect::<Vec<_>>()
                                            .join(", ")
                                    ),
                                )
                            })?,
                        None => eval_int_expr_with(expr, names)
                            .map_err(|e| syn::Error::new(expr.span(), format!("`{key}`: {e}")))?,
                    };
                    acc = Some(acc.map_or(bit, |a| a | bit));
                }
                return Ok(acc);
            }
            _ => {
                return Err(syn::Error::new(
                    kv.key.span(),
                    format!(
                        "`{key}` must be an integer literal expression or `|`-joined {key} names"
                    ),
                ));
            }
        };
        eval_int_expr_with(expr, names)
            .map(Some)
            .map_err(|e| syn::Error::new(kv.span, format!("`{key}`: {e}")))
    }

    /// The tri-state `symbol` option: `None` unspecified, `Some(None)` for
    /// `symbol = false` (declaration-only), `Some(Some(name))` explicit.
    pub fn take_symbol(&mut self, key: &str) -> syn::Result<Option<Option<String>>> {
        match self.take(key)? {
            Some(kv) => match kv.value {
                Value::Str(s) => Ok(Some(Some(s))),
                Value::Bool(false) => Ok(Some(None)),
                _ => Err(syn::Error::new(
                    kv.key.span(),
                    format!("`{key}` must be a string literal or `false`"),
                )),
            },
            None => Ok(None),
        }
    }

    /// Error on any option that was not taken.
    pub fn reject_remaining(&self, attr_name: &str, allowed: &[&str]) -> syn::Result<()> {
        match self.entries.first() {
            Some(Entry::Pair(kv)) => Err(syn::Error::new(
                kv.key.span(),
                format!(
                    "unknown `{attr_name}` option `{}`; expected one of {}",
                    kv.key,
                    allowed.join(", ")
                ),
            )),
            Some(Entry::Positional { span, .. }) => Err(syn::Error::new(
                *span,
                format!("`{attr_name}` positional options must come before `key = value` options"),
            )),
            Some(Entry::Flag(word)) => Err(syn::Error::new(
                word.span(),
                format!(
                    "unknown `{attr_name}` option `{word}`; expected one of {} (flags may \
                     also be bare words where allowed)",
                    allowed.join(", ")
                ),
            )),
            None => Ok(()),
        }
    }
}

/// Evaluate an integer expression from tokens only: literals (any radix),
/// parentheses, unary `-`/`!`, and `+ - * / % & | ^ << >>`. Anything needing
/// name resolution (consts, generics) is rejected - a build script has no
/// type checker.
pub fn eval_int_expr(expr: &Expr) -> syn::Result<i64> {
    eval_int_expr_with(expr, &[])
}

/// [`eval_int_expr`] extended with a name table: single-segment paths in
/// `names` evaluate to their bits, so `virtual | final` is evaluable from
/// tokens alone.
pub fn eval_int_expr_with(expr: &Expr, names: &[(&str, u32)]) -> syn::Result<i64> {
    Ok(match expr {
        Expr::Lit(ExprLit {
            lit: Lit::Int(i), ..
        }) => parse_lit_int(i)?,
        Expr::Path(p) if !names.is_empty() => {
            let word = p
                .path
                .get_ident()
                .ok_or_else(|| syn::Error::new_spanned(p, "flag names must be single words"))?;
            let (_, bit) = names.iter().find(|(n, _)| word == *n).ok_or_else(|| {
                syn::Error::new(
                    p.span(),
                    format!(
                        "unknown flag `{word}`; expected one of {}",
                        names.iter().map(|(n, _)| *n).collect::<Vec<_>>().join(", ")
                    ),
                )
            })?;
            i64::from(*bit)
        }
        Expr::Paren(e) => eval_int_expr_with(&e.expr, names)?,
        Expr::Group(e) => eval_int_expr_with(&e.expr, names)?,
        Expr::Unary(e) => {
            let v = eval_int_expr_with(&e.expr, names)?;
            match e.op {
                syn::UnOp::Neg(_) => v.wrapping_neg(),
                syn::UnOp::Not(_) => !v,
                _ => return Err(syn::Error::new_spanned(e, "unsupported unary operator")),
            }
        }
        Expr::Binary(e) => {
            let l = eval_int_expr_with(&e.left, names)?;
            let r = eval_int_expr_with(&e.right, names)?;
            use syn::BinOp;
            match e.op {
                BinOp::Add(_) => l.wrapping_add(r),
                BinOp::Sub(_) => l.wrapping_sub(r),
                BinOp::Mul(_) => l.wrapping_mul(r),
                BinOp::Div(_) => l.wrapping_div(r),
                BinOp::Rem(_) => l.wrapping_rem(r),
                BinOp::BitAnd(_) => l & r,
                BinOp::BitOr(_) => l | r,
                BinOp::BitXor(_) => l ^ r,
                BinOp::Shl(_) => l.wrapping_shl(r as u32),
                BinOp::Shr(_) => l.wrapping_shr(r as u32),
                _ => return Err(syn::Error::new_spanned(e, "unsupported binary operator")),
            }
        }
        other => {
            return Err(syn::Error::new_spanned(
                other,
                "manifest values must be literal expressions",
            ));
        }
    })
}

/// Parse an integer literal of any radix (`16`, `0x10`, `0b101`, `1_000`).
fn parse_lit_int(lit: &LitInt) -> syn::Result<i64> {
    let text = lit.to_string();
    let (radix, digits) = match text.get(..2) {
        Some(p) if p.eq_ignore_ascii_case("0x") => (16, &text[2..]),
        Some(p) if p.eq_ignore_ascii_case("0b") => (2, &text[2..]),
        Some(p) if p.eq_ignore_ascii_case("0o") => (8, &text[2..]),
        _ => (10, text.as_str()),
    };
    let digits: String = digits
        .chars()
        .filter(|c| *c != '_')
        .take_while(|c| c.is_ascii_hexdigit())
        .collect();
    u64::from_str_radix(&digits, radix)
        .map(|v| v as i64)
        .map_err(|e| syn::Error::new(lit.span(), format!("integer literal out of range: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eval(tokens: &str) -> i64 {
        eval_int_expr(&syn::parse_str(tokens).unwrap()).unwrap()
    }

    #[test]
    fn literals_and_expressions() {
        assert_eq!(eval("16"), 16);
        assert_eq!(eval("0x6 | 0x80"), 0x86);
        assert_eq!(eval("0x0006 | 0x0080 | 0x0100"), 0x186);
        assert_eq!(eval("(0x6 | 0x80) & 0xff"), 0x86);
        assert_eq!(eval("1_000"), 1000);
        assert_eq!(eval("0b101"), 5);
        assert_eq!(eval("0o17"), 15);
        assert_eq!(eval("-2"), -2);
        assert_eq!(eval("1 << 4"), 16);
    }

    #[test]
    fn rejects_names() {
        // Const paths cannot be evaluated without type information (a bare
        // path is a type reference instead, never a number).
        let e: syn::Expr = syn::parse_str("MY_FLAG").unwrap();
        // It parses as a Path value; only eval_int_expr rejects it.
        match e {
            syn::Expr::Path(_) => {}
            _ => panic!("expected path"),
        }
        assert!(eval_int_expr(&syn::parse_str("1 + MY_FLAG").unwrap()).is_err());
    }
}
