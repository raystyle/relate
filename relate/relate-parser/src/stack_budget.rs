//! The joint host-stack budget of the parser's nesting counters (ADR-0982).
//!
//! The wasm surface has no worker thread, so the parser and everything after
//! it recurse on the host's call stack (about 984 KB measured in Node and a
//! Chromium main thread). The ADR-0257 depth cap counts levels, but a level
//! of a statement body costs several times a level of an expression, so a
//! cap of 500 levels overflows on wasm well below 500 for the body-shaped
//! constructs, and a mix of the two overflows below either cap alone.
//!
//! Each nesting counter therefore adds a weight, in half-kilobyte units of
//! host stack, to one running total, and a nest is refused with the same
//! typed nesting error once the total would pass the budget. The weights
//! below are the one table; the measurement that produced them is in the
//! ADR and is re-run in CI on the shipped bundle against half of the smallest
//! supported host stack.

// The weights are charged per construct, once: a subquery body is entered
// through several counters at once, so only the counter that owns a
// construct's cost carries a weight and the others carry none. The measured
// per-level cost of each construct is in the ADR; each weight rounds it up.

/// One expression nesting level (parenthesis, function call, CASE, map, ...).
pub(crate) const EXPR_WEIGHT: u32 = 5;
/// One statement-body level (CALL / EXISTS / COUNT / COLLECT / WHEN and
/// FOREACH bodies): the ADR's one body weight. It sits above the measured
/// 4.2-5.2 KB of the dearest body level (COUNT, COLLECT) so every body keeps
/// the reserved headroom, though a FOREACH level measures only 3.5 KB; an
/// EXISTS, COUNT or COLLECT level also pays its own expression level.
pub(crate) const BODY_WEIGHT: u32 = 13;
/// Extra units for the right operand of `IN` and of the string predicates
/// (`STARTS WITH`, `ENDS WITH`, `CONTAINS`, `=~`): their suffix frame sits
/// between each pair of nested levels and is the dearest expression path
/// after pattern comprehensions.
pub(crate) const COMPARISON_RHS_WEIGHT: u32 = 1;
/// Extra units for a pattern comprehension level: its pattern reader and
/// speculative gates make it the dearest expression-shaped level.
pub(crate) const PATTERN_COMPREHENSION_WEIGHT: u32 = 3;
/// One clause nesting level: carried by [`BODY_WEIGHT`].
pub(crate) const CLAUSE_WEIGHT: u32 = 0;
/// One nested statement level: carried by [`BODY_WEIGHT`].
pub(crate) const STATEMENT_WEIGHT: u32 = 0;
/// One pattern-element label / type nesting level.
pub(crate) const PATTERN_ELEMENT_WEIGHT: u32 = 1;

/// The wasm budget: half of the measured host stack, 480 KB of 0.5 KB units.
pub(crate) const WASM_BUDGET_UNITS: u32 = 960;

/// The budget [`crate::lexer::ParseOptions::default`] carries: the wasm
/// budget on `wasm32`, none elsewhere (the ADR-0257 cap alone).
pub(crate) const DEFAULT_BUDGET_UNITS: Option<u32> = if cfg!(target_arch = "wasm32") {
    Some(WASM_BUDGET_UNITS)
} else {
    None
};
