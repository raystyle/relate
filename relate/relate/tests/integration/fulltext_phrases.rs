//! Exact fulltext phrase terms (`"alpha beta"`, `field:"alpha beta"`) and
//! natural-language query-character escaping on both `SEARCH` and
//! `db.index.fulltext.query*` (ADR-0805).

use crate::common;

use common::fixtures::connection;
use common::fulltext::fulltext_agree;
use common::fulltext::sorted_names;
use common::rows::{column_strings, run};

/// Exact phrase terms match adjacent tokens in order inside one indexed field
/// only, and compose with field prefixes, boosts, and boolean operators; an
/// unquoted escaped separator (`alpha\ beta`) stays ordinary OR terms like
/// Neo4j / Lucene.
#[test]
fn exact_phrases_match_adjacent_tokens_within_one_field() {
    let mut c = connection();
    run(
        &mut c,
        "CREATE (:Doc {id: 1, title: 'alpha beta', body: 'one'}), \
         (:Doc {id: 2, title: 'beta alpha', body: 'two'}), \
         (:Doc {id: 3, title: 'alpha', body: 'beta'}), \
         (:Doc {id: 4, title: 'gamma', body: 'alpha'}), \
         (:Doc {id: 5, title: 'beta gamma', body: 'delta'})",
    );
    run(
        &mut c,
        "CREATE FULLTEXT INDEX ft FOR (n:Doc) ON EACH [n.title, n.body]",
    );
    run(&mut c, "CALL db.awaitIndexes()");

    for (query, expected) in [
        // Only id=1 has `alpha beta` in order inside one field: id=2 is
        // reversed (`beta alpha`) and id=3 splits them across `title`/`body`.
        ("\"alpha beta\"", vec!["alpha beta"]),
        ("\"beta alpha\"", vec!["beta alpha"]),
        ("title:\"alpha beta\"", vec!["alpha beta"]),
        ("body:\"alpha beta\"", vec![]),
        // Unquoted backslash escape emits OR terms, matching Neo4j / Lucene.
        (
            "alpha\\ beta",
            vec!["alpha", "alpha beta", "beta alpha", "beta gamma", "gamma"],
        ),
        (
            "\"alpha beta\" OR \"beta gamma\"",
            vec!["alpha beta", "beta gamma"],
        ),
        (
            "alpha AND NOT \"alpha beta\"",
            vec!["alpha", "beta alpha", "gamma"],
        ),
    ] {
        assert_eq!(
            sorted_names(&fulltext_agree(&mut c, "Doc", "ft", "title", 10, query)),
            expected,
            "{query}"
        );
    }
}

/// Quoting natural-language punctuation matches an exact phrase; escaping
/// individual syntax characters preserves ordinary term/OR matching.
#[test]
fn natural_language_quoting_and_backslash_escaping() {
    let mut c = connection();
    run(
        &mut c,
        "CREATE (:Note {name: 'gpt', title: 'GPT-4: overview'}), \
         (:Note {name: 'gpt_rev', title: 'overview GPT-4'}), \
         (:Note {name: 'gpt_split', title: '4 notes on GPT'}), \
         (:Note {name: 'attn', title: 'what is (attention)?'})",
    );
    run(
        &mut c,
        "CREATE FULLTEXT INDEX n_std FOR (n:Note) ON EACH [n.title]",
    );
    run(&mut c, "CALL db.awaitIndexes()");

    assert_eq!(
        sorted_names(&fulltext_agree(
            &mut c,
            "Note",
            "n_std",
            "name",
            10,
            "\"GPT-4: overview\""
        )),
        vec!["gpt"]
    );
    assert_eq!(
        sorted_names(&fulltext_agree(
            &mut c,
            "Note",
            "n_std",
            "name",
            10,
            r"GPT-4\: overview"
        )),
        vec!["gpt", "gpt_rev", "gpt_split"]
    );
    assert_eq!(
        sorted_names(&fulltext_agree(
            &mut c,
            "Note",
            "n_std",
            "name",
            10,
            "\"what is (attention)?\""
        )),
        vec!["attn"]
    );
    assert_eq!(
        sorted_names(&fulltext_agree(
            &mut c,
            "Note",
            "n_std",
            "name",
            10,
            r"what is \(attention\)\?"
        )),
        vec!["attn"]
    );
}

/// An adjacent phrase must fit inside one string-list element.
#[test]
fn phrases_do_not_cross_string_list_element_boundaries() {
    let mut c = connection();
    run(
        &mut c,
        "CREATE (:Note {name: 'split', tags: ['alpha', 'beta']}), \
         (:Note {name: 'together', tags: ['alpha beta']})",
    );
    run(
        &mut c,
        "CREATE FULLTEXT INDEX n_tags FOR (n:Note) ON EACH [n.tags]",
    );
    run(&mut c, "CALL db.awaitIndexes()");

    assert_eq!(
        sorted_names(&fulltext_agree(
            &mut c,
            "Note",
            "n_tags",
            "name",
            10,
            "tags:\"alpha beta\""
        )),
        vec!["together"]
    );
}

/// `cat`, `n` removed stop words, `hat`: the phrase whose position gap is
/// `n + 1` under the `english` analyzer.
fn stop_word_phrase(n: usize) -> String {
    format!("cat {}hat", "the ".repeat(n))
}

#[test]
fn stop_word_gaps_do_not_bridge_node_list_elements() {
    let mut c = connection();
    let phrase = stop_word_phrase(100);
    run(
        &mut c,
        &format!(
            "CREATE (:Doc {{name: 'split', t: ['cat', 'hat']}}), \
             (:Doc {{name: 'scalar', t: '{phrase}'}}), \
             (:Doc {{name: 'list', t: ['cat', 'hat', '{phrase}']}}), \
             (:Doc {{name: 'adjacent', t: 'cat hat'}})"
        ),
    );
    run(
        &mut c,
        "CREATE FULLTEXT INDEX ft FOR (n:Doc) ON EACH [n.t] \
         OPTIONS {indexConfig: {`fulltext.analyzer`: 'english'}}",
    );
    run(&mut c, "CALL db.awaitIndexes()");

    let query = format!("\"{phrase}\"");
    let hits = fulltext_agree(&mut c, "Doc", "ft", "name", 10, &query);
    assert_eq!(sorted_names(&hits), ["list", "scalar"]);
    let top = column_strings(
        &mut c,
        &format!(
            "CALL db.index.fulltext.queryNodes('ft', '{query}', {{limit: 1}}) \
             YIELD node RETURN node.name"
        ),
    );
    assert_eq!(top, ["scalar"]);
}

/// Stop-word gaps of 99..=102 words around the list gap, an element made
/// only of stop words, three elements, and stop words leading or trailing
/// an element: a phrase matches exactly where one element (or one scalar
/// string) holds all its words, and never across a boundary.
#[test]
fn stop_word_gaps_around_the_list_gap_never_bridge_elements() {
    let mut c = connection();
    let gaps = [99, 100, 101, 102];
    let mut creates = vec![
        "(:Doc {name: 'split', t: ['cat', 'hat']})".to_string(),
        "(:Doc {name: 'adjacent', t: 'cat hat'})".to_string(),
        "(:Doc {name: 'empty_middle', t: ['cat', 'the the', 'hat']})".to_string(),
        "(:Doc {name: 'three', t: ['a cat', 'hat b', 'c']})".to_string(),
        "(:Doc {name: 'lead_trail', t: ['cat the', 'the hat']})".to_string(),
        "(:Doc {name: 'trail_lead', t: ['cat the the', 'the the hat']})".to_string(),
    ];
    for n in gaps {
        let phrase = stop_word_phrase(n);
        creates.push(format!("(:Doc {{name: 'scalar{n}', t: '{phrase}'}})"));
        creates.push(format!(
            "(:Doc {{name: 'listed{n}', t: ['x', '{phrase}', 'y']}})"
        ));
    }
    run(&mut c, &format!("CREATE {}", creates.join(", ")));
    run(
        &mut c,
        "CREATE FULLTEXT INDEX ft FOR (n:Doc) ON EACH [n.t] \
         OPTIONS {indexConfig: {`fulltext.analyzer`: 'english'}}",
    );
    run(&mut c, "CALL db.awaitIndexes()");

    for n in gaps {
        let hits = fulltext_agree(
            &mut c,
            "Doc",
            "ft",
            "name",
            20,
            &format!("\"{}\"", stop_word_phrase(n)),
        );
        assert_eq!(
            sorted_names(&hits),
            [format!("listed{n}"), format!("scalar{n}")],
            "gap of {n} stop words"
        );
    }
    // The adjacent phrase fits only the one element that holds both words;
    // none of the list shapes above bridge it (`three`'s `hat` leads its
    // own element, `a cat` ends its predecessor).
    let hits = fulltext_agree(&mut c, "Doc", "ft", "name", 20, "\"cat hat\"");
    assert_eq!(sorted_names(&hits), ["adjacent"]);
}

#[test]
fn stop_word_gaps_do_not_bridge_relationship_list_elements() {
    let mut c = connection();
    let phrase = stop_word_phrase(100);
    run(
        &mut c,
        &format!(
            "CREATE ()-[:REL {{name: 'split', t: ['cat', 'hat']}}]->(), \
             ()-[:REL {{name: 'list', t: ['cat', '{phrase}']}}]->(), \
             ()-[:REL {{name: 'cat', t: 'cat'}}]->()"
        ),
    );
    run(
        &mut c,
        "CREATE FULLTEXT INDEX ft FOR ()-[r:REL]-() ON EACH [r.t] \
         OPTIONS {indexConfig: {`fulltext.analyzer`: 'english'}}",
    );
    run(&mut c, "CALL db.awaitIndexes()");

    let hits = column_strings(
        &mut c,
        &format!(
            "CALL db.index.fulltext.queryRelationships('ft', '\"{phrase}\"') \
             YIELD relationship RETURN relationship.name"
        ),
    );
    assert_eq!(hits, ["list"]);
    let top = column_strings(
        &mut c,
        &format!(
            "MATCH ()-[r:REL]->() \
             SEARCH r IN (FULLTEXT INDEX ft FOR '\"{phrase}\"' LIMIT 1) \
             RETURN r.name"
        ),
    );
    assert_eq!(top, hits);
}

/// Under the `english` analyzer, dropped stop words leave position gaps so
/// `"cat in the hat"` and `"cat hat"` stay distinct.
#[test]
fn english_analyzer_preserves_stop_word_position_gaps() {
    let mut c = connection();
    run(
        &mut c,
        "CREATE (:Note {name: 'cat_gap', title: 'The cat in the hat'}), \
         (:Note {name: 'cat_adj', title: 'cat hat'})",
    );
    run(
        &mut c,
        "CREATE FULLTEXT INDEX n_en FOR (n:Note) ON EACH [n.title] \
         OPTIONS {indexConfig: {`fulltext.analyzer`: 'english'}}",
    );
    run(&mut c, "CALL db.awaitIndexes()");

    assert_eq!(
        sorted_names(&fulltext_agree(
            &mut c,
            "Note",
            "n_en",
            "name",
            10,
            "\"cat in the hat\""
        )),
        vec!["cat_gap"]
    );
    assert_eq!(
        sorted_names(&fulltext_agree(
            &mut c,
            "Note",
            "n_en",
            "name",
            10,
            "\"cat hat\""
        )),
        vec!["cat_adj"]
    );
}

/// Exact phrases honor `standard-folding` diacritic/ligature folding and CJK
/// token order under the standard tokenizer.
#[test]
fn phrases_work_with_accent_folding_and_cjk() {
    let mut c = connection();
    run(
        &mut c,
        "CREATE (:FoldNote {name: 'fold', title: 'Eifrém Straße'}), \
         (:CjkNote {name: 'cjk', title: '中文搜索引擎'})",
    );
    run(
        &mut c,
        "CREATE FULLTEXT INDEX n_fold FOR (n:FoldNote) ON EACH [n.title] \
         OPTIONS {indexConfig: {`fulltext.analyzer`: 'standard-folding'}}",
    );
    run(
        &mut c,
        "CREATE FULLTEXT INDEX n_cjk FOR (n:CjkNote) ON EACH [n.title]",
    );
    run(&mut c, "CALL db.awaitIndexes()");

    assert_eq!(
        sorted_names(&fulltext_agree(
            &mut c,
            "FoldNote",
            "n_fold",
            "name",
            10,
            "\"eifrem strasse\""
        )),
        vec!["fold"]
    );
    assert_eq!(
        sorted_names(&fulltext_agree(
            &mut c,
            "CjkNote",
            "n_cjk",
            "name",
            10,
            "\"搜索\""
        )),
        vec!["cjk"]
    );
    assert_eq!(
        sorted_names(&fulltext_agree(
            &mut c,
            "CjkNote",
            "n_cjk",
            "name",
            10,
            "\"索搜\""
        )),
        Vec::<String>::new()
    );
}

/// Relationship fulltext indexes match exact phrases identically on
/// `db.index.fulltext.queryRelationships` and `SEARCH`.
#[test]
fn relationship_fulltext_index_matches_exact_phrases() {
    let mut c = connection();
    run(
        &mut c,
        "CREATE (:A {id: 1})-[:REL {note: 'red fox jumped'}]->(:A {id: 2}), \
         (:A {id: 3})-[:REL {note: 'fox red jumped'}]->(:A {id: 4})",
    );
    run(
        &mut c,
        "CREATE FULLTEXT INDEX r_std FOR ()-[r:REL]-() ON EACH [r.note]",
    );
    run(&mut c, "CALL db.awaitIndexes()");

    let rel_proc = run(
        &mut c,
        "CALL db.index.fulltext.queryRelationships('r_std', '\"red fox\"') \
         YIELD relationship RETURN relationship.note AS note",
    );
    assert_eq!(rel_proc.rows.len(), 1);
    assert_eq!(
        rel_proc.rows[0][0],
        relate::Value::String("red fox jumped".into())
    );
    let rel_search = run(
        &mut c,
        "MATCH ()-[r:REL]->() \
         SEARCH r IN (FULLTEXT INDEX r_std FOR '\"red fox\"' LIMIT 10) \
         RETURN r.note AS note",
    );
    assert_eq!(rel_search.rows, rel_proc.rows);
}
