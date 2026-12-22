//! Fulltext PROFILE corpus outcomes and build work (ADR-0930, amending
//! ADR-0897 §9): the one `fulltext_scan` group says whether a search's
//! corpus was served warm, built cold, rebuilt after an edit, or built by
//! the statement, how many documents the build processed and where its
//! time went. A missing measurement stays distinct from zero: a warm
//! serve reports zero build work inside a present group, a build that ran
//! reports a nonzero time for every phase, and a statement that ran no
//! fulltext scan has no group at all.

use relate::{FulltextScanCounters, PreviewFeature};
use relate_model::wire::plan_keys;

use crate::common;
use common::plan::{find_nodes_where, metrics, plan};

const DOCS: i64 = 40;

/// A store with one fulltext index over `Doc.body` and `DOCS` documents.
fn store() -> relate::Connection {
    let mut c = common::fixtures::gated_connection(&[PreviewFeature::HybridSearch]);
    c.query("CREATE FULLTEXT INDEX ft FOR (n:Doc) ON EACH [n.body]")
        .unwrap();
    c.query("CREATE FULLTEXT INDEX ft2 FOR (n:Doc2) ON EACH [n.body]")
        .unwrap();
    c.query(&format!(
        "UNWIND range(0, {}) AS i CREATE (:Doc {{id: i, body: 'alpha word' + toString(i)}})",
        DOCS - 1
    ))
    .unwrap();
    c.query("UNWIND range(0, 9) AS i CREATE (:Doc2 {id: i, body: 'alpha other'})")
        .unwrap();
    c.query("CALL db.awaitIndexes()").unwrap();
    c
}

const SEARCH: &str = "MATCH (n:Doc) SEARCH n IN (FULLTEXT INDEX ft FOR 'alpha' LIMIT 5) \
                      SCORE AS s RETURN n.id AS id";
/// A prefix query: the delta overlay corrects exact terms only.
const PREFIX_SEARCH: &str = "MATCH (n:Doc) SEARCH n IN (FULLTEXT INDEX ft FOR 'alph*' LIMIT 5) \
                             SCORE AS s RETURN n.id AS id";

/// The node-level fulltext group of a PROFILE result, `None` when no
/// operator carries one.
fn node_group(result: &relate::QueryResult) -> Option<FulltextScanCounters> {
    let found = find_nodes_where(plan(result), |node| {
        metrics(node).is_some_and(|m| m.fulltext_scan.ran())
    });
    assert!(found.len() <= 1, "one operator owns the group: {found:?}");
    found
        .first()
        .map(|node| metrics(node).unwrap().fulltext_scan)
}

fn profile(c: &mut relate::Connection, statement: &str) -> FulltextScanCounters {
    let result = c.query(&format!("PROFILE {statement}")).unwrap();
    node_group(&result).expect("a PROFILE fulltext search carries the group")
}

/// A build that ran: one build of the asserted kind, the population's
/// documents, and every phase measured.
fn assert_built(facts: FulltextScanCounters, docs: u64) {
    assert_eq!(facts.corpus_builds(), 1, "{facts:?}");
    assert_eq!(facts.corpus_warm, 0, "{facts:?}");
    assert_eq!(facts.corpus_documents, docs, "{facts:?}");
    assert!(facts.build_enumerate_ns > 0, "{facts:?}");
    assert!(facts.build_read_tokenize_ns > 0, "{facts:?}");
    assert!(facts.build_assemble_ns > 0, "{facts:?}");
}

/// A warm serve: present group, zero build work of every kind.
fn assert_warm(facts: FulltextScanCounters) {
    assert_eq!(facts.corpus_warm, 1, "{facts:?}");
    assert_eq!(facts.corpus_builds(), 0, "{facts:?}");
    assert_eq!(facts.corpus_documents, 0, "{facts:?}");
    assert_eq!(
        (
            facts.build_enumerate_ns,
            facts.build_read_tokenize_ns,
            facts.build_assemble_ns
        ),
        (0, 0, 0),
        "a hit measured no build: {facts:?}"
    );
}

/// The first search builds cold, the second hits, an edit of an indexed
/// property makes the third a rebuild — and a cold build is told apart
/// from a rebuild by its own key, never by the shared total.
#[test]
fn cold_then_hit_then_rebuild_after_an_edit() {
    let mut c = store();

    let cold = profile(&mut c, SEARCH);
    assert_built(cold, DOCS as u64);
    assert_eq!((cold.corpus_cold, cold.corpus_rebuilt), (1, 0), "{cold:?}");
    assert_eq!(cold.corpus_statement_built, 0, "{cold:?}");

    assert_warm(profile(&mut c, SEARCH));

    // An exact-term hit after an edit is ranked from the stale corpus plus
    // the edited document: neither warm nor built (ADR-0973).
    c.query("MATCH (n:Doc {id: 0}) SET n.body = 'edited alpha'")
        .unwrap();
    let delta = profile(&mut c, SEARCH);
    assert_eq!(delta.corpus_delta, 1, "{delta:?}");
    assert_eq!(
        (
            delta.corpus_warm,
            delta.corpus_builds(),
            delta.corpus_documents
        ),
        (0, 0, 0),
        "{delta:?}"
    );

    // A shape the overlay does not correct rebuilds the corpus.
    let rebuilt = profile(&mut c, PREFIX_SEARCH);
    assert_built(rebuilt, DOCS as u64);
    assert_eq!(
        (rebuilt.corpus_cold, rebuilt.corpus_rebuilt),
        (0, 1),
        "{rebuilt:?}"
    );
    assert_eq!(rebuilt.corpus_statement_built, 0, "{rebuilt:?}");

    assert_warm(profile(&mut c, SEARCH));
}

/// An un-profiled search builds the corpus without recording anything: the
/// next PROFILE sees a warm corpus and no leaked build work.
#[test]
fn an_unprofiled_build_leaves_no_facts_behind() {
    let mut c = store();
    let plain = c.query(SEARCH).unwrap();
    assert!(plain.plan_root().is_none(), "a plain run carries no plan");
    assert_warm(profile(&mut c, SEARCH));
}

/// Inside a transaction with an uncommitted write the graph cache cannot
/// serve the snapshot: the statement builds its own corpus (statement-
/// built, not cold or rebuilt) and the build is paid again by the next
/// statement — the statement memo lives one clause. Within one statement a
/// second source over the same index finds the memo's corpus warm.
#[test]
fn a_statement_built_corpus_is_its_own_outcome() {
    let mut c = store();
    c.begin().unwrap();
    c.query("CREATE (:Scratch)").unwrap();
    for _ in 0..2 {
        let facts = profile(&mut c, SEARCH);
        assert_built(facts, DOCS as u64);
        assert_eq!(facts.corpus_statement_built, 1, "{facts:?}");
        assert_eq!(
            (facts.corpus_cold, facts.corpus_rebuilt),
            (0, 0),
            "{facts:?}"
        );
    }

    let twice = c
        .query(
            "PROFILE MATCH (n) SEARCH n IN (COMBINE (\
             FULLTEXT INDEX ft FOR 'alpha' LIMIT 8, \
             FULLTEXT INDEX ft FOR 'word1' LIMIT 8) USING WRRF) SCORE AS s \
             RETURN n.id AS id, s LIMIT 3",
        )
        .unwrap();
    let records: Vec<_> = common::plan::combine_profile(&twice)
        .sources
        .iter()
        .map(|record| match record.scan {
            relate::CombineSourceScan::Fulltext(facts) => facts,
            other => panic!("a fulltext source, got {other:?}"),
        })
        .collect();
    let [first, second] = &records[..] else {
        panic!("two sources: {records:?}");
    };
    assert_built(*first, DOCS as u64);
    assert_eq!(first.corpus_statement_built, 1, "{first:?}");
    assert_warm(*second);
    c.rollback().unwrap();
}

/// The `db.index.fulltext.query*` procedures resolve through the same
/// corpus memo, so their PROFILE node carries the same group.
#[test]
fn the_query_procedure_reports_the_same_facts() {
    let mut c = store();
    let proc = "CALL db.index.fulltext.queryNodes('ft', 'alpha') YIELD node, score \
                RETURN node.id AS id";
    let cold = profile(&mut c, proc);
    assert_built(cold, DOCS as u64);
    assert_eq!(cold.corpus_cold, 1, "{cold:?}");
    assert_warm(profile(&mut c, proc));
}

/// A statement that ran no fulltext scan has no group at all, which is
/// distinct from a present group of zeros.
#[test]
fn a_statement_without_a_fulltext_scan_has_no_group() {
    let mut c = store();
    let result = c.query("PROFILE MATCH (n:Doc) RETURN n.id AS id").unwrap();
    assert!(node_group(&result).is_none());
}

/// COMBINE with two fulltext sources: each source's own record carries its
/// corpus outcome and build work — documents are per index (40 and 10),
/// never one shared figure — and the facts follow cold, warm and rebuilt
/// per source as the indexes are edited independently.
#[test]
fn a_combine_attributes_corpus_builds_to_each_source() {
    let mut c = store();
    let statement = "PROFILE MATCH (n) SEARCH n IN (COMBINE (\
         FULLTEXT INDEX ft FOR 'alpha' LIMIT 8, \
         FULLTEXT INDEX ft2 FOR 'alpha' LIMIT 8) USING WRRF) SCORE AS s \
         RETURN n.id AS id, s LIMIT 3";
    let sources = |c: &mut relate::Connection| -> Vec<FulltextScanCounters> {
        let result = c.query(statement).unwrap();
        common::plan::combine_profile(&result)
            .sources
            .iter()
            .map(|record| match record.scan {
                relate::CombineSourceScan::Fulltext(facts) => facts,
                other => panic!("a fulltext source, got {other:?}"),
            })
            .collect()
    };

    let cold = sources(&mut c);
    let [first, second] = &cold[..] else {
        panic!("two sources: {cold:?}");
    };
    assert_built(*first, DOCS as u64);
    assert_built(*second, 10);
    assert_eq!((first.corpus_cold, second.corpus_cold), (1, 1));

    for facts in sources(&mut c) {
        assert_warm(facts);
    }

    c.query("MATCH (n:Doc2 {id: 0}) SET n.body = 'edited alpha'")
        .unwrap();
    let after = sources(&mut c);
    let [first, second] = &after[..] else {
        panic!("two sources: {after:?}");
    };
    assert_warm(*first);
    // The edited index's exact-term source is ranked from the stale corpus
    // plus the edited document (ADR-0973), not rebuilt.
    assert_eq!(second.corpus_delta, 1, "{second:?}");
    assert_eq!(second.corpus_builds(), 0, "{second:?}");

    // The plan document spells the same record fields.
    let result = c.query(statement).unwrap();
    let doc = common::plan::plan_wire_combine(&result);
    let ft = &doc["sources"][0]["fulltext_scan"];
    assert_eq!(ft["corpus_warm"], 1);
    for key in [
        "corpus_cold",
        "corpus_rebuilt",
        "corpus_statement_built",
        "corpus_delta",
        "corpus_documents",
        "build_enumerate_ms",
        "build_read_tokenize_ms",
        "build_assemble_ms",
    ] {
        assert!(ft.get(key).is_some(), "{key} rides the source record");
    }
    let built: u64 = ["corpus_cold", "corpus_rebuilt", "corpus_statement_built"]
        .iter()
        .map(|key| ft[*key].as_u64().expect("a count"))
        .sum();
    assert_eq!(ft["corpus_built"].as_u64(), Some(built), "derived sum");
}

/// The plan arguments and the `relate.plan/v1` document spell the group
/// with the one key table, no second group beside it.
#[test]
fn the_wire_spells_one_group_with_the_new_keys() {
    let mut c = store();
    let result = c.query(&format!("PROFILE {SEARCH}")).unwrap();
    let node = find_nodes_where(plan(&result), |n| {
        metrics(n).is_some_and(|m| m.fulltext_scan.ran())
    })[0];
    for key in plan_keys::FULLTEXT_SCAN_GROUP_KEYS {
        assert!(
            common::plan::wire_arg(node, key).is_some(),
            "{key} rides the node's args"
        );
    }
    // The producer's counters and the key table share one order: each key's
    // arg carries the field the table names for its position.
    let facts = metrics(node).unwrap().fulltext_scan;
    for (key, count) in plan_keys::FULLTEXT_SCAN_GROUP_KEYS
        .iter()
        .zip(facts.counters())
    {
        assert_eq!(
            common::plan::wire_arg(node, key),
            Some(relate::Value::Int(count as i64)),
            "{key}"
        );
    }
    assert_eq!(
        common::plan::wire_arg(node, "FulltextScanCorpusBuilt"),
        Some(relate::Value::Int(facts.corpus_builds() as i64)),
        "the derived total is the sum of the three build arguments"
    );
    assert!(
        common::plan::wire_arg(node, "FulltextCorpusColdBuilds").is_none(),
        "no second group"
    );

    let doc = common::plan::plan_wire_fulltext_scan(&result);
    assert_eq!(doc["corpus_cold"], 1);
    assert_eq!(doc["corpus_documents"], DOCS);
    assert!(doc["build_read_tokenize_ms"].as_f64().unwrap() > 0.0);
}
