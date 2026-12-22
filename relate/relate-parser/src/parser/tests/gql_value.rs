use super::*;

#[test]
fn parses_single_and_multiple_value_clauses() {
    let single = parse_ok("VALUE x = true RETURN x");
    assert_eq!(single.value_defs.len(), 1);
    assert_eq!(single.value_defs[0].bindings.len(), 1);
    assert_eq!(single.value_defs[0].bindings[0].name, "x");
    assert!(single.arm_value_defs.is_empty());

    let same_clause = parse_ok("VALUE x = true, y = false RETURN x, y");
    assert_eq!(same_clause.value_defs.len(), 1);
    assert_eq!(same_clause.value_defs[0].bindings.len(), 2);
    assert_eq!(same_clause.value_defs[0].bindings[0].name, "x");
    assert_eq!(same_clause.value_defs[0].bindings[1].name, "y");

    let separate_clauses = parse_ok("VALUE x = 1 value y = x + 1 RETURN x + y AS z");
    assert_eq!(separate_clauses.value_defs.len(), 2);
    assert_eq!(separate_clauses.value_defs[0].bindings[0].name, "x");
    assert_eq!(separate_clauses.value_defs[1].bindings[0].name, "y");
}

#[test]
fn parses_value_in_all_procedure_specification_positions() {
    for query in [
        "{ VALUE x = 1 RETURN x }",
        "CALL () { VALUE x = 1 RETURN x } RETURN x",
        "UNWIND [1, 2] AS r CALL (r) { VALUE x = r + 1 RETURN x } RETURN r, x",
        "WHEN true THEN { VALUE x = 1 RETURN x }",
        "VALUE x = 1 WHEN true THEN RETURN x",
        "RETURN EXISTS { VALUE x = 1 RETURN x } AS res",
        "RETURN COUNT { VALUE x = 1 RETURN x } AS res",
        "RETURN COLLECT { VALUE x = 1 RETURN x } AS res",
        "DEFINE PROCEDURE p() { VALUE x = 1 RETURN x AS a } CALL p() YIELD a RETURN a",
        "DEFINE FUNCTION f() { VALUE x = 1 RETURN x LIMIT 1 } RETURN f()",
        "DEFINE FUNCTION f(a) = a + 1 VALUE x = 1 VALUE y = f(x) RETURN y",
        "VALUE x = 1 USE neo4j RETURN x",
        "VALUE value = 1 RETURN value",
    ] {
        parse_ok(query);
    }
}

#[test]
fn brace_wrapped_union_arms_isolate() {
    let union_arms = parse_ok("{ VALUE x = 1 RETURN x } UNION { VALUE x = 1 RETURN x }");
    assert!(union_arms.value_defs.is_empty());
    assert_eq!(union_arms.arm_value_defs.len(), 1);
    assert!(!matches!(
        union_arms.clauses.first(),
        Some(Clause::CallSubquery(_))
    ));
    let arm2 = &union_arms.union.as_ref().unwrap().statement;
    assert!(arm2.value_defs.is_empty());
    assert_eq!(arm2.arm_value_defs.len(), 1);
}

#[test]
fn outer_value_defs_stay_outside_arm_isolation() {
    let outer_plus_arms =
        parse_ok("VALUE x = 1 { VALUE y = 2 RETURN x, y } UNION { VALUE y = 3 RETURN x, y }");
    assert_eq!(outer_plus_arms.value_defs.len(), 1);
    assert_eq!(outer_plus_arms.value_defs[0].bindings[0].name, "x");
    assert_eq!(outer_plus_arms.arm_value_defs.len(), 1);
    assert_eq!(outer_plus_arms.arm_value_defs[0].bindings[0].name, "y");
    let arm2 = &outer_plus_arms.union.as_ref().unwrap().statement;
    assert!(arm2.value_defs.is_empty());
    assert_eq!(arm2.arm_value_defs.len(), 1);
    assert_eq!(arm2.arm_value_defs[0].bindings[0].name, "y");
}

#[test]
fn braced_value_arm_before_next_keeps_arm_scope() {
    let braced_next = parse_ok("{ VALUE x = 1 RETURN x AS a } NEXT RETURN a");
    // Single-part braced arm: the splice moved the definitions to arm
    // scope at the brace exit, so no synthetic CALL wraps it.
    assert!(braced_next.value_defs.is_empty());
    assert_eq!(braced_next.arm_value_defs.len(), 1);
    assert!(braced_next.next.is_some());
}

#[test]
fn nested_brace_isolates_only_its_own_arm() {
    let nested_brace = parse_ok("VALUE x = 1 { VALUE y = 2 RETURN x, y }");
    // The outer block's definitions stay at statement level; only the
    // braced arm's own definitions move to arm scope.
    assert_eq!(nested_brace.value_defs.len(), 1);
    assert_eq!(nested_brace.arm_value_defs.len(), 1);
}

#[test]
fn mid_chain_braced_composite_wraps() {
    let mid_chain_braced_composite = parse_ok(
        "RETURN 1 AS a NEXT { VALUE x = 2 RETURN a + x AS b UNION RETURN 3 AS b } NEXT RETURN b",
    );
    // The braced composite stage keeps statement-level definitions, so
    // the NEXT attach wraps it into an opaque synthetic CALL; the last
    // stage carries none at either level.
    let mid = mid_chain_braced_composite.next.as_ref().unwrap();
    assert!(mid.value_defs.is_empty());
    assert!(matches!(mid.clauses.first(), Some(Clause::CallSubquery(_))));
    let last = mid.next.as_ref().unwrap();
    assert!(last.value_defs.is_empty());
    assert!(last.arm_value_defs.is_empty());
}

#[test]
fn value_stays_an_ordinary_identifier_outside_procedure_head() {
    for query in [
        "MATCH (value:VALUE {value: 1}) RETURN value.value AS value",
        "WITH 1 AS value RETURN value",
        "LET value = 1 RETURN value",
        "UNWIND [1, 2] AS value RETURN value",
        "WITH 1 AS value CALL (value) { RETURN value + 1 AS out } RETURN value, out",
    ] {
        let stmt = parse_ok(query);
        assert!(stmt.value_defs.is_empty(), "{query}");
        assert!(stmt.arm_value_defs.is_empty(), "{query}");
    }
}

#[test]
fn value_defs_participate_in_statement_equality() {
    // The hand-written `PartialEq` (which excludes only `brace_wrapped`,
    // per its doc) must compare the VALUE fields: two statements differing
    // only in a VALUE binding — statement-level or arm-level — are not
    // equal, so a future field cannot silently drop out of the comparison.
    assert_ne!(
        parse_ok("VALUE x = 1 RETURN x"),
        parse_ok("VALUE y = 1 RETURN x")
    );
    assert_ne!(
        parse_ok("{ VALUE x = 1 RETURN x }"),
        parse_ok("{ VALUE x = 2 RETURN x }")
    );
    assert_eq!(
        parse_ok("VALUE x = 1 RETURN x"),
        parse_ok("VALUE x = 1 RETURN x")
    );
}

#[test]
fn rejects_value_in_disallowed_positions() {
    for query in [
        "USE neo4j VALUE x = 1 RETURN x",
        "LET x = 1 VALUE y = 2 RETURN x, y",
        "MATCH (n) VALUE x = 1 RETURN n, x",
        "RETURN 1 AS x NEXT VALUE y = x + 1 RETURN y",
        "VALUE x = 1 RETURN x UNION VALUE x = 2 RETURN x",
        "VALUE x = 1 DEFINE FUNCTION f(a) = a + 1 RETURN f(x)",
        "VALUE x = 1",
        "{ VALUE x = 1 }",
        "VALUE x = 1 UNION RETURN 1",
        "VALUE x = 1 NEXT RETURN 1",
        "WHEN true THEN VALUE x = 1 RETURN x",
    ] {
        assert!(parse(query).is_err(), "expected parse error for: {query}");
    }
}
