//! The `OPTIONS` literal-key check, compile-time (REL8-1843): live
//! 2026.10.1 rejects a non-admitted key before any value expression is
//! evaluated (`Invalid input 'indexProvider' for 'OPTIONS'. Expected
//! 'indexConfig'.`), so an absent parameter in a value slot never
//! pre-empts the syntax-class answer. The allowlist and its message are
//! relate-core's; the executor's resolution keeps its own guard (the
//! parameter form resolves at execution time and is checked there).

use relate_error::EngineError;
use relate_parser::Clause;

/// A literal `OPTIONS` key outside the allowlist is the front end's
/// `SyntaxError` (probed 2026-12-10), ahead of lowering and the
/// admission gates.
pub fn validate_options_keys(clauses: &[Clause]) -> Result<(), EngineError> {
    for clause in clauses {
        for form in relate_parser::catalog_options_forms(clause) {
            if let Some(entries) = form.literal() {
                if let Some((key, _)) = entries.iter().find(|(key, _)| {
                    !relate_core::ce_messages::ADMITTED_OPTION_KEYS.contains(&key.as_str())
                }) {
                    return Err(EngineError::semantic(
                        relate_error::ErrorKind::InvalidClauseComposition,
                        relate_core::ce_messages::rejected_option_key_message(key),
                    )
                    .located(clause_span(clause)));
                }
            }
        }
    }
    Ok(())
}

/// The clause's own span (the key is a bare name — it carries none).
fn clause_span(clause: &Clause) -> Option<relate_model::Span> {
    relate_model::HasSpan::span(clause)
}
