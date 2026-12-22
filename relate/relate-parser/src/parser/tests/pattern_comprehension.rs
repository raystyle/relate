//! Pattern comprehension body grammar pins, split out of `patterns.rs`: the
//! quantified-relationship rejection, its legacy acceptance neighbours and
//! the rows proving the rule stays inside the comprehension body.

use super::*;

#[test]
fn test_pattern_comprehension_rejects_quantified_relationships() {
    for quantifier in ["{1,2}", "{2}", "{,2}", "{1,}", "+", "*"] {
        for body in [
            format!("(a:Person)-[:KNOWS]->{quantifier}(b)"),
            format!("(a:Person)-->{quantifier}(b)"),
            format!("(a:Person)<-[:KNOWS]-{quantifier}(b)"),
            format!("p = (a:Person)-[:KNOWS]->{quantifier}(b)"),
            format!("(a)-[:KNOWS]->(c)-[:KNOWS]->{quantifier}(b)"),
        ] {
            let query = format!("RETURN [{body} | 1]");
            let err = parse(&query).expect_err(&query);
            assert!(
                err.to_string()
                    .contains("QuantifiedRelationshipInPatternComprehension"),
                "{query}: {err}"
            );
        }
    }
}

#[test]
fn test_pattern_comprehension_keeps_legacy_variable_length_and_quantified_groups() {
    for query in [
        "RETURN [(a:Person)-[:KNOWS*1..2]->(b) | b.name]",
        "RETURN [(a)-[:KNOWS*]->(b) | b]",
        "RETURN [p = (a)((x)-[:R]->(y))+(b) | 1]",
        "RETURN [p = (a)-[:KNOWS*2]-(b) WHERE b.x > 1 | b]",
        "MATCH (a)-[:KNOWS]->{1,2}(b) RETURN [(b)-[:LIKES]->(c) | c]",
    ] {
        assert!(parse(query).is_ok(), "{query}");
    }
}

#[test]
fn test_quantified_relationship_rule_stays_in_the_comprehension_body() {
    for query in [
        "MATCH (a)-[:KNOWS]->{1,2}(b) RETURN b",
        "MATCH ((a)-[:KNOWS]->(b)){1,2} RETURN b",
        "MATCH (a) WHERE (a)-->+(b) RETURN a",
        "MATCH (a) WHERE EXISTS { (a)-[:R]->{1,2}(b) } RETURN a",
    ] {
        assert!(parse(query).is_ok(), "{query}");
    }
}

#[test]
fn test_pattern_comprehension_rejects_quantified_relationships_in_an_adopted_group() {
    let query = "RETURN [p = ((a)-->+(b)) | 1]";
    let err = parse(query).expect_err(query);
    assert!(
        err.to_string()
            .contains("QuantifiedRelationshipInPatternComprehension"),
        "{query}: {err}"
    );
    parse_ok("RETURN [p = ((a)-[:R*1..2]->(b)) | 1]");
}
