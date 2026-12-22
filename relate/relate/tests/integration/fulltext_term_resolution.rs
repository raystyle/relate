//! How a fulltext query's terms resolve against the cached corpus: the
//! zero-edit fuzzy probe and the early exit of an AND with an unsatisfiable
//! required clause. Each case reads
//! its answer through the SEARCH clause and the procedure alike, and its
//! work through the PROFILE `fulltext_scan` facts.

use crate::common;

use common::fulltext::{fulltext_agree, scored_names, sorted_names};
use common::rows::run;

/// 600 `common itemNNNN` documents (`item1000`..`item1599`) plus a few
/// hand-written ones, over one fulltext index on `t`.
fn corpus() -> relate::Connection {
    let mut c = common::fixtures::connection();
    run(&mut c, "CREATE FULLTEXT INDEX ft FOR (n:Doc) ON EACH [n.t]");
    run(
        &mut c,
        "CREATE FULLTEXT INDEX ft2 FOR (n:Doc) ON EACH [n.t, n.u]",
    );
    run(
        &mut c,
        "UNWIND range(0, 599) AS i \
         CREATE (:Doc {name: 'doc' + toString(1000 + i), t: 'common item' + toString(1000 + i)})",
    );
    run(
        &mut c,
        "CREATE (:Doc {name: 'plain', t: 'alpha beta'}), \
         (:Doc {name: 'other', t: 'unrelated words only', u: 'gamma'})",
    );
    run(&mut c, "CALL db.awaitIndexes()");
    c
}

/// What one PROFILE'd SEARCH answered and the scan work it reported.
struct Profiled {
    names: Vec<String>,
    postings_read: u64,
    docs_scored: u64,
}

fn profile(c: &mut relate::Connection, query: &str) -> Profiled {
    profile_on(c, "ft", query)
}

fn profile_on(c: &mut relate::Connection, index: &str, query: &str) -> Profiled {
    let result = run(
        c,
        &format!(
            "PROFILE MATCH (n:Doc) SEARCH n IN (FULLTEXT INDEX {index} FOR '{query}' LIMIT 20) \
             SCORE AS s RETURN n.name AS name"
        ),
    );
    let node = common::plan::find_node_where(common::plan::plan(&result), |node| {
        common::plan::metrics(node).is_some_and(|m| m.fulltext_scan.ran())
    })
    .unwrap_or_else(|| panic!("{query}: no fulltext scan in the plan"));
    let work = common::plan::metrics(node).unwrap().fulltext_scan;
    Profiled {
        names: common::rows::first_column_strings(&result),
        postings_read: work.postings_read,
        docs_scored: work.docs_scored,
    }
}

/// `term~0` is the exact term: the same hits and scores, a miss stays a
/// miss, and the work is the one posting list of the probe.
#[test]
fn zero_edit_fuzzy_is_the_exact_term() {
    let mut c = corpus();
    let exact = fulltext_agree(&mut c, "Doc", "ft", "name", 20, "item1001");
    assert_eq!(scored_names(&exact), ["doc1001"]);
    // `~0.99` rounds down to zero edits on a ten-character token.
    for query in ["item1001~0", "item1001~0.99"] {
        assert_eq!(
            fulltext_agree(&mut c, "Doc", "ft", "name", 20, query),
            exact,
            "{query}"
        );
    }
    for miss in ["item9999~0", "ite~0", "item1001x~0"] {
        assert!(
            fulltext_agree(&mut c, "Doc", "ft", "name", 20, miss).is_empty(),
            "{miss}"
        );
    }
    // A positive budget still expands to the near spellings.
    let near = fulltext_agree(&mut c, "Doc", "ft", "name", 50, "item1001~1");
    assert_eq!(scored_names(&near)[0], "doc1001");
    assert!(near.len() > 20, "{near:?}");

    let hit = profile(&mut c, "item1001~0");
    assert_eq!(
        (hit.names.len(), hit.postings_read, hit.docs_scored),
        (1, 1, 1)
    );
    let miss = profile(&mut c, "item9999~0");
    assert_eq!(
        (miss.names.len(), miss.postings_read, miss.docs_scored),
        (0, 0, 0)
    );
}

/// The zero-edit token keeps its own spelling rather than the analyzed
/// form a plain term takes: under `english` and `standard-folding` the
/// stemmed or folded spelling is a different term.
#[test]
fn zero_edit_fuzzy_keeps_the_token_spelling_under_other_analyzers() {
    let mut c = common::fixtures::connection();
    run(
        &mut c,
        "CREATE FULLTEXT INDEX en FOR (n:Doc) ON EACH [n.t] \
         OPTIONS {indexConfig: {`fulltext.analyzer`: 'english'}}",
    );
    run(
        &mut c,
        "CREATE FULLTEXT INDEX fold FOR (n:Folded) ON EACH [n.t] \
         OPTIONS {indexConfig: {`fulltext.analyzer`: 'standard-folding'}}",
    );
    run(
        &mut c,
        "CREATE (:Doc {name: 'refund', t: 'refund policy'}), (:Folded {name: 'emil', t: 'eifrem'})",
    );
    run(&mut c, "CALL db.awaitIndexes()");
    let en = |c: &mut relate::Connection, q: &str| fulltext_agree(c, "Doc", "en", "name", 5, q);
    assert_eq!(sorted_names(&en(&mut c, "refund~0")), ["refund"]);
    assert!(en(&mut c, "refunds~0").is_empty());
    let fold =
        |c: &mut relate::Connection, q: &str| fulltext_agree(c, "Folded", "fold", "name", 5, q);
    assert_eq!(sorted_names(&fold(&mut c, "eifrem~0")), ["emil"]);
    assert!(fold(&mut c, "eifr\u{e9}m~0").is_empty());
}

/// An AND with a required clause nothing can satisfy answers nothing and
/// reads no posting list, whichever position the clause is in, on one
/// field or several, qualified or not, as a term, a phrase or a wildcard.
#[test]
fn an_unsatisfiable_required_clause_ends_the_scan_before_any_posting_read() {
    let mut c = corpus();
    for (index, query) in [
        ("ft", "absent AND common"),
        ("ft", "common AND absent"),
        ("ft", "common AND item1001 AND absent"),
        ("ft", "absent AND NOT common"),
        ("ft", "common AND NOT item1001 AND absent"),
        ("ft", "t:common AND t:absent"),
        // Several fields: nothing carries the term in any of them.
        ("ft2", "common AND absent"),
        ("ft2", "absent AND common"),
        // Qualified to a field the term never occurs in.
        ("ft2", "t:common AND u:common"),
        ("ft2", "u:common AND t:common"),
        // Qualified to a name the index does not carry.
        ("ft2", "common AND nope:common"),
        ("ft", "common AND \\\"common absent\\\""),
        ("ft", "\\\"absent common\\\" AND common"),
        ("ft", "common AND zzz*"),
        ("ft", "zzz* AND common"),
        ("ft", "common AND zzzz?"),
    ] {
        let work = profile_on(&mut c, index, query);
        assert!(work.names.is_empty(), "{index} {query}: {:?}", work.names);
        assert_eq!(
            (work.postings_read, work.docs_scored),
            (0, 0),
            "{index} {query}"
        );
    }
    // A phrase whose terms are all present but never adjacent also answers
    // nothing, wherever it sits in the AND.
    for query in [
        "common AND \\\"item1001 common\\\"",
        "\\\"item1001 common\\\" AND common",
    ] {
        let work = profile(&mut c, query);
        assert!(work.names.is_empty(), "{query}");
        assert_eq!((work.postings_read, work.docs_scored), (0, 0), "{query}");
    }
}

/// Everything but an unsatisfiable MUST keeps its normal path: a present
/// conjunction, OR, SHOULD, and NOT shapes read the posting lists and
/// answer.
#[test]
fn only_a_required_clause_short_circuits() {
    let mut c = corpus();
    for (query, hits, reads) in [
        // Present conjunctions: the rare term drives and the common list is
        // sought to its one document (1 + 1, ADR-0951); a required wildcard
        // cannot seek, so that conjunction reads both lists (600 + 1).
        ("common AND item1001", 1, 2),
        ("item1001 AND common", 1, 2),
        ("common AND item1001*", 1, 601),
        // An absent term beside present ones never ends an OR.
        ("common OR absent", 20, 600),
        ("absent OR common", 20, 600),
        ("common absent", 20, 600),
        ("item1001 absent", 1, 1),
        // A prohibited clause that matches nothing prohibits nothing.
        ("common AND NOT absent", 20, 600),
        ("common AND NOT zzz*", 20, 600),
    ] {
        let work = profile(&mut c, query);
        assert_eq!(work.names.len(), hits, "{query}");
        assert_eq!(work.postings_read, reads, "{query}");
        assert!(work.docs_scored > 0, "{query}");
    }
    // A SHOULD beside a satisfiable MUST is ignored, present or not.
    assert_eq!(profile(&mut c, "common AND item1001 absent").names.len(), 1);
    // The present conjunction answers the same through the procedure.
    let hits = fulltext_agree(&mut c, "Doc", "ft", "name", 20, "common AND item1001");
    assert_eq!(sorted_names(&hits), ["doc1001"]);
}
