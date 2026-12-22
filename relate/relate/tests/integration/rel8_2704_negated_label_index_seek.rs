//! REL8-2704, ADR-0795: the pattern-position negated label's keyed seek.
//! The repro — `MATCH (x:Cell&!Symbol {id: c.id+1})` over indexed
//! `Cell(id)` nodes — planned the all-nodes tail (a walk narrated
//! `NodeByLabelScan`) while the clause-`WHERE` spelling of the same
//! requirement sought the index: one requirement, two spellings, two
//! populations. ADR-0795 keys population selection on the expression's
//! positive required base — `(x:Cell&!Symbol)` seeks and scans `:Cell` —
//! with the complete expression the per-candidate residual, so the
//! negation can never be dropped. This file pins the PROFILE plan shape
//! (the seek operators present, the scans absent, the details
//! byte-identical between the spellings), every syntactic perturbation
//! (the pattern map vs clause `WHERE`, `$param` vs literal, `WHERE NOT`
//! vs `&!`, a grouped expression, a second negation, a disjunction under
//! the conjunction, a reversed hop, a quantified-path interior), and the
//! differential answers: the `Cell:Symbol` member on the sought id
//! excluded, index-less parity, the contradictory `Cell&!Cell` empty,
//! and the spine-less bare negation unchanged on the all-nodes tail.

use crate::common;

use common::fixtures::connection;
use common::plan::{assert_scan_free, find_node, plan, rung, tree_metric};
use common::rows::{count, first_column_ints, first_column_strings, run, run_with_params};
use common::values::params;
use relate::Value;

/// The fixture both stores share: the `:Cell` members on the sought id
/// (the plain member, the `Cell:Symbol` member the negation must exclude,
/// the `Cell:Foo` member the second negation excludes, the decoy value),
/// the anchor one id below the bound (the issue's `c.id+1` form keys off
/// it), the `Symbol`-only decoy, and the `(A|B)&C` disjunction's members
/// (both disjuncts on the base, the base alone, an arm alone). The plain
/// and the `Cell:Symbol` member each carry one hop, so the reversed and
/// the quantified spellings have a member to exclude; the anchor reaches
/// both, so a quantified interior filter has a continuation to cut off.
/// The two stores can never drift apart: the keyed one is this seeding
/// plus its two range indexes.
fn seed_rows(conn: &mut relate::Connection) {
    run(
        conn,
        "CREATE (:Cell {id: 42, tag: 'plain'})-[:R]->(:Other {tag: 'via-plain'}), \
                (:Cell:Symbol {id: 42, tag: 'sym'})-[:R]->(:Other {tag: 'via-sym'}), \
                (:Cell:Foo {id: 42, tag: 'foo'}), \
                (:Cell {id: 43, tag: 'decoy'}), \
                (:Cell {id: 41, tag: 'anchor'}), \
                (:Symbol {id: 42, tag: 'symonly'}), \
                (:C:Model {id: 42, tag: 'cm'}), (:C:Source {id: 42, tag: 'cs'}), \
                (:C {id: 42, tag: 'c-alone'}), (:Model {id: 42, tag: 'm-alone'})",
    );
    run(
        conn,
        "MATCH (a:Cell {tag: 'anchor'}), (p:Cell {tag: 'plain'}), \
                (m:Cell:Symbol {tag: 'sym'}) \
         CREATE (a)-[:R]->(p), (a)-[:R]->(m)",
    );
}

/// The repro's store: the seeding under the `:Cell(id)`/`:C(id)` range
/// indexes the seeks consult.
fn store() -> relate::Connection {
    let mut conn = connection();
    run(
        &mut conn,
        "CREATE RANGE INDEX cell_id FOR (n:Cell) ON (n.id)",
    );
    run(&mut conn, "CREATE RANGE INDEX c_id FOR (n:C) ON (n.id)");
    seed_rows(&mut conn);
    conn
}

/// The same seeding with no index at all: every candidate comes from the
/// scan tail, filtered per candidate — the answers the keyed serves must
/// reproduce.
fn indexless() -> relate::Connection {
    let mut conn = connection();
    seed_rows(&mut conn);
    conn
}

/// One PROFILE run, lifted beside the stores so every table loop in this
/// file asserts only its own plan shape over the result: the statement's
/// first column and its plan tree, the query failing with the statement's
/// own context.
fn profile(conn: &mut relate::Connection, statement: &str) -> (Vec<String>, relate::PlanNode) {
    profile_with(conn, statement, &[])
}

/// The parameterized twin `profile` delegates to — the one PROFILE entry
/// point, so a `$param` spelling runs through the same funnel as every
/// literal one.
fn profile_with(
    conn: &mut relate::Connection,
    statement: &str,
    bound: &[(&str, Value)],
) -> (Vec<String>, relate::PlanNode) {
    let result = run_with_params(conn, &format!("PROFILE {statement}"), params(bound));
    (first_column_strings(&result), plan(&result).clone())
}

/// The expected-tags value `profile` answers with, built one way at every
/// assertion site.
fn tags(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

/// The details-parity fold over one requirement's spellings: the first
/// node's details line fills `first`, every later one must match it
/// byte-for-byte — the projected-string twin of
/// `common::plan::assert_one_operator`'s first-fills-later-must-match,
/// so a narration this file's docs claim byte-identical between
/// spellings is asserted, never only substring-checked.
fn assert_one_details(first: &mut Option<String>, node: &relate::PlanNode) {
    match first {
        None => *first = Some(node.details.clone()),
        Some(expected) => assert_eq!(
            expected, &node.details,
            "one details line, every spelling of the requirement"
        ),
    }
}

/// One requirement's four spellings: the pattern's own map, the equality
/// in the clause `WHERE`, the negation in the clause `WHERE`, and both in
/// the clause `WHERE` — the perturbation family AGENTS.md pins for every
/// seek eligibility change, each answering the plain member and the `Foo`
/// member (the `Cell:Symbol` member excluded) from the same seek.
const FOUR_SPELLINGS: &[&str] = &[
    "MATCH (c:Cell&!Symbol {id: 42}) RETURN c.tag ORDER BY c.tag",
    "MATCH (c:Cell&!Symbol) WHERE c.id = 42 RETURN c.tag ORDER BY c.tag",
    "MATCH (c:Cell {id: 42}) WHERE NOT c:Symbol RETURN c.tag ORDER BY c.tag",
    "MATCH (c:Cell) WHERE c.id = 42 AND NOT c:Symbol RETURN c.tag ORDER BY c.tag",
];

/// The one seek operator, details, and db hits all four spellings share:
/// the point read keys the `:Cell` base (`NodeIndexSeek`, never the
/// fused scan the pre-fix pattern spelling narrated while walking every
/// node), the details line spells the index, the bound, and the residual
/// filter entry — byte-identical to the `WHERE` form's, per ADR-0795 —
/// and the whole statement costs the three id-42 `:Cell` postings (the
/// plain, `Symbol`, and `Foo` members: the superset the serve reads),
/// never the label scan's five `Cell` nodes or the store's twelve.
#[test]
fn every_spelling_of_the_requirement_seeks_and_costs_the_same() {
    let mut conn = store();
    let mut first_details = None;
    for statement in FOUR_SPELLINGS {
        let (answered, tree) = profile(&mut conn, statement);
        assert_eq!(
            answered,
            tags(&["foo", "plain"]),
            "the negation excludes the Cell:Symbol member: {statement}"
        );
        let seek = find_node(&tree, "NodeIndexSeek")
            .unwrap_or_else(|| panic!("{statement}: the base's point read seeks: {tree:?}"));
        assert_scan_free(&tree, statement);
        assert!(
            seek.details
                .contains("RANGE INDEX c:Cell(id) WHERE id = 42, WHERE filter"),
            "{statement}: the seek line and the residual entry: {tree:?}"
        );
        assert_one_details(&mut first_details, seek);
        assert_eq!(
            tree_metric(&tree, |m| m.db_hits),
            3,
            "{statement}: the serve reads the three id-42 Cell postings"
        );
    }
}

/// The perturbation family around the pattern map, lifted to the
/// module level so the index-less family (`the_answers_match_the_
/// indexless_store`) chains it: a grouped expression, a second
/// negation, the hop in both directions, and the parenthesized path
/// group — each statement beside the seek line it keys, the tags it
/// answers, and whether a hop walks.
const PERTURBED: &[(&str, &str, &[&str], bool)] = &[
    (
        "MATCH (c:(Cell&!Symbol) {id: 42}) RETURN c.tag ORDER BY c.tag",
        "RANGE INDEX c:Cell(id) WHERE id = 42",
        &["foo", "plain"],
        false,
    ),
    (
        "MATCH (c:Cell&!Symbol&!Foo {id: 42}) RETURN c.tag ORDER BY c.tag",
        "RANGE INDEX c:Cell(id) WHERE id = 42",
        &["plain"],
        false,
    ),
    (
        "MATCH (c:Cell&!Symbol {id: 42})-[:R]->(y) RETURN y.tag",
        "RANGE INDEX c:Cell(id) WHERE id = 42",
        &["via-plain"],
        true,
    ),
    (
        "MATCH (y)<-[:R]-(c:Cell&!Symbol {id: 42}) RETURN y.tag",
        "RANGE INDEX c:Cell(id) WHERE id = 42",
        &["via-plain"],
        true,
    ),
    (
        "MATCH p = ((x:Cell&!Symbol {id: 42})--(y)) RETURN y.tag ORDER BY y.tag",
        "RANGE INDEX x:Cell(id) WHERE id = 42",
        &["anchor", "via-plain"],
        true,
    ),
];

/// The `$param` perturbation of the pattern map (AGENTS.md's `$param`
/// vs literal), lifted beside `PERTURBED` so the index-less family chains
/// it with its parameter: the statement, its bound, and the seek line
/// that spells the parameter's name.
const PARAM_BOUND: (&str, &[(&str, Value)], &str) = (
    "MATCH (c:Cell&!Symbol {id: $id}) RETURN c.tag ORDER BY c.tag",
    &[("id", Value::Int(42))],
    "RANGE INDEX c:Cell(id) WHERE id = $id, WHERE filter",
);

/// The perturbation family around the pattern map: a grouped expression,
/// a second negation, the hop in both directions, and the parenthesized
/// path group — each keys the same base's index (`NodeIndexSeek`, no
/// scan anywhere), the multi-element shapes walking their hops on
/// `Expand`. The second negation excludes the `Foo` member, the directed
/// hops the `Symbol` member's hop, and the undirected group reaches both
/// of the plain member's neighbours — the anchor in, the hop out — never
/// the `Symbol` member's.
#[test]
fn perturbed_spellings_keep_the_base_keyed_seek() {
    let mut conn = store();
    for &(statement, seek_line, expected, walks_a_hop) in PERTURBED {
        let (tags_answered, tree) = profile(&mut conn, statement);
        assert_eq!(tags_answered, tags(expected), "{statement}");
        let seek = find_node(&tree, "NodeIndexSeek")
            .unwrap_or_else(|| panic!("{statement}: the base's point read seeks: {tree:?}"));
        assert!(
            seek.details.contains(seek_line),
            "{statement}: the seek line names the base's index: {tree:?}"
        );
        assert_scan_free(&tree, statement);
        assert_eq!(
            find_node(&tree, "Expand").is_some(),
            walks_a_hop,
            "{statement}: the hop walks on Expand exactly when there is one: {tree:?}"
        );
    }

    // The `$param` bound: the same assertions as every literal spelling
    // (scan-free included), the seek line spelling the parameter's name,
    // the same three postings served.
    let (statement, bound, seek_line) = PARAM_BOUND;
    let (answered, tree) = profile_with(&mut conn, statement, bound);
    assert_eq!(answered, tags(&["foo", "plain"]), "{statement}");
    let seek = find_node(&tree, "NodeIndexSeek")
        .unwrap_or_else(|| panic!("{statement}: the parameterized bound seeks: {tree:?}"));
    assert!(
        seek.details.contains(seek_line),
        "{statement}: the seek line spells the parameter: {tree:?}"
    );
    assert_scan_free(&tree, statement);
    assert_eq!(
        tree_metric(&tree, |m| m.db_hits),
        3,
        "{statement}: the serve reads the three id-42 Cell postings"
    );
}

/// The issue's per-row-bound shape and its clause-`WHERE` twin — the
/// statements `the_issues_per_row_bound_keys_the_labelled_seek` runs,
/// lifted so the index-less family chains them.
const PER_ROW_BOUND: &[&str] = &[
    "MATCH (c:Cell {id: 41}) MATCH (x:Cell&!Symbol {id: c.id + 1}) \
     RETURN x.tag ORDER BY x.tag",
    "MATCH (c:Cell {id: 41}) MATCH (x:Cell) \
     WHERE x.id = c.id + 1 AND NOT x:Symbol \
     RETURN x.tag ORDER BY x.tag",
];

/// The issue's own shape: the bound is computed per anchor row
/// (`c.id + 1`), so no statistics can price it and the keyed lookup runs
/// instead — `NodeByLabelSeek` keyed on the base, no pre-execution count,
/// the residual entry in the details — byte-identical to the clause-`WHERE`
/// spelling of the same requirement. The anchor's own exact seek carries
/// no residual entry: the filter entry is the mixed base's alone.
#[test]
fn the_issues_per_row_bound_keys_the_labelled_seek() {
    let mut conn = store();
    let mut first_details = None;
    for statement in PER_ROW_BOUND {
        let (answered, tree) = profile(&mut conn, statement);
        assert_eq!(
            answered,
            tags(&["foo", "plain"]),
            "{statement}: the Cell:Symbol member on the sought id stays excluded"
        );
        assert_scan_free(&tree, statement);
        let keyed = find_node(&tree, "NodeByLabelSeek").unwrap_or_else(|| {
            panic!("{statement}: the per-row bound keys the labelled seek: {tree:?}")
        });
        assert!(
            keyed
                .details
                .contains("RANGE INDEX x:Cell(id), WHERE filter"),
            "{statement}: the keyed seek line and the residual entry: {tree:?}"
        );
        // The byte-identity the doc claims, asserted: the keyed seek's
        // details are one line across both spellings, never only
        // substring-checked.
        assert_one_details(&mut first_details, keyed);
        let anchor = find_node(&tree, "NodeIndexSeek")
            .unwrap_or_else(|| panic!("{statement}: the anchor's exact map seeks: {tree:?}"));
        assert!(
            anchor
                .details
                .contains("RANGE INDEX c:Cell(id) WHERE id = 41")
                && !anchor.details.contains(", WHERE filter"),
            "{statement}: the exact shape's seek carries no residual entry: {tree:?}"
        );
        assert_eq!(
            tree_metric(&tree, |m| m.db_hits),
            4,
            "{statement}: the anchor's one posting plus the keyed serve's three"
        );
    }
}

/// The disjunction under the conjunction (`(A|B)&C`) — the statement
/// `the_disjunction_under_the_conjunction_seeks_on_its_base` runs,
/// lifted so the index-less family chains it.
const DISJUNCTION_UNDER_CONJUNCTION: &str =
    "MATCH (c:(Model|Source)&C {id: 42}) RETURN c.tag ORDER BY c.tag";

/// A disjunction under the conjunction (`(A|B)&C`) keeps the fold's
/// per-arm union (LABS-1083): the base `:C` keys the counted point read,
/// no residual entry rides the details (the arms serve the complete
/// requirement), and the answer is the disjunction's — both disjunct
/// members on the base, the base-alone and arm-alone decoys out.
#[test]
fn the_disjunction_under_the_conjunction_seeks_on_its_base() {
    let mut conn = store();
    let (answered, tree) = profile(&mut conn, DISJUNCTION_UNDER_CONJUNCTION);
    assert_eq!(answered, tags(&["cm", "cs"]));
    let seek = find_node(&tree, "NodeIndexSeek").unwrap_or_else(|| {
        panic!("{DISJUNCTION_UNDER_CONJUNCTION}: the base's point read seeks: {tree:?}")
    });
    assert!(
        seek.details.contains("RANGE INDEX c:C(id) WHERE id = 42")
            && !seek.details.contains(", WHERE filter"),
        "the fold's seek carries no residual entry: {tree:?}"
    );
    assert_scan_free(&tree, DISJUNCTION_UNDER_CONJUNCTION);
}

/// The degenerate shapes' statements — the contradiction `Cell&!Cell`
/// and the spine-less bare negation's two spellings (the pattern form
/// and its clause-`WHERE` twin), lifted so the index-less family chains
/// them.
const CONTRADICTION: &str = "MATCH (c:Cell&!Cell {id: 42}) RETURN c.tag";
/// The spine-less bare negation's two spellings (the pattern form and its
/// clause-`WHERE` twin), one table like the file's other families.
const BARE_NEGATION_SPELLINGS: &[&str] = &[
    "MATCH (c:!Symbol {id: 42}) RETURN c.tag ORDER BY c.tag",
    "MATCH (c) WHERE NOT c:Symbol AND c.id = 42 RETURN c.tag ORDER BY c.tag",
];

/// The degenerate shapes stay correct: the contradiction `Cell&!Cell`
/// still seeks on its base and answers empty (a base-keyed seek's length
/// says nothing about how many nodes match — the residual empties it),
/// and the spine-less bare negation keeps the all-nodes tail in both
/// spellings — no seek claimed, the whole store walked, the answers the
/// clause-`WHERE` spelling's.
#[test]
fn the_contradiction_and_the_bare_negation_stay_correct() {
    let mut conn = store();
    let (answered, tree) = profile(&mut conn, CONTRADICTION);
    assert_eq!(answered, tags(&[]));
    assert!(
        find_node(&tree, "NodeIndexSeek").is_some(),
        "the contradictory base still keys the seek: {tree:?}"
    );

    // `common::count` answers i64; a node count is non-negative, stated
    // once at this conversion rather than re-cast per comparison.
    let nodes = u64::try_from(count(&mut conn, "MATCH (n) RETURN count(n)"))
        .expect("a node count is non-negative");
    // One pass per spelling: its answer and its plan asserted together,
    // both spellings against the one expected answer — the "one
    // requirement, both spellings" cross-check.
    let expected = tags(&["c-alone", "cm", "cs", "foo", "m-alone", "plain"]);
    for statement in BARE_NEGATION_SPELLINGS {
        let (answered, tree) = profile(&mut conn, statement);
        assert_eq!(answered, expected, "{statement}: the bare negation");
        assert!(
            find_node(&tree, "NodeIndexSeek").is_none()
                && find_node(&tree, "NodeByLabelSeek").is_none(),
            "{statement}: no seek claimed for a spine-less shape: {tree:?}"
        );
        assert_eq!(
            tree_metric(&tree, |m| m.db_hits),
            nodes,
            "{statement}: the all-nodes tail walks the whole store"
        );
    }
}

/// The seekless mixed shape's two spellings (the pattern form and its
/// clause-`WHERE` twin), lifted so the index-less family chains them.
const SEEKLESS: &[&str] = &[
    "MATCH (c:Cell&!Symbol) RETURN c.tag ORDER BY c.tag",
    "MATCH (c:Cell) WHERE NOT c:Symbol RETURN c.tag ORDER BY c.tag",
];

/// The seekless mixed shape (no property bound to key) scans its base
/// population — the narration names `:Cell`, the population the runtime
/// actually keys, never the pre-fix `(c)` all-nodes walk — and the
/// scan's details are byte-identical between the spellings, the
/// `, WHERE filter` entry riding the pattern spelling's scan exactly as
/// its clause-`WHERE` twin's. Both cost the label scan's five `Cell`
/// nodes, with the `Symbol` member filtered out per candidate.
#[test]
fn the_seekless_shape_scans_its_base_population() {
    let mut conn = store();
    let mut first_details = None;
    for statement in SEEKLESS {
        let (answered, tree) = profile(&mut conn, statement);
        assert_eq!(
            answered,
            tags(&["anchor", "decoy", "foo", "plain"]),
            "{statement}: the Cell:Symbol member stays excluded"
        );
        let scan = find_node(&tree, "NodeByLabelScan")
            .unwrap_or_else(|| panic!("{statement}: the fused scan narration: {tree:?}"));
        // The narration names the base population the runtime keys.
        assert!(
            scan.details.contains("(c:Cell)"),
            "{statement}: the scan names the base population it keys: {tree:?}"
        );
        assert_one_details(&mut first_details, scan);
        assert!(
            find_node(&tree, "AllNodesScan").is_none(),
            "{statement}: never the whole store: {tree:?}"
        );
        assert_eq!(
            tree_metric(&tree, |m| m.db_hits),
            5,
            "{statement}: the :Cell population, never the store's twelve nodes"
        );
    }
}

/// Every spelling answers the same on a store without the indexes: the
/// keyed serves are an execution detail, never an answer change — the
/// scan tail plus the per-candidate check returns the same rows,
/// perturbations and degenerate shapes included. The family chains the
/// tables every neighbouring test runs, so a spelling added anywhere
/// lands in the index-less comparison automatically.
#[test]
fn the_answers_match_the_indexless_store() {
    let unbound: &[(&str, Value)] = &[];
    let family: Vec<(&str, &[(&str, Value)])> = FOUR_SPELLINGS
        .iter()
        .copied()
        .chain(PERTURBED.iter().map(|&(statement, ..)| statement))
        .chain(PER_ROW_BOUND.iter().copied())
        .chain([QUANTIFIED_INTERIOR])
        .chain([DISJUNCTION_UNDER_CONJUNCTION])
        .chain([CONTRADICTION])
        .chain(BARE_NEGATION_SPELLINGS.iter().copied())
        .chain(SEEKLESS.iter().copied())
        .map(|statement| (statement, unbound))
        .chain([(PARAM_BOUND.0, PARAM_BOUND.1)])
        .collect();
    let mut keyed = store();
    let mut scanning = indexless();
    for (statement, bound) in family {
        let served = run_with_params(&mut keyed, statement, params(bound));
        let scanned = run_with_params(&mut scanning, statement, params(bound));
        assert_eq!(
            scanned.rows, served.rows,
            "{statement}: the index-less store answers the same"
        );
    }
}

/// The quantified-path interior filter's mixed statement (its
/// exact-label twin is the comparison the test reads beside it, a
/// different requirement), lifted so the index-less family chains it.
const QUANTIFIED_INTERIOR: &str = "MATCH (a:Cell {id: 41}) \
     MATCH p = (a)((x:Cell&!Symbol)-->(y))+ \
     RETURN length(p) AS len ORDER BY len";

/// A quantified-path interior filter behaves exactly as its exact-label
/// twin's: both walk on `Expand` off the anchor's seek on the same rung —
/// the label expression declines nothing — and the interior filter cuts
/// the `Symbol` member's continuation (the exact twin's fourth path)
/// while the one-hop paths through both members survive.
#[test]
fn a_quantified_interior_filters_like_its_exact_twin() {
    let mut conn = store();
    let mixed = run(&mut conn, &format!("PROFILE {QUANTIFIED_INTERIOR}"));
    let exact = run(
        &mut conn,
        "PROFILE MATCH (a:Cell {id: 41}) \
         MATCH p = (a)((x:Cell)-->(y))+ \
         RETURN length(p) AS len ORDER BY len",
    );
    assert_eq!(first_column_ints(&mixed), vec![1, 1, 2]);
    assert_eq!(
        first_column_ints(&exact),
        vec![1, 1, 2, 2],
        "the exact twin also completes the Symbol member's two-hop continuation"
    );
    let mixed_tree = plan(&mixed);
    let exact_tree = plan(&exact);
    for tree in [mixed_tree, exact_tree] {
        assert!(find_node(tree, "NodeIndexSeek").is_some(), "{tree:?}");
        assert_scan_free(tree, "the quantified interior's plan");
    }
    let mixed_expand = find_node(mixed_tree, "Expand").expect("the interior walks on Expand");
    let exact_expand = find_node(exact_tree, "Expand").expect("the interior walks on Expand");
    assert_eq!(
        rung(mixed_expand),
        rung(exact_expand),
        "the label expression declines no rung"
    );
    assert!(rung(mixed_expand).is_some(), "{mixed_tree:?}");
}
