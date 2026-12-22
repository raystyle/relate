//! ADR-0463's per-allocation expression build cap, pinned through the
//! product parser, planner and executor: an enormous `range` is refused up
//! front with the typed expression-budget capacity error, an extreme
//! length cannot wrap the byte formula to a small charge, and the
//! exact-capacity sites (`range`, `coll.flatten`) are billed the exact
//! buffer they allocate, never its next power of two.

use super::test_support::{assert_expression_cap, try_exec_cypher};
use crate::graph::Graph;

/// ADR-0463 regression (round 2): an extreme range length must not wrap the
/// byte formula to a small charge. `range` is billed its exact buffer
/// ([`crate::workspace::exact_value_buffer_bytes`]: header plus
/// `len * size_of::<Value>()`), a product that wraps u64 above
/// `u64::MAX / size_of::<Value>()` slots; saturating arithmetic turns that
/// into the typed capacity refusal instead of a wrapped pass followed by a
/// `Vec::with_capacity` abort (release) or arithmetic panic (debug).
#[test]
fn adr0463_extreme_range_length_is_a_typed_refusal_not_an_overflow() {
    /// The smallest length whose exact byte figure would wrap u64 without
    /// saturating — the boundary the formula has (`usize` on the
    /// `exact_value_buffer_bytes` argument, so the pin holds on any width).
    const WRAP_LEN: usize = usize::MAX / std::mem::size_of::<relate_core::Value>() + 1;
    /// Twice the boundary: far past it, and still a valid `range` bound.
    const FAR_LEN: usize = WRAP_LEN * 2;
    // The pair stays on the boundary: the first length is where the figure
    // saturates, so a change of the slot size moves the pin with it.
    assert_eq!(
        crate::workspace::exact_value_buffer_bytes(WRAP_LEN),
        u64::MAX
    );
    let g = Graph::default();
    for n in [WRAP_LEN, FAR_LEN] {
        let query = format!("RETURN range(1, {n}) AS v");
        let error = try_exec_cypher(&g, &query)
            .err()
            .unwrap_or_else(|| panic!("range(1, {n}) must be refused"));
        let used = assert_expression_cap(&error, crate::memory::EXPRESSION_BUDGET_BYTES);
        assert!(
            used > crate::memory::EXPRESSION_BUDGET_BYTES,
            "range(1, {n}): {error}"
        );
    }
}

/// The slots the exact-buffer pins fit under their cap: the cap is set to
/// the exact buffer of this many slots, below its rounded figure.
const EXACT_FIT: usize = 5000;

/// The exact-buffer contract shared by the exact-capacity sites: with the
/// cap set to the exact buffer of [`EXACT_FIT`] slots, `statement(EXACT_FIT)`
/// — a statement whose largest built value is that many slots — passes, and
/// `statement(EXACT_FIT + 1)` — the same statement one slot larger — is the
/// typed refusal charging exactly `EXACT_FIT + 1` slots. The caller states
/// the statement once as a function of its largest value's size, so the
/// one-slot step is the helper's alone.
fn assert_exact_buffer_charge(statement: impl Fn(usize) -> String) {
    let mut g = Graph::default();
    let cap = crate::workspace::exact_value_buffer_bytes(EXACT_FIT);
    // The rounded figure would exceed the cap: this is the case the fix
    // admits.
    assert!(crate::workspace::value_buffer_bytes(EXACT_FIT) > cap);
    g.configure_expression_memory_limit(Some(cap));
    let fit = try_exec_cypher(&g, &statement(EXACT_FIT)).expect("exact fit passes");
    assert_eq!(fit.rows.len(), 1);
    let error = try_exec_cypher(&g, &statement(EXACT_FIT + 1))
        .err()
        .expect("one element past the exact fit is refused");
    let used = assert_expression_cap(&error, cap);
    assert_eq!(
        used,
        crate::workspace::exact_value_buffer_bytes(EXACT_FIT + 1),
        "{error}"
    );
}

/// REL8-2696: `range` allocates exactly its element count, so it is billed
/// exactly — a list whose exact buffer fits the cap passes even when its
/// length's next power of two would not, and the first element past the
/// exact fit is the refusal.
#[test]
fn adr0463_range_is_charged_its_exact_buffer_not_the_next_power_of_two() {
    assert_exact_buffer_charge(|n| format!("RETURN size(range(1, {n})) AS v"));
}

/// REL8-2696: `coll.flatten` counts its output, then allocates exactly that
/// count, so it is billed exactly like `range`. The inputs are bound by
/// `WITH` (a nested list literal is charged as one built value of its own),
/// so the flattened output is the largest buffer the statement builds; its
/// size `n` splits across the two inputs.
#[test]
fn adr0463_coll_flatten_is_charged_its_exact_buffer_not_the_next_power_of_two() {
    assert_exact_buffer_charge(|n| {
        format!(
            "WITH range(1, {}) AS a, range(1, {}) AS b \
             RETURN size(coll.flatten([a, b])) AS v",
            n / 2,
            n - n / 2
        )
    });
}

/// The element count the over-budget pin asks `range` for: far past any
/// cap, so the refusal must come before a slot is reserved.
const OVER_BUDGET_LEN: usize = 1_000_000_000;

/// ADR-0463: `range()` knows its exact element count before it allocates,
/// so an enormous result is refused up front with the typed
/// expression-budget capacity error, charging exactly that count's buffer.
#[test]
fn adr0463_range_is_refused_before_an_over_budget_allocation() {
    let g = Graph::default();
    // Assert the typed refusal, not its rendered message: the budget is a
    // constant, and the message rendering has its own pin
    // (`overlay::budget_tests::the_expression_refusal_is_plain_user_language`).
    let error = try_exec_cypher(&g, &format!("RETURN range(1, {OVER_BUDGET_LEN}) AS v"))
        .err()
        .expect("an over-budget range must be refused");
    let attempted = crate::workspace::exact_value_buffer_bytes(OVER_BUDGET_LEN);
    let used = assert_expression_cap(&error, crate::memory::EXPRESSION_BUDGET_BYTES);
    assert_eq!(used, attempted, "{error}");
}
