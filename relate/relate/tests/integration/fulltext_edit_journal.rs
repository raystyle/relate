//! Fulltext corpus cache edit journal (ADR-0781, ADR-0950): after a bounded
//! number of committed node property edits, an exact unqualified term that the
//! stale corpus and every edited node lack answers empty without a rebuild,
//! leaves the slot dirty, and every other shape (hits, other query forms,
//! population writes, a 17th edited node, a pinned older snapshot, a reader's
//! own uncommitted write) matches a fresh corpus bit for bit.

use std::collections::BTreeMap;

use relate::{Connection, Database, Value};
use relate_executor::take_fulltext_corpus_builds;
use relate_model::EntityKind;

use crate::common;
use common::fulltext::{
    answer, assert_agrees, entry_statements, oracle, procedure_answer as procedure,
    search_answer as search,
};
use common::plan::assert_searches;

/// How a statement reaches the index: the clause plans a `SEARCH` operator, the
/// procedure does not.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Entry {
    Search,
    Procedure,
}

fn builds(labels: &[&str], properties: &[&str]) -> u64 {
    take_fulltext_corpus_builds(EntityKind::Node, labels, properties, "standard")
}

/// Drain the build counter so the next `builds` call counts from here.
fn reset_builds(labels: &[&str], properties: &[&str]) {
    let _ = builds(labels, properties);
}

fn q(text: &str) -> BTreeMap<String, Value> {
    common::values::params(&[("q", Value::String(text.into()))])
}

/// Seed `count` nodes `(:label {id, body: 'common base w<i>'})` with a body index.
fn seeded(label: &str, index: &str, count: i64) -> (Database, Connection) {
    let db = Database::open(":memory:").unwrap();
    let mut c = db.connect().unwrap();
    c.query(&format!(
        "CREATE FULLTEXT INDEX {index} FOR (n:{label}) ON EACH [n.body]"
    ))
    .unwrap();
    c.query(&format!(
        "UNWIND range(0, {}) AS i CREATE (:{label} {{id: i, body: 'common base w' + toString(i)}})",
        count - 1
    ))
    .unwrap();
    (db, c)
}

#[test]
fn a_proven_miss_after_node_edits_does_not_rebuild_and_leaves_the_slot_dirty() {
    const LABEL: &[&str] = &["FtJrnMiss"];
    const BODY: &[&str] = &["body"];
    let (db, mut c) = seeded("FtJrnMiss", "ft_jrn_miss", 40);
    let (stmt, proc) = (search("ft_jrn_miss", "FtJrnMiss"), procedure("ft_jrn_miss"));
    reset_builds(LABEL, BODY);
    assert!(answer(&mut c, &stmt, &q("needle")).is_empty());
    assert_eq!(builds(LABEL, BODY), 1);

    // Edits to several distinct nodes that keep the term absent: no rebuild.
    for id in 1..=3 {
        c.query(&format!(
            "MATCH (n:FtJrnMiss {{id: {id}}}) SET n.body = 'gamma delta {id}'"
        ))
        .unwrap();
    }
    assert!(answer(&mut c, &stmt, &q("needle")).is_empty());
    assert!(answer(&mut c, &proc, &q("needle")).is_empty());
    assert_eq!(builds(LABEL, BODY), 0, "absent before and after the edits");

    // The miss leaves dirt pending: a hit on an untouched node needs fresh
    // BM25 statistics because other documents changed length. It is ranked
    // from the stale corpus plus the edited documents (ADR-0973), no rebuild.
    let hit = answer(&mut c, &stmt, &q("w9"));
    assert_eq!(hit.len(), 1);
    assert_eq!(builds(LABEL, BODY), 0);
    assert_eq!(hit, oracle(&mut c, &stmt, &q("w9")));

    // An edit that introduces the term is a hit, and a pinned reader at the
    // earlier snapshot still answers the miss.
    let mut pinned = db.connect().unwrap();
    pinned.begin_read_only().unwrap();
    c.query("MATCH (n:FtJrnMiss {id: 1}) SET n.body = 'needle delta'")
        .unwrap();
    assert!(answer(&mut pinned, &stmt, &q("needle")).is_empty());
    pinned.commit().unwrap();
    reset_builds(LABEL, BODY);
    let rows = answer(&mut c, &stmt, &q("needle"));
    assert_eq!(rows.iter().map(|r| r.0).collect::<Vec<_>>(), [1]);
    assert_eq!(builds(LABEL, BODY), 0);
    assert_eq!(rows, oracle(&mut c, &stmt, &q("needle")));
}

#[test]
fn the_journal_overflows_to_the_rebuild_on_the_17th_node_and_on_population_writes() {
    const LABEL: &[&str] = &["FtJrnCap"];
    const BODY: &[&str] = &["body"];
    let (_db, mut c) = seeded("FtJrnCap", "ft_jrn_cap", 40);
    let stmt = search("ft_jrn_cap", "FtJrnCap");
    let rebuilds_after = |c: &mut Connection, writes: &[String]| {
        // Warm and clean, write, then ask the absent term.
        assert!(answer(c, &stmt, &q("zzqxv")).is_empty());
        reset_builds(LABEL, BODY);
        for w in writes {
            c.query(w).unwrap();
        }
        assert!(answer(c, &stmt, &q("needle")).is_empty());
        builds(LABEL, BODY)
    };
    let edit = |id: i64| format!("MATCH (n:FtJrnCap {{id: {id}}}) SET n.body = 'plain {id}'");
    let edits = |range: std::ops::Range<i64>| range.map(&edit).collect::<Vec<_>>();
    assert_eq!(rebuilds_after(&mut c, &edits(0..16)), 0, "16 nodes fit");
    // The slot is still dirty from the previous round; a rebuild clears it.
    assert_eq!(
        rebuilds_after(&mut c, &edits(0..17)),
        1,
        "17 nodes overflow"
    );
    assert_eq!(
        rebuilds_after(
            &mut c,
            &["CREATE (:FtJrnCap {id: 900, body: 'plain'})".to_owned()]
        ),
        1,
        "a create is a population write"
    );
    assert_eq!(
        rebuilds_after(
            &mut c,
            &["MATCH (n:FtJrnCap {id: 5}) DETACH DELETE n".to_owned()]
        ),
        1,
        "a delete is a population write"
    );
    assert_eq!(
        rebuilds_after(
            &mut c,
            &[
                edit(1),
                "CREATE (:FtJrnCap {id: 901, body: 'p'})".to_owned()
            ]
        ),
        1,
        "an edit followed by a population write"
    );
    assert_eq!(
        rebuilds_after(&mut c, &[edit(2), edit(2), edit(2)]),
        0,
        "re-editing one node is one journal entry"
    );
}

/// PROFILE plan-shape: the proven-miss path serves the base query and its
/// syntactic perturbations alike, still planned as a `SEARCH`, with no rebuild.
#[test]
fn miss_proof_covers_the_base_query_and_its_syntactic_perturbations() {
    const LABEL: &[&str] = &["FtJrnShape"];
    const BODY: &[&str] = &["body"];
    let base = "MATCH (n:FtJrnShape) SEARCH n IN (FULLTEXT INDEX ft_jrn_shape FOR $q LIMIT 10) \
                SCORE AS score RETURN n.id AS id, score";
    let literal = "MATCH (n:FtJrnShape) SEARCH n IN (FULLTEXT INDEX ft_jrn_shape FOR 'needle' \
                   LIMIT 10) SCORE AS score RETURN n.id AS id, score";
    let inner_where = "MATCH (n:FtJrnShape) SEARCH n IN (FULLTEXT INDEX ft_jrn_shape FOR $q \
                       LIMIT 10) SCORE AS score WHERE n.id > 3 RETURN n.id AS id, score";
    let with_analyzer = "MATCH (n:FtJrnShape) SEARCH n IN (FULLTEXT INDEX ft_jrn_shape FOR $q \
                         WITH ANALYZER 'standard' LIMIT 10) SCORE AS score \
                         RETURN n.id AS id, score";
    let limit_1024 = base.replace("LIMIT 10", "LIMIT 1024");
    let limit_1025 = base.replace("LIMIT 10", "LIMIT 1025");
    let procedure_bounded = "CALL db.index.fulltext.queryNodes('ft_jrn_shape', $q, {limit: 10}) \
                             YIELD node, score RETURN node.id AS id, score";
    let procedure_open = "CALL db.index.fulltext.queryNodes('ft_jrn_shape', $q) \
                          YIELD node, score RETURN node.id AS id, score";
    // `(statement, entry, term, proven miss, rebuilds)`
    let shapes: Vec<(String, Entry, &str, bool, u64)> = vec![
        (base.to_owned(), Entry::Search, "needle", true, 0),
        (base.to_owned(), Entry::Search, "NEEDLE", true, 0),
        (base.to_owned(), Entry::Search, "needle ", true, 0),
        (literal.to_owned(), Entry::Search, "needle", true, 0),
        (inner_where.to_owned(), Entry::Search, "needle", true, 0),
        (with_analyzer.to_owned(), Entry::Search, "needle", true, 0),
        (limit_1024, Entry::Search, "needle", true, 0),
        (limit_1025, Entry::Search, "needle", true, 0),
        (
            procedure_bounded.to_owned(),
            Entry::Procedure,
            "needle",
            true,
            0,
        ),
        (
            procedure_open.to_owned(),
            Entry::Procedure,
            "needle",
            true,
            0,
        ),
        // Not a proven miss, but exact-term trees are ranked from the stale
        // corpus plus the edited documents: no rebuild (ADR-0973).
        (base.to_owned(), Entry::Search, "common needle", false, 0),
        (base.to_owned(), Entry::Search, "body:needle", false, 0),
        (base.to_owned(), Entry::Search, "(needle)", false, 0),
        // Shapes the overlay does not correct rebuild, never a wrong answer.
        (base.to_owned(), Entry::Search, "needle*", false, 1),
        (base.to_owned(), Entry::Search, "\"needle delta\"", false, 1),
        (base.to_owned(), Entry::Search, "needle~1", false, 1),
    ];
    for (statement, entry, term, proven, rebuilds) in shapes {
        // Every row starts from its own store: warm, then one committed edit
        // that keeps every query absent.
        let (_db, mut c) = seeded("FtJrnShape", "ft_jrn_shape", 40);
        assert!(answer(&mut c, base, &q("zzqxv")).is_empty());
        reset_builds(LABEL, BODY);
        c.query("MATCH (n:FtJrnShape {id: 1}) SET n.body = 'plain edited'")
            .unwrap();
        let params = q(term);
        let profiled = c
            .query_with_params(&format!("PROFILE {statement}"), params.clone())
            .unwrap();
        if entry == Entry::Search {
            assert_searches(&profiled, &format!("{term:?} via {statement}"));
        }
        assert!(
            !proven || profiled.rows.is_empty(),
            "{term:?} via {statement}"
        );
        assert_eq!(
            builds(LABEL, BODY),
            rebuilds,
            "{term:?} via {statement}: proven = {proven}"
        );
        assert_eq!(
            answer(&mut c, &statement, &params),
            oracle(&mut c, &statement, &params)
        );
    }
}

const QUERIES: &[&str] = &[
    "needle",
    "common",
    "w5",
    "needle*",
    "\"needle delta\"",
    "needle~1",
    "common needle",
    "(needle)",
    "+needle",
    "body:needle",
    "w5 OR needle",
    "(common AND needle)",
    "NOT needle common",
    "zzqxv",
];

/// Every query shape, via `SEARCH`, the bounded procedure and the open
/// procedure, equals the fresh-corpus oracle.
fn agrees_with_fresh_corpus(c: &mut Connection, index: &str, label: &str, step: &str) {
    let statements = entry_statements(index, label);
    assert_agrees(c, &statements, QUERIES, step);
}

#[test]
fn edit_steps_match_a_fresh_corpus_for_every_query_shape() {
    let (db, mut c) = seeded("FtJrnAdv", "ft_jrn_adv", 64);
    let mut other = db.connect().unwrap();
    agrees_with_fresh_corpus(&mut c, "ft_jrn_adv", "FtJrnAdv", "warm");
    let steps = [
        (
            "introduce",
            "MATCH (n:FtJrnAdv {id: 1}) SET n.body = 'needle delta'",
        ),
        (
            "length",
            "MATCH (n:FtJrnAdv {id: 1}) SET n.body = 'needle needle delta delta'",
        ),
        (
            "remove again",
            "MATCH (n:FtJrnAdv {id: 1}) SET n.body = 'plain'",
        ),
        (
            "array",
            "MATCH (n:FtJrnAdv {id: 2}) SET n.body = ['needle array', 'second']",
        ),
        ("missing", "MATCH (n:FtJrnAdv {id: 3}) REMOVE n.body"),
        ("non-string", "MATCH (n:FtJrnAdv {id: 4}) SET n.body = 42"),
        (
            "edit then delete",
            "MATCH (n:FtJrnAdv {id: 6}) SET n.body = 'needle gone'",
        ),
        ("delete", "MATCH (n:FtJrnAdv {id: 6}) DETACH DELETE n"),
        (
            "edit before label removal",
            "MATCH (n:FtJrnAdv {id: 7}) SET n.body = 'needle label'",
        ),
        (
            "label removed",
            "MATCH (n:FtJrnAdv {id: 7}) REMOVE n:FtJrnAdv",
        ),
        (
            "other label node",
            "CREATE (:FtJrnOther {id: 100, body: 'needle other'})",
        ),
        (
            "label added",
            "MATCH (n:FtJrnOther {id: 100}) SET n:FtJrnAdv",
        ),
        (
            "edit before create",
            "MATCH (n:FtJrnAdv {id: 8}) SET n.body = 'needle w8'",
        ),
        (
            "create",
            "CREATE (:FtJrnAdv {id: 200, body: 'needle created common'})",
        ),
    ];
    for (step, statement) in steps {
        c.query(statement).unwrap();
        agrees_with_fresh_corpus(&mut c, "ft_jrn_adv", "FtJrnAdv", step);
    }
    other
        .query("MATCH (n:FtJrnAdv {id: 10}) SET n.body = 'needle concurrent'")
        .unwrap();
    agrees_with_fresh_corpus(&mut c, "ft_jrn_adv", "FtJrnAdv", "second connection");
    c.query("MATCH (n:FtJrnAdv {id: 11}) SET n.body = 'needle second'")
        .unwrap();
    agrees_with_fresh_corpus(&mut other, "ft_jrn_adv", "FtJrnAdv", "read of the first");
}

/// Each scenario keeps the term absent through a first edit, asks absent terms
/// (the slot stays dirty, no rebuild clears the journal), then a second writer
/// introduces the term: the miss proof must not hide it.
#[test]
fn a_second_writer_after_a_proven_miss_is_not_lost() {
    let stmt = search("ft_jrn_streak", "FtJrnStreak");
    let check = |c: &mut Connection, step: &str| {
        assert_agrees(c, std::slice::from_ref(&stmt), &["needle", "zzqxv"], step);
    };
    // `(name, second writer's statements, whether the journal still names every pending write)`.
    let seconds: [(&str, &[&str], bool); 5] = [
        (
            "other node",
            &["MATCH (n:FtJrnStreak {id: 2}) SET n.body = 'needle two'"],
            true,
        ),
        (
            "same node",
            &["MATCH (n:FtJrnStreak {id: 1}) SET n.body = 'needle one'"],
            true,
        ),
        (
            "create",
            &["CREATE (:FtJrnStreak {id: 300, body: 'needle created'})"],
            false,
        ),
        (
            "label add",
            &[
                "CREATE (:FtJrnLabelAdd {id: 301, body: 'needle lbl'})",
                "MATCH (n:FtJrnLabelAdd) SET n:FtJrnStreak",
            ],
            false,
        ),
        (
            "delete of the edited node",
            &["MATCH (n:FtJrnStreak {id: 1}) DETACH DELETE n"],
            false,
        ),
    ];
    for (name, writes, journaled) in seconds {
        // Every row starts from its own store, so no row cleans up after another.
        let (db, mut c) = seeded("FtJrnStreak", "ft_jrn_streak", 64);
        let mut other = db.connect().unwrap();
        check(&mut c, &format!("{name}: warm"));
        c.query("MATCH (n:FtJrnStreak {id: 1}) SET n.body = 'plain edited one'")
            .unwrap();
        check(&mut c, &format!("{name}: first write"));
        for write in writes {
            other.query(write).unwrap();
        }
        // The path under test: an absent term is still proven (no rebuild)
        // while the journal names every pending write, and rebuilds after a
        // write it cannot name.
        reset_builds(&["FtJrnStreak"], &["body"]);
        assert!(answer(&mut c, &stmt, &q("zzqxv")).is_empty());
        assert_eq!(
            builds(&["FtJrnStreak"], &["body"]),
            u64::from(!journaled),
            "{name}: journaled = {journaled}"
        );
        check(&mut c, &format!("{name}: second write"));
    }
}

#[test]
fn a_readers_own_uncommitted_write_is_seen_in_a_dirty_slot() {
    let (_db, mut c) = seeded("FtJrnOv", "ft_jrn_ov", 32);
    let stmt = search("ft_jrn_ov", "FtJrnOv");
    assert!(answer(&mut c, &stmt, &q("needle")).is_empty());
    c.query("MATCH (n:FtJrnOv {id: 1}) SET n.body = 'plain'")
        .unwrap();
    for write in [
        "CREATE (:FtJrnOv {id: 500, body: 'needle new'})",
        "MATCH (n:FtJrnOv {id: 2}) SET n.body = 'needle other'",
        "MATCH (n:FtJrnOv {id: 1}) SET n.body = 'needle same'",
    ] {
        c.begin().unwrap();
        c.query(write).unwrap();
        let rows = answer(&mut c, &stmt, &q("needle"));
        c.rollback().unwrap();
        assert_eq!(rows.len(), 1, "{write}: the reader's own write is visible");
    }
}

#[test]
fn multi_property_multi_label_and_analyzer_variants_match_a_fresh_corpus() {
    let db = Database::open(":memory:").unwrap();
    let mut c = db.connect().unwrap();
    for ddl in [
        "CREATE FULLTEXT INDEX ft_jrn_two FOR (n:FtJrnTwo) ON EACH [n.title, n.body]",
        "CREATE FULLTEXT INDEX ft_jrn_ml FOR (n:FtJrnMa|FtJrnMb) ON EACH [n.body]",
        "CREATE FULLTEXT INDEX ft_jrn_eng FOR (n:FtJrnEng) ON EACH [n.body] \
         OPTIONS {indexConfig: {`fulltext.analyzer`: 'english'}}",
        "CREATE FULLTEXT INDEX ft_jrn_fold FOR (n:FtJrnFold) ON EACH [n.body] \
         OPTIONS {indexConfig: {`fulltext.analyzer`: 'standard-folding'}}",
    ] {
        c.query(ddl).unwrap();
    }
    c.query(
        "UNWIND range(0, 31) AS i CREATE \
         (:FtJrnTwo {id: i, title: 'common t' + toString(i), body: 'common b' + toString(i)}), \
         (:FtJrnMa {id: i, body: 'common ' + toString(i)}), \
         (:FtJrnMb {id: 100 + i, body: 'common ' + toString(i)}), \
         (:FtJrnEng {id: i, body: 'the common base ' + toString(i)}), \
         (:FtJrnFold {id: i, body: 'common base ' + toString(i)})",
    )
    .unwrap();
    let cases: &[(&str, &str, &[&str], &[&str])] = &[
        (
            "ft_jrn_two",
            "FtJrnTwo",
            &["needle", "title:needle", "common", "needle*"],
            &[
                "MATCH (n:FtJrnTwo {id: 1}) SET n.title = 'needle title'",
                "MATCH (n:FtJrnTwo {id: 1}) SET n.body = 'needle body'",
                "MATCH (n:FtJrnTwo {id: 2}) SET n.body = 'plain'",
            ],
        ),
        (
            "ft_jrn_ml",
            "FtJrnMa|FtJrnMb",
            &["needle", "common"],
            &[
                "MATCH (n:FtJrnMb {id: 101}) SET n.body = 'needle ml'",
                "MATCH (n:FtJrnMa {id: 2}) SET n.body = 'plain'",
            ],
        ),
        (
            "ft_jrn_eng",
            "FtJrnEng",
            &["run", "needle", "needles", "the", "runn*"],
            &[
                "MATCH (n:FtJrnEng {id: 1}) SET n.body = 'running the needles'",
                "MATCH (n:FtJrnEng {id: 2}) SET n.body = 'a needle'",
            ],
        ),
        (
            "ft_jrn_fold",
            "FtJrnFold",
            &["cafe", "caf\u{e9}", "needle", "CAFE", "cafe*"],
            &[
                "MATCH (n:FtJrnFold {id: 1}) SET n.body = 'caf\u{e9} needle'",
                "MATCH (n:FtJrnFold {id: 2}) SET n.body = 'CAFE'",
            ],
        ),
    ];
    for (index, label, terms, edits) in cases {
        let stmt = search(index, label);
        let all_terms: Vec<&str> = terms.iter().copied().chain(["zzqxv"]).collect();
        let verify = |c: &mut Connection, step: &str| {
            assert_agrees(
                c,
                std::slice::from_ref(&stmt),
                &all_terms,
                &format!("{index} {step}"),
            );
        };
        verify(&mut c, "warm");
        for edit in *edits {
            c.query(edit).unwrap();
            verify(&mut c, edit);
        }
    }
}
