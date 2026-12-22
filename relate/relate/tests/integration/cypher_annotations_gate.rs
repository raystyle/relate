//! The `cypher-annotations` preview gate, ENABLED side (ADR-0371): with
//! the feature enabled a clause-level `@name(params)` annotation parses, is
//! checked, and is discarded: the query answers exactly as it does without
//! it, and an invalid annotation is rejected. The scope is hidden
//! (ADR-0756): no preview source can name it, so this suite opts in
//! through the shared typed fixture, once per connection — sharing this
//! binary's process is safe: the closed side
//! (`cypher_annotations_closed.rs`) shares it, and no file in this binary sets
//! `RELATE_PREVIEW`.

use crate::common;

use relate::Value;

use relate::PreviewFeature;

#[test]
fn an_annotated_query_answers_as_the_plain_one_does() {
    let mut c = common::fixtures::gated_connection(&[PreviewFeature::CypherAnnotations]);
    let plain = c.query("UNWIND [1, 2, 3] AS x RETURN x").unwrap();
    for query in [
        "@profile() UNWIND [1, 2, 3] AS x RETURN x",
        "@a(\"v\") @b(name: \"x\", type: 2) UNWIND [1, 2, 3] AS x @c(k: [1, 2]) RETURN x",
    ] {
        let annotated = c.query(query).unwrap();
        assert_eq!(annotated.rows, plain.rows, "{query}");
    }
    assert_eq!(plain.rows[0].as_slice(), [Value::Int(1)]);
}

#[test]
fn an_invalid_annotation_is_rejected() {
    let mut c = common::fixtures::gated_connection(&[PreviewFeature::CypherAnnotations]);
    for query in [
        "@a($p) RETURN 1",
        "@a(1, 2) RETURN 1",
        "@a(k: 1, k: 2) RETURN 1",
        "@a(k: {b: {c: 1}}) RETURN 1",
        "RETURN 1 @a()",
    ] {
        c.query(query)
            .expect_err(&format!("{query} must be rejected"));
    }
}
