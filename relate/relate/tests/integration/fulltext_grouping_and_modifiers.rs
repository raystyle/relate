//! Fulltext grouping parentheses (`(...)`, `(a OR b)^2`), field groups
//! (`field:(a OR b)`), and `+`/`-`/`!` clause modifiers on both `SEARCH` and
//! `db.index.fulltext.query*` (ADR-0927).

use crate::common;

use common::fixtures::connection;
use common::fulltext::assert_agree_on_both_paths;
use common::fulltext::assert_syntax_error_on_both_paths;
use common::fulltext::fulltext_agree;
use common::fulltext::sorted_names;
use common::rows::run;
use relate::Value;

/// Six documents with overlapping `title` and `body` tokens — the corpus that
/// separates grouping precedence, field scoping, and `+`/`-`/`!` occurrence
/// rules from flat OR.
fn grouping_store() -> relate::Connection {
    let mut c = connection();
    run(
        &mut c,
        "CREATE (:Doc {name: 'd1', title: 'alpha beta', body: 'one'}), \
         (:Doc {name: 'd2', title: 'beta alpha', body: 'two'}), \
         (:Doc {name: 'd3', title: 'alpha', body: 'beta'}), \
         (:Doc {name: 'd4', title: 'gamma', body: 'alpha'}), \
         (:Doc {name: 'd5', title: 'beta gamma', body: 'delta'}), \
         (:Doc {name: 'd6', title: 'carrot', body: 'one'})",
    );
    run(
        &mut c,
        "CREATE FULLTEXT INDEX ft FOR (n:Doc) ON EACH [n.title, n.body]",
    );
    run(&mut c, "CALL db.awaitIndexes()");
    c
}

/// Grouping parentheses control boolean precedence (`(a OR b) AND c` vs
/// `a OR (b AND c)`), nest arbitrarily, and compose with `NOT`.
#[test]
fn grouping_parentheses_control_boolean_precedence_on_both_paths() {
    let mut c = grouping_store();
    assert_agree_on_both_paths(
        &mut c,
        ("Doc", "ft"),
        "name",
        10,
        &[
            // `(gamma OR one) AND beta`: d1 (beta+one) and d5 (beta+gamma).
            ("(gamma OR one) AND beta", &["d1", "d5"]),
            ("beta AND (gamma OR one)", &["d1", "d5"]),
            // `alpha OR (beta AND gamma)`: d1..d4 (alpha) plus d5 (beta+gamma).
            ("alpha OR (beta AND gamma)", &["d1", "d2", "d3", "d4", "d5"]),
            // `carrot OR (beta AND one)`: d6 (carrot) plus d1 (beta+one).
            ("carrot OR (beta AND one)", &["d1", "d6"]),
            // Nested groups: `(alpha AND (one OR two)) OR (gamma AND delta)`.
            (
                "(alpha AND (one OR two)) OR (gamma AND delta)",
                &["d1", "d2", "d5"],
            ),
            // Negated group: `beta AND NOT (one OR gamma)` -> d2, d3.
            ("beta AND NOT (one OR gamma)", &["d2", "d3"]),
            // Negated conjunction: `alpha AND NOT (beta AND one)` -> d2, d3, d4.
            ("alpha AND NOT (beta AND one)", &["d2", "d3", "d4"]),
            // Pure-negative group matches nothing.
            ("NOT (alpha OR beta)", &[]),
            ("beta AND (NOT one)", &[]),
            // Double-negated pure-negative group prohibits nothing.
            ("carrot AND NOT (NOT one)", &["d6"]),
        ],
    );

    // Excessive parenthesis nesting is rejected cleanly on both entry points
    // (65 levels = one past the parser's 64-level `MAX_GROUP_DEPTH` cap,
    // ADR-0927).
    let too_deep = format!("{}alpha{}", "(".repeat(65), ")".repeat(65));
    assert_syntax_error_on_both_paths(&mut c, ("Doc", "ft"), &[&too_deep]);
}

/// Field groups (`field:(...)`) distribute the field to unqualified terms
/// while allowing inner `other:` and `*:` overrides.
#[test]
fn field_groups_scope_terms_and_honor_inner_overrides() {
    let mut c = grouping_store();
    assert_agree_on_both_paths(
        &mut c,
        ("Doc", "ft"),
        "name",
        10,
        &[
            ("body:(alpha OR delta)", &["d4", "d5"]),
            ("title:(alpha)", &["d1", "d2", "d3"]),
            // Inner `body:` overrides enclosing `title:`.
            ("title:(beta AND body:(one OR delta))", &["d1", "d5"]),
            // Inner `*:` widens back to all indexed fields.
            ("title:(gamma AND *:alpha)", &["d4"]),
            // Quoted phrase inside field group.
            ("title:(\"alpha beta\" OR \"beta gamma\")", &["d1", "d5"]),
            // Unknown field group matches nothing.
            ("unknown:(alpha OR beta)", &[]),
        ],
    );
}

/// `+`, `-`, and `!` clause modifiers implement Lucene `Must` / `MustNot`
/// across terms, phrases, wildcards, field prefixes, and groups.
#[test]
fn clause_modifiers_match_lucene_occur_semantics() {
    let mut c = grouping_store();
    assert_agree_on_both_paths(
        &mut c,
        ("Doc", "ft"),
        "name",
        10,
        &[
            ("+alpha +beta", &["d1", "d2", "d3"]),
            ("alpha -beta", &["d4"]),
            ("alpha !beta", &["d4"]),
            ("alpha AND -beta", &["d4"]),
            ("alpha AND !beta", &["d4"]),
            ("+beta -one -gamma", &["d2", "d3"]),
            ("+(gamma one) +beta", &["d1", "d5"]),
            ("+beta -(one gamma)", &["d2", "d3"]),
            ("+beta !(one gamma)", &["d2", "d3"]),
            ("+title:alpha -body:beta", &["d1", "d2"]),
            ("+title:\"alpha beta\" -body:two", &["d1"]),
            (
                "+title:(alpha OR gamma) -body:delta",
                &["d1", "d2", "d3", "d4"],
            ),
            // Pure-negative modifier queries match nothing.
            ("-alpha", &[]),
            ("!alpha", &[]),
            ("-(alpha OR beta)", &[]),
            // `Should` beside `Must` is an optional score booster, never a filter.
            ("+carrot one", &["d6"]),
            ("+carrot nonexistent", &["d6"]),
        ],
    );
}

/// A group boost `(a OR b)^B` scales the matching group's contribution without
/// changing the match set, and a non-matching group contributes zero score.
#[test]
fn group_boost_scales_score_and_non_matching_groups_contribute_nothing() {
    let mut c = grouping_store();

    let plain = fulltext_agree(&mut c, "Doc", "ft", "name", 10, "(alpha OR gamma)");
    let boosted = fulltext_agree(&mut c, "Doc", "ft", "name", 10, "(alpha OR gamma)^3");
    assert_eq!(sorted_names(&plain), sorted_names(&boosted));
    for ((name_p, score_p), (name_b, score_b)) in plain.iter().zip(&boosted) {
        assert_eq!(name_p, name_b);
        assert!(
            (*score_b - 3.0 * *score_p).abs() < 1e-9,
            "{name_p}: plain={score_p} boosted={score_b}"
        );
    }

    // Zero group boost keeps matches with score 0.
    let zero = fulltext_agree(&mut c, "Doc", "ft", "name", 10, "(carrot)^0");
    assert_eq!(zero.len(), 1);
    assert_eq!(zero[0].0, "d6");
    assert_eq!(zero[0].1, 0.0);

    // Non-matching sub-group `(beta AND nonexistent)` must NOT leak `beta`'s
    // score into documents admitted by `alpha`: `alpha OR (beta AND nonexistent)`
    // scores identically to bare `alpha`.
    let bare_alpha = fulltext_agree(&mut c, "Doc", "ft", "name", 10, "alpha");
    let with_failed_group = fulltext_agree(
        &mut c,
        "Doc",
        "ft",
        "name",
        10,
        "alpha OR (beta AND nonexistent)^10",
    );
    assert_eq!(bare_alpha, with_failed_group);

    // `Should` beside `Must` boosts documents that also carry the `Should` term.
    let boost_should = fulltext_agree(&mut c, "Doc", "ft", "name", 10, "+beta one^5");
    assert_eq!(boost_should[0].0, "d1");
}

/// Escaped parentheses and clause modifiers stay literal OR terms on both
/// entry points rather than acting as grouping or `Must`/`MustNot` syntax.
#[test]
fn escaped_parentheses_and_modifiers_stay_literal_terms() {
    let mut c = grouping_store();
    assert_agree_on_both_paths(
        &mut c,
        ("Doc", "ft"),
        "name",
        10,
        &[
            (r"\(carrot\)", &["d6"]),
            (r"\+carrot \-delta \!two", &["d2", "d5", "d6"]),
        ],
    );
}

/// Relationship fulltext indexes share identical grouping and modifier
/// semantics across `db.index.fulltext.queryRelationships` and `SEARCH`.
#[test]
fn relationship_indexes_honor_grouping_and_modifiers() {
    let mut c = connection();
    run(
        &mut c,
        "CREATE (:N {id: 1})-[:R {note: 'red fox'}]->(:N {id: 2}), \
         (:N {id: 3})-[:R {note: 'blue fox'}]->(:N {id: 4}), \
         (:N {id: 5})-[:R {note: 'red wolf'}]->(:N {id: 6})",
    );
    run(
        &mut c,
        "CREATE FULLTEXT INDEX relFt FOR ()-[r:R]-() ON EACH [r.note]",
    );
    run(&mut c, "CALL db.awaitIndexes()");

    let proc_res = run(
        &mut c,
        "CALL db.index.fulltext.queryRelationships('relFt', '+(red blue) -wolf') \
         YIELD relationship RETURN relationship.note AS note ORDER BY note ASC",
    );
    let search_res = run(
        &mut c,
        "MATCH ()-[r:R]->() \
         SEARCH r IN (FULLTEXT INDEX relFt FOR '+(red blue) -wolf' LIMIT 10) \
         RETURN r.note AS note ORDER BY note ASC",
    );
    assert_eq!(proc_res.rows, search_res.rows);
    assert_eq!(
        proc_res.rows,
        vec![
            vec![Value::String("blue fox".into())],
            vec![Value::String("red fox".into())],
        ]
    );
}
