//! ADR-0660 + ADR-0555 + ADR-0463: a generator over another generator.
//!
//! A generator whose follower is another generator hands its rows on as a
//! stream: the second generator pulls its outer rows one at a time instead
//! of draining them into a retained container first (REL8-1374), so a nested
//! `UNWIND` answers under a workspace pool the first expansion alone would
//! cross. The drained form (`RowStream::drain`, charged as it lands per
//! ADR-0463) remains for the clauses that need the whole input.

use crate::common;

use relate::Value;

/// The workspace pool: room for the statement's seed and answer, none for
/// a held copy of the first generator's expansion.
const BUDGET: u64 = 1 << 20;
/// The first generator's expansion, a few times the pool at roughly fifty
/// bytes a row.
const EXPANSION: i64 = 200_000;

/// The first `UNWIND`'s stream is pulled by the second `UNWIND` row by row,
/// so nothing input-proportional sits on the pool. (Before the generators
/// streamed their input, the drain's vector crossed the pool and this
/// statement was refused.)
#[test]
fn a_nested_unwind_streams_the_expansion_under_the_pool() {
    let mut c = common::fixtures::workspace_capped(BUDGET);
    let nested = common::rows::scalar(
        &mut c,
        &format!("UNWIND range(1, {EXPANSION}) AS i UNWIND [i] AS j RETURN count(*) AS n"),
    );
    assert_eq!(nested, Value::Int(EXPANSION));
}
