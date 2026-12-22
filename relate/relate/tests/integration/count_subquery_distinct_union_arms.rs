//! End-to-end pins for the conclusion rule a distinct UNION's arms take
//! inside a `COUNT { … }` body (REL8-2678, live 2026.10.2 over Bolt): a
//! body whose every branch omits RETURN and joins a plain `UNION` (not
//! `UNION ALL`) is judged arm-by-arm by the 42N71 allowed-conclusion
//! list — a void `CALL` without YIELD is an allowed arm conclusion (the
//! unit form, contributing its one unit row: the count is 2, each arm
//! its row), while a `MATCH` arm cannot conclude and the whole body is
//! refused naming the clause. `UNION ALL` arms are judged by nothing:
//! an all-omitted body answers each arm's driving rows (c = 4 on the
//! two-node graph, both arms' 2 rows). EXISTS bodies keep CIP-63's
//! unrestricted omitted-RETURN unions — the reference's judgment of
//! EXISTS arms is not live-pinned, so the parser's EXISTS site stays
//! the one decision point and passes no judgment.

use crate::common;

use common::fixtures::ab_store;
use common::rows::{column_ints, err_text, first_column_bools, run};

/// The ticket's three answers: the void-call arms count 2 (each arm its
/// one unit row), the MATCH arms are refused with the conclusion-rule
/// message naming MATCH, and the same arms under `UNION ALL` keep
/// answering their driving rows.
#[test]
fn count_distinct_union_arms_are_judged_by_the_allowed_conclusion_list() {
    let mut c = ab_store();
    // A void call without YIELD is an allowed arm conclusion: each arm
    // contributes its one unit row, and the distinct join survives
    // (live 2026.10.2 answers 2).
    assert_eq!(
        column_ints(
            &mut c,
            "RETURN COUNT { CALL db.awaitIndexes() UNION CALL db.awaitIndexes() } AS c"
        ),
        vec![2]
    );
    // A MATCH arm cannot conclude the arm: the 42001 conclusion-rule
    // message, naming the clause.
    let err = err_text(c.query("RETURN COUNT { MATCH (n) UNION MATCH (m) } AS c"));
    assert_eq!(
        err.lines().next().unwrap_or_default(),
        "syntax error: parse error: IncompleteQuery: Query cannot conclude with MATCH (must be \
         a RETURN clause, a FINISH clause, an update clause, a unit subquery call, or a \
         procedure call with no YIELD)"
    );
    // `UNION ALL` joiners are never judged: both arms' driving rows
    // (2 + 2 on the two-node graph).
    assert_eq!(
        column_ints(
            &mut c,
            "RETURN COUNT { MATCH (n) UNION ALL MATCH (m) } AS c"
        ),
        vec![4]
    );
}

/// The judgment reads the arm's *concluding* clause: a driving `MATCH`
/// before an allowed conclusion keeps the arm's driving rows, and a
/// `WITH` tail is refused naming WITH — the same rule, one allowed and
/// one refused spelling.
#[test]
fn the_judgment_reads_the_concluding_clause_and_names_it() {
    let mut c = ab_store();
    // Each arm's MATCH drives 2 rows through its void call: 2 + 2.
    assert_eq!(
        column_ints(
            &mut c,
            "RETURN COUNT { MATCH (n) CALL db.awaitIndexes() UNION MATCH (m) CALL \
             db.awaitIndexes() } AS c"
        ),
        vec![4]
    );
    let err = err_text(c.query("RETURN COUNT { CALL db.awaitIndexes() UNION WITH 1 AS x } AS c"));
    assert!(
        err.contains("Query cannot conclude with WITH (must be a RETURN clause"),
        "the refusal names the offending clause: {err}"
    );
}

/// The rule is COUNT-scoped: an EXISTS body with the same all-omitted
/// plain-`UNION` chain stays valid (CIP-63 — existence cares about no
/// conclusion list, and the reference's judgment of EXISTS arms is not
/// live-pinned).
#[test]
fn exists_bodies_keep_their_unrestricted_omitted_unions() {
    let mut c = ab_store();
    assert_eq!(
        first_column_bools(&run(
            &mut c,
            "RETURN EXISTS { MATCH (n) UNION MATCH (m) } AS e"
        )),
        vec![true]
    );
}
