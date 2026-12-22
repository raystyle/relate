//! Prefix wildcard (`prefix*`) fulltext queries over a large vocabulary
//! resolve through the corpus's lazy sorted term directory: the hits are
//! those the whole-dictionary scan finds, and an edit that rebuilds the
//! corpus rebuilds the directory with it (a stale directory would answer
//! from the old vocabulary).

use crate::common;

use common::fixtures::connection;
use common::fulltext::fulltext_agree;
use common::fulltext::sorted_names;
use common::rows::run;

const DOCS: usize = 3000;

fn names(c: &mut relate::Connection, query: &str) -> Vec<String> {
    sorted_names(&fulltext_agree(c, "Doc", "ft", "name", 5000, query))
}

/// `w0007x` is the only term of its document, so a prefix of `w00` names
/// exactly the documents 0..=99.
fn expected(range: std::ops::Range<usize>) -> Vec<String> {
    let mut names: Vec<String> = range.map(|i| format!("w{i:04}x")).collect();
    names.sort();
    names
}

#[test]
fn prefix_queries_over_a_large_vocabulary_return_the_matching_terms_only() {
    let mut c = connection();
    run(
        &mut c,
        &format!(
            "UNWIND range(0, {}) AS i CREATE (:Doc {{name: 'w' + right('0000' + toString(i), 4) + 'x'}})",
            DOCS - 1
        ),
    );
    run(
        &mut c,
        "CREATE FULLTEXT INDEX ft FOR (n:Doc) ON EACH [n.name]",
    );
    run(&mut c, "CALL db.awaitIndexes()");

    assert_eq!(names(&mut c, "w00*"), expected(0..100));
    assert_eq!(names(&mut c, "W00*"), expected(0..100), "case-insensitive");
    assert_eq!(names(&mut c, "w0123*"), expected(123..124));
    assert_eq!(names(&mut c, "w0123x*"), expected(123..124), "whole term");
    assert_eq!(names(&mut c, "w29*"), expected(2900..3000));
    assert_eq!(names(&mut c, "w3*"), Vec::<String>::new());
    assert_eq!(names(&mut c, "zzz*"), Vec::<String>::new());
    // A repeated query reads the built directory and answers the same.
    assert_eq!(names(&mut c, "w00*"), expected(0..100));
}

#[test]
fn an_edit_rebuilds_the_prefix_directory() {
    let mut c = connection();
    run(
        &mut c,
        &format!(
            "UNWIND range(0, {}) AS i CREATE (:Doc {{id: i, name: 'w' + right('0000' + toString(i), 4) + 'x'}})",
            DOCS - 1
        ),
    );
    run(
        &mut c,
        "CREATE FULLTEXT INDEX ft FOR (n:Doc) ON EACH [n.name]",
    );
    run(&mut c, "CALL db.awaitIndexes()");
    // Build the directory against the first vocabulary.
    assert_eq!(names(&mut c, "w00*"), expected(0..100));

    // A new term under the prefix appears; one under it is renamed away;
    // one is deleted.
    run(&mut c, "CREATE (:Doc {id: 9000, name: 'w00new'})");
    run(&mut c, "MATCH (n:Doc {id: 5}) SET n.name = 'elsewhere'");
    run(&mut c, "MATCH (n:Doc {id: 6}) DETACH DELETE n");
    let mut want = expected(0..100);
    want.retain(|n| n != "w0005x" && n != "w0006x");
    want.push("w00new".to_string());
    want.sort();
    assert_eq!(names(&mut c, "w00*"), want);
    assert_eq!(names(&mut c, "else*"), vec!["elsewhere".to_string()]);
    assert_eq!(names(&mut c, "w0005*"), Vec::<String>::new());
}

/// A wildcard's matching-term table and its union heap scale with the
/// vocabulary the pattern matches, not with the query: they are checked
/// against the expression budget before they grow (ADR-0463). A
/// short-prefix or leading-wildcard query over a large vocabulary is
/// refused on the typed expression cap while a selective one still answers.
#[test]
fn a_wildcard_over_a_large_vocabulary_is_refused_on_the_expression_cap() {
    // The unbuilt directory's charge (about 63 KiB here) fits; the 3000
    // matched terms' table and heap (131072 bytes at the grown capacity) do not.
    let (_dir, mut c) = common::fixtures::reopened_expression_capped(
        100_000,
        &[
            &format!(
                "UNWIND range(0, {}) AS i CREATE (:Doc {{name: 'w' + right('0000' + toString(i), 4) + 'x'}})",
                DOCS - 1
            ),
            "CREATE FULLTEXT INDEX ft FOR (n:Doc) ON EACH [n.name]",
            "CALL db.awaitIndexes()",
        ],
    );
    // A five-row window: the refusal is the matched-term table's, not the
    // answer's.
    let search = |query: &str| {
        format!(
            "MATCH (n:Doc) SEARCH n IN (FULLTEXT INDEX ft FOR '{query}' LIMIT 5) \
             SCORE AS score RETURN n.name AS name"
        )
    };
    assert_eq!(names(&mut c, "w00*"), expected(0..100));
    common::rows::refused_expression_cap(&mut c, &search("w*"));
    common::rows::refused_expression_cap(&mut c, &search("*x"));
    assert_eq!(names(&mut c, "w0123*"), expected(123..124));
}
