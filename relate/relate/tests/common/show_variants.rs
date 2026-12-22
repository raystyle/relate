//! The graph-type display-variant suites' shared fixtures.

use super::fixtures::gated_connection;
use super::rows::scalar_one;

use relate::{OpenOptions, PreviewFeature};

/// The graph-type preview features the display-variant suites declare
/// their fixtures with (ADR-0756: all four scopes are hidden — no
/// preview source can name them — so the set is built from the
/// registry's own constructor, the one opt-in).
/// Every open that must run these fixtures carries it, including
/// directory stores.
const SHOW_VARIANTS_FEATURES: &[PreviewFeature] = &[
    PreviewFeature::GraphTypeOptProps,
    PreviewFeature::GraphTypeDefaultValues,
    PreviewFeature::GraphTypeImpliedLabels,
    PreviewFeature::GraphTypeShowVariants,
];

/// The suites' fixtures as the typed open option ([`super::fixtures::preview_options`]
/// over the list above) — the spelling a directory-store open carries.
pub fn show_variants_options() -> OpenOptions {
    super::fixtures::preview_options(SHOW_VARIANTS_FEATURES)
}

/// The graph-type display-variant suites' shared gated connection.
pub fn show_variants_connection() -> relate::Connection {
    gated_connection(SHOW_VARIANTS_FEATURES)
}

/// The printed shape of an engine graph-type specification: no backticks,
/// no generated `constraint_<hash>` names, no line breaks.
pub fn printed_spec(spec: &str) -> String {
    let flat = spec.replace(['`', '\n'], "");
    let mut out = String::new();
    let mut rest = flat.as_str();
    while let Some(at) = rest.find("CONSTRAINT constraint_") {
        out.push_str(&rest[..at]);
        out.push_str("CONSTRAINT ");
        let name = &rest[at + "CONSTRAINT constraint_".len()..];
        let end = name.find(' ').expect("a generated name ends in a space");
        rest = &name[end + 1..];
    }
    out.push_str(rest);
    out
}

/// `SHOW CURRENT GRAPH TYPE <variant>`'s specification, [`printed_spec`]-shaped.
pub fn show_spec(c: &mut relate::Connection, variant: &str) -> String {
    let relate::Value::String(spec) = scalar_one(c, &format!("SHOW CURRENT GRAPH TYPE {variant}"))
    else {
        panic!("expected a specification string");
    };
    printed_spec(&spec)
}
