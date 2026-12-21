//! The distributed slices the derive macros register into.
//!
//! Every `#[derive(CustomType)]` type contributes one [`TypeSchema`] to
//! [`TYPES`]; every `#[merge_method]` in a `#[merge_impl]` block contributes
//! one [`MethodRegistration`] to [`METHODS`]. Registration is purely
//! link-time (linkme distributed slices): nothing runs, so the data is
//! available at build time to the emit step in [`crate::manifest`].

use linkme::distributed_slice;

use crate::schema::{MethodRegistration, TypeSchema};

/// All custom types declared with `#[derive(CustomType)]`.
#[distributed_slice]
pub static TYPES: [TypeSchema] = [..];

/// All methods declared with `#[merge_method]` inside `#[merge_impl]`.
#[distributed_slice]
pub static METHODS: [MethodRegistration] = [..];
