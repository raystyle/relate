//! The bulk loadtest's answer audit (ADR-1010: a loadtest checks its
//! answers). After an (op, size) measurement's repetition loop, on the final
//! repetition's graph, the counts and values the op must have produced are
//! checked against what each op is defined to do. It runs after the loop,
//! outside every timed statement, so it cannot move a rate or a latency.
//!
//! The base graph is `size` Person nodes with `id` 1..=size and
//! `age = id % 100`; per op the final graph must be:
//! - `create`: from empty, exactly `size` nodes, ids 1..=size, the base ages;
//! - `merge-with-constraint`: from `size` nodes, still exactly `size`
//!   nodes with `size` distinct ids (a merge that created duplicates, or a
//!   constraint that did not hold, fails here);
//! - `update`: still `size` nodes, every age one higher than the base;
//! - `delete`: no nodes.

use relate::{Connection, Error, Result};

use super::BulkOp;
use crate::harness::scalar;

fn wrong(op: BulkOp, size: usize, what: &str, got: i64, want: i64) -> Error {
    Error::semantic(format!(
        "bulk answer audit: wrong answer for {} at size {size}: {what} is {got}, expected {want}{}",
        op.id(),
        crate::harness::WRONG_ANSWER_REMEDIATION
    ))
}

fn check(
    conn: &mut Connection,
    op: BulkOp,
    size: usize,
    what: &str,
    q: &str,
    want: i64,
) -> Result<()> {
    let got = scalar(conn, q)?;
    if got == want {
        Ok(())
    } else {
        Err(wrong(op, size, what, got, want))
    }
}

/// Check the final graph of `op` at `size`, given the node count the last
/// repetition started its timed statement from.
pub(super) fn audit(
    conn: &mut Connection,
    op: BulkOp,
    size: usize,
    nodes_before: i64,
) -> Result<()> {
    let n = size as i64;
    let (want_before, want_after) = match op {
        BulkOp::Create => (0, n),
        BulkOp::MergeWithConstraint | BulkOp::Update => (n, n),
        BulkOp::Delete => (n, 0),
    };
    if nodes_before != want_before {
        return Err(wrong(
            op,
            size,
            "nodes before the timed statement",
            nodes_before,
            want_before,
        ));
    }
    check(
        conn,
        op,
        size,
        "node count",
        "MATCH (n) RETURN count(n) AS n",
        want_after,
    )?;
    if want_after == 0 {
        return Ok(());
    }
    check(
        conn,
        op,
        size,
        "distinct Person ids",
        "MATCH (p:Person) RETURN count(DISTINCT p.id) AS n",
        n,
    )?;
    // The base ages sum to a closed form; update adds one per node.
    let full = n / 100;
    let rem = n % 100;
    let base_sum = full * (99 * 100 / 2) + rem * (rem + 1) / 2;
    let want_sum = match op {
        BulkOp::Update => base_sum + n,
        _ => base_sum,
    };
    check(
        conn,
        op,
        size,
        "sum of Person.age",
        "MATCH (p:Person) RETURN sum(p.age) AS n",
        want_sum,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wrong_answer_says_what_to_do() {
        let text = wrong(BulkOp::Create, 10, "nodes", 1, 2).to_string();
        assert!(
            text.contains("How to fix:") && text.contains("Escalate when:"),
            "{text}"
        );
    }
}
