//! REL8-2618: a property SET/REMOVE on an UNWIND/FOR variable whose list
//! literal's elements all spell one non-map kind is the compile-time type
//! mismatch live Neo4j reports during semantic analysis — the same check a
//! WITH-projected or LET-bound literal already carries — whatever the row
//! count. Only the definitely-known shapes pin: maps, nulls, temporals,
//! dynamic sources and heterogeneous lists stay the runtime's.

use crate::common;

use relate::Value;

/// Both ticket repro shapes reject at compile time, beside the WITH/LET
/// controls that already did.
#[test]
fn a_statically_scalar_unwind_for_target_is_refused_at_compile_time() {
    let mut conn = common::fixtures::connection();
    for query in [
        "MATCH (n:Person) WHERE false UNWIND [1] AS t SET t.x = 1",
        "MATCH (n:Person) WHERE false FOR t IN [1] SET t.x = 1",
        "UNWIND [42] AS t SET t.x = 1",
        "UNWIND [42] AS t REMOVE t.x",
        "UNWIND ['a'] AS t SET t.x = 1",
        "UNWIND [[1]] AS t SET t.x = 1",
        // The agreeing controls, unchanged.
        "MATCH (n:Person) WHERE false WITH 1 AS t SET t.x = 1",
        "MATCH (n:Person) WHERE false LET t = 'a' SET t.x = 1",
    ] {
        let text = common::rows::err_text(conn.execute(query));
        assert!(
            text.contains("InvalidArgumentType: property access on a non-map value"),
            "{query}: {text}"
        );
    }
}

/// The agreeing null control and every not-definitely-known shape keep
/// their runtime behavior: accepted statically, answered per row (or, on
/// an empty input, never answered at all).
#[test]
fn undecided_element_types_keep_their_runtime_behavior() {
    let mut conn = common::fixtures::connection();
    for query in [
        "MATCH (n:Person) WHERE false WITH null AS t SET t.x = 1",
        "MATCH (n:Person) WHERE false UNWIND [null] AS t SET t.x = 1",
        "MATCH (n:Person) WHERE false UNWIND [] AS t SET t.x = 1",
        "MATCH (n:Person) WHERE false UNWIND [1, null] AS t SET t.x = 1",
        "MATCH (n:Person) WHERE false UNWIND [1, {a: 1}] AS t SET t.x = 1",
        "MATCH (n:Person) WHERE false UNWIND range(1, 3) AS t SET t.x = 1",
    ] {
        conn.execute(query)
            .unwrap_or_else(|error| panic!("{query}: {error}"));
    }
    // A parameter source is dynamic: accepted statically, answered per
    // row exactly as before.
    conn.query_with_params(
        "MATCH (n:Person) WHERE false UNWIND $p AS t SET t.x = 1",
        common::values::params(&[("p", Value::List(vec![Value::Int(1)].into()))]),
    )
    .unwrap_or_else(|error| panic!("parameter source: {error}"));
    let text = common::rows::err_text(conn.query_with_params(
        "UNWIND $p AS t SET t.x = 1",
        common::values::params(&[("p", Value::List(vec![Value::Int(1)].into()))]),
    ));
    assert!(text.contains("SET expected property"), "{text}");
    // A null target row skips the item (REL8-2596): no error, no write.
    conn.execute("UNWIND [null] AS t SET t.x = 1")
        .unwrap_or_else(|error| panic!("null target: {error}"));
}

/// A map element is settable-shaped: the static check admits it and the
/// runtime owns the outcome (a map target's per-row behavior is
/// unchanged).
#[test]
fn a_map_element_target_is_admitted_statically() {
    let mut conn = common::fixtures::connection();
    let text = common::rows::err_text(conn.execute("UNWIND [{a: 1}] AS t SET t.x = 1 RETURN t"));
    assert!(text.contains("SET expected property"), "{text}");
}

/// A scalar UNWIND element reused as a pattern variable keeps the
/// runtime's invalid-entity gate — the element typing feeds the
/// property-access rule only, never the pattern reuse conflict.
#[test]
fn a_scalar_element_reused_in_a_pattern_stays_a_runtime_gate() {
    let mut conn = common::fixtures::connection();
    conn.execute("CREATE (a:A)-[:R]->(b:B)").unwrap();
    let text = common::rows::err_text(
        conn.execute("UNWIND [1] AS m MATCH (a:A), (m)-[:R]->(b:B) RETURN count(*)"),
    );
    assert!(text.contains("Expected to be NODE"), "{text}");
}

/// The plan cache keys on the template text, which elides the list
/// literal: `UNWIND [{a: 1}] AS t RETURN t.x` (a map element — admitted,
/// cached) and `UNWIND [1] AS t RETURN t.x` (a scalar element —
/// rejected) share one template, so a hit must be vetoed into an
/// uncached compile that re-derives the element binding under the
/// current values (REL8-2618; the veto composes with the bound
/// float-site gate's). The read-classified shape pins it — writes never
/// insert into the cache — and the map-element sibling's template hit
/// proves the rejection faced a real hit, not a fresh template.
#[test]
fn a_template_hit_rederives_the_unwind_element_binding() {
    let mut conn = common::fixtures::connection();
    let first = common::rows::run(&mut conn, "UNWIND [{a: 1}] AS t RETURN t.x AS v");
    assert_eq!(
        first.plan_cache(),
        relate::PlanCacheOutcome::Miss,
        "the admitted shape compiles and caches"
    );
    let text = common::rows::err_text(conn.execute("UNWIND [1] AS t RETURN t.x AS v"));
    assert!(
        text.contains("InvalidArgumentType: property access on a non-map value"),
        "the template hit must be vetoed into a rejecting recompile: {text}"
    );
    // The admitted shape still hits its template afterwards: the
    // rejection never cached a poisoned plan.
    let sibling = common::rows::run(&mut conn, "UNWIND [{a: 2}] AS t RETURN t.x AS v");
    assert_eq!(
        sibling.plan_cache(),
        relate::PlanCacheOutcome::HitTemplate,
        "same template, still served from the cache"
    );

    // The veto covers every position that rejects the pinned kind, not
    // only property reads: a rejected-kinds builtin call too.
    assert_template_hit_is_vetoed(
        "UNWIND [{a: 1}] AS t RETURN properties(t) AS v",
        "UNWIND [1] AS t RETURN properties(t) AS v",
        "properties() needs a node, relationship, or map",
        "the rejected-kinds call must recompile too",
    );

    // And the binding propagates through a WITH/LET pass-through: the
    // veto must see the projected alias, not only the UNWIND alias.
    assert_template_hit_is_vetoed(
        "UNWIND [{a: 1}] AS t WITH t AS u RETURN u.x AS v",
        "UNWIND [1] AS t WITH t AS u RETURN u.x AS v",
        "InvalidArgumentType: property access on a non-map value",
        "the projected alias must veto the hit too",
    );

    // And the var-length rel reuse gate: a list element admits, a map
    // element rejects — the hit must not serve the rejected shape.
    assert_template_hit_is_vetoed(
        "UNWIND [[1]] AS r MATCH p = ()-[r*1..2]->() RETURN p",
        "UNWIND [{a: 1}] AS r MATCH p = ()-[r*1..2]->() RETURN p",
        "GroupVariableReuse",
        "the var-length reuse must recompile too",
    );

    // A name re-bound by a later clause reads its LIVE binding (the last
    // one), never the stale earlier entry: `u` is map-typed at the UNWIND
    // but element-typed after the WITH.
    assert_template_hit_is_vetoed(
        "UNWIND [{a: 1}] AS u UNWIND [{b: 2}] AS t WITH t AS u RETURN u.x AS v",
        "UNWIND [{a: 1}] AS u UNWIND [1] AS t WITH t AS u RETURN u.x AS v",
        "InvalidArgumentType: property access on a non-map value",
        "the shadowed alias must veto the hit",
    );

    // A WITH item reads the INCOMING scope, never an earlier item of the
    // same clause: `u` is element-typed after `x AS t` rebinds the name
    // the second item reads.
    assert_template_hit_is_vetoed(
        "UNWIND [{a: 1}] AS x UNWIND [{b: 2}] AS t WITH x AS t, t AS u RETURN u.x AS v",
        "UNWIND [{a: 1}] AS x UNWIND [1] AS t WITH x AS t, t AS u RETURN u.x AS v",
        "InvalidArgumentType: property access on a non-map value",
        "the incoming-scope read must veto the hit",
    );
}

/// Admit `admitted` into the plan cache on a fresh connection (a template
/// miss), then run `probe` — the same template — and expect it rejected with
/// an error holding `needle`. `why` names the position under test; the
/// `HitTemplate` proof stays with the first case above.
fn assert_template_hit_is_vetoed(admitted: &str, probe: &str, needle: &str, why: &str) {
    let mut conn = common::fixtures::connection();
    let first = common::rows::run(&mut conn, admitted);
    assert_eq!(first.plan_cache(), relate::PlanCacheOutcome::Miss, "{why}");
    common::rows::assert_rejected(&mut conn, probe, needle);
}
