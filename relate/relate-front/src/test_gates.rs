//! The front's shared preview-gate test helpers (ADR-0371 / ADR-0756):
//! the one closed-side spelling every per-gate test asserts through,
//! and the closed-then-enabled pair the gate suites repeat — never a
//! per-test restatement.

use crate::parse_and_lower_statement_with_preview;
use relate_core::{PreviewFeature, PreviewFeatures, PREVIEW_ENV_VAR};

/// The closed side of one preview gate: `query` must fail closed with
/// the row's single-spelling disabled text — the opt-in error for a
/// listed row, the row's own sentence for a hidden one. Only a hidden
/// row's closed form must additionally teach nothing: a listed row's
/// opt-in error names the opt-in by design.
pub(crate) fn assert_preview_gate_closed(query: &str, feature: PreviewFeature) {
    let expected = relate_core::preview_feature_disabled_text(feature);
    // The match, not `expect_err`: the lowered statement is not `Debug`.
    let error = match parse_and_lower_statement_with_preview(query, PreviewFeatures::none()) {
        Ok(_) => panic!("a gated query unexpectedly lowered without the opt-in"),
        Err(error) => error.to_string(),
    };
    assert!(error.contains(&expected), "{query}: {error}");
    if feature.is_hidden() {
        // The hidden row's closed form teaches nothing — the same
        // both-halves oracle the core's gate test enforces: neither the
        // opt-in spelling nor the scope's own name.
        assert!(
            !error.contains(PREVIEW_ENV_VAR),
            "{query}: the closed form must not teach the opt-in: {error}"
        );
        assert!(
            !error.contains(feature.kebab_name()),
            "{query}: the closed form must not name the hidden scope: {error}"
        );
    }
}

/// The closed-then-enabled pair (ADR-0756): closed through
/// [`assert_preview_gate_closed`], then the same query lowers behind
/// the registry's fixture set — the enabled set no name-resolved source
/// can produce, so the enabled path stays tested for the reopening.
pub(crate) fn assert_closed_then_enabled(query: &str, feature: PreviewFeature) {
    assert_preview_gate_closed(query, feature);
    let enabled = PreviewFeatures::none().with_feature(feature);
    parse_and_lower_statement_with_preview(query, enabled)
        .unwrap_or_else(|e| panic!("{query}: the gated entry must lower behind its feature: {e}"));
}
