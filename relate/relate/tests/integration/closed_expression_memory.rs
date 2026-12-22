//! ADR-0768: a closed projection item (no row variable, nothing
//! nondeterministic) evaluates once per run and every row shares the answer,
//! so the memory a statement holds for it does not grow with the row count.
//!
//! One bounded workspace, a list-valued item carried across a retaining
//! `ORDER BY`: a closed 512-element comprehension answers at 20k and at 80k
//! rows under the same pool, while the row-dependent twin — a list per row,
//! the shape every closed item had before — is refused.

use crate::common;

use relate::Value;

/// Generous for the shared list and the retained row table at 80k rows.
const BUDGET: u64 = 64 << 20;

fn carried(n: i64, body: &str) -> String {
    format!(
        "UNWIND range(1, {n}) AS i \
         WITH i, [x IN range(1, 512) | {body}] AS algs ORDER BY i DESC \
         RETURN count(*) AS c, sum(size(algs)) AS s"
    )
}

#[test]
fn a_closed_list_carried_across_rows_is_independent_of_the_row_count() {
    let mut c = common::fixtures::workspace_capped(BUDGET);
    for n in [20_000_i64, 80_000] {
        let row = common::rows::rows(&mut c, &carried(n, "'algorithm-' + toString(x)"));
        assert_eq!(row, vec![vec![Value::Int(n), Value::Int(n * 512)]], "n={n}");
    }
}

#[test]
fn a_row_dependent_list_is_still_held_per_row() {
    let mut c = common::fixtures::workspace_capped(BUDGET);
    // The retained rows' private lists exceed the per-allocation cap — the
    // refusal a closed list met before it was shared.
    common::rows::refused_expression_cap(
        &mut c,
        &carried(20_000, "'algorithm-' + toString(x + i)"),
    );
}

/// The shared value is reserved on the workspace ledger once, by the slot
/// that holds it: a closed list larger than the pool is refused whatever the
/// row count — one row or many — instead of passing because the retaining
/// containers see it as borrowed.
#[test]
fn a_closed_list_larger_than_the_pool_is_refused_at_every_row_count() {
    const SMALL_POOL: u64 = 32 << 20;
    for rows in [1_i64, 2, 50] {
        let mut c = common::fixtures::workspace_capped(SMALL_POOL);
        let q = format!(
            "UNWIND range(1, {rows}) AS k \
             WITH k, [x IN range(1, 3000000) | x] AS l ORDER BY k DESC \
             RETURN count(*) AS c, sum(size(l)) AS s"
        );
        common::rows::refused_workspace_limit(&mut c, &q);
    }
}

/// A `MATCH`→`WITH`→`MATCH` chain projects in batches of 256 rows (20 000
/// nodes is about 78 batches) and still answers correctly under a bounded
/// pool; the executor suite pins that one allocation spans the batches.
#[test]
fn a_closed_list_in_a_batched_chain_is_built_once_for_the_run() {
    let (_dir, mut c) = common::fixtures::reopened_under(
        48 << 20,
        &["UNWIND range(1, 20_000) AS i CREATE (:N {k: i})"],
    );
    let row = common::rows::rows(
        &mut c,
        "MATCH (a:N) \
         WITH a, [x IN range(1, 30000) | 'algorithm-number-' + toString(x)] AS l \
         MATCH (a) \
         WITH a.k AS k, l ORDER BY k DESC \
         RETURN count(*) AS c, sum(size(l)) AS s",
    );
    assert_eq!(
        row,
        vec![vec![Value::Int(20_000), Value::Int(20_000 * 30_000)]]
    );
}
