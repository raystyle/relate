//! The crate's one `cfg(test)` predicate: the guards that must not look
//! inside test-only code (double public path, duplicate report, invariant
//! inventory) all judge an attribute through here.

use syn::punctuated::Punctuated;
use syn::{Attribute, Meta, Token};

/// Whether a `cfg` predicate holds only under `cfg(test)`: `test` itself,
/// or an `all(..)` with such a member. `not(..)`/`any(..)` never do.
pub(crate) fn test_only(meta: &Meta) -> bool {
    match meta {
        Meta::Path(p) => p.is_ident("test"),
        Meta::List(list) if list.path.is_ident("all") => list
            .parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)
            .is_ok_and(|members| members.iter().any(test_only)),
        _ => false,
    }
}

/// Whether an attribute's meta is a `cfg` that holds only under
/// `cfg(test)`. A meta that is not a `cfg` list is `false`; an unreadable
/// `cfg` predicate is an error (the tree says something we cannot decide).
pub(crate) fn cfg_is_test_only(meta: &Meta) -> Result<bool, String> {
    match meta {
        Meta::List(list) if list.path.is_ident("cfg") => list
            .parse_args::<Meta>()
            .map(|predicate| test_only(&predicate))
            .map_err(|e| format!("unreadable cfg predicate: {e}")),
        _ => Ok(false),
    }
}

/// Whether the attributes carry a test-only `cfg`.
pub(crate) fn is_cfg_test(attrs: &[Attribute]) -> Result<bool, String> {
    for attribute in attrs {
        if cfg_is_test_only(&attribute.meta)? {
            return Ok(true);
        }
    }
    Ok(false)
}
