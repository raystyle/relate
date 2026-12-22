use super::*;

fn validate(query: &str) -> Result<(), String> {
    crate::validate::parse_and_validate(query, validate_index_hints)
}

/// 42N62: an index or scan hint must name a variable the pattern binds (live
/// Neo4j 2026.09).
#[test]
fn an_undefined_hint_variable_is_42n62() {
    for query in [
        "MATCH (n:Person)-->() USING INDEX m:Person(name) WHERE n.name = 'kabam' RETURN n",
        "MATCH (n:Person)-->() USING SCAN m:Person RETURN n",
        // A forward reference to a variable only bound in a later MATCH is 42N62.
        "MATCH (n:Person) USING SCAN m:Person MATCH (m:Person) RETURN n, m",
    ] {
        let err = validate(query).unwrap_err();
        assert!(err.contains("not defined"), "{query}: {err}");
    }
}

/// 42N76: an index or scan hint must be fulfillable by the pattern's label and
/// (for index hints) the WHERE predicate (all live Neo4j 2026.09).
#[test]
fn unfulfillable_index_hints_are_rejected() {
    for query in [
        // The pattern's node carries no hinted label.
        "MATCH (n) USING INDEX n:Person(name) WHERE n.name = 'Johan' RETURN n",
        "MATCH (n) USING INDEX n:N(prop) WHERE n:B AND n.prop = 'hello' RETURN n",
        // The label matches only case-insensitively.
        "MATCH (n:Person) USING INDEX n:person(name) WHERE n.name = 'Johan' RETURN n",
        // The predicate uses a different property.
        "MATCH (n:Person) USING INDEX n:Person(name) WHERE n.lastname = 'Teleman' RETURN n",
        // The hinted variable is a relationship.
        "MATCH ()-[n]-() USING INDEX n:Person(name) WHERE n.name = 'Johan' RETURN n",
        // `id()`/`elementId()` is not an index-usable value.
        "MATCH (n:Person) USING INDEX n:Person(id) WHERE n.id = id(n) RETURN n",
        "MATCH (n:Person) USING INDEX n:Person(id) WHERE n.id = elementId(n) RETURN n",
        // A RANGE or TEXT hint is not a point seek: a bounding box or
        // distance radius does not fulfil it (one row per kind).
        "MATCH (p:Label) USING RANGE INDEX p:Label(prop) \
         WHERE point.withinBBox(p.prop, point({x:1, y:1}), point({x:2, y:2})) RETURN p",
        "MATCH (p:Label) USING TEXT INDEX p:Label(prop) \
         WHERE point.withinBBox(p.prop, point({x:1, y:1}), point({x:2, y:2})) RETURN p",
        "MATCH (p:Label) USING RANGE INDEX p:Label(prop) \
         WHERE point.distance(p.prop, point({x:1, y:1})) < 5.0 RETURN p",
        "MATCH (p:Label) USING TEXT INDEX p:Label(prop) \
         WHERE point.distance(p.prop, point({x:1, y:1})) < 5.0 RETURN p",
        // Unbounded `point.distance` (`>` / `=`) is not a point seek.
        "MATCH (p:Label) USING POINT INDEX p:Label(prop) \
         WHERE point.distance(p.prop, point({x:1, y:1})) > 5.0 RETURN p",
        "MATCH (p:Label) USING POINT INDEX p:Label(prop) \
         WHERE point.distance(p.prop, point({x:1, y:1})) = 5.0 RETURN p",
        // Malformed `point.withinBBox` arity is not a point seek.
        "MATCH (p:Label) USING POINT INDEX p:Label(prop) \
         WHERE point.withinBBox(p.prop) RETURN p",
        // A relationship hint whose pattern carries another type.
        "MATCH ()-[r:OTHER]->() USING INDEX r:REL(age) WHERE r.age > 1 RETURN r",
        // An inline map on another property, or an id() value, does not
        // serve the hinted property.
        "MATCH (n:Person {lastname: 'T'}) USING INDEX n:Person(name) RETURN n",
        "MATCH (n:Person {id: id(n)}) USING INDEX n:Person(id) RETURN n",
        // `IN` over an id() list is no index seek either.
        "MATCH (n:Person) USING INDEX n:Person(id) WHERE n.id IN id(n) RETURN n",
        // A TEXT hint over an inline map holding a non-string.
        "MATCH (n:Person {name: 1}) USING TEXT INDEX n:Person(name) RETURN n",
        // The inline map belongs to the other node.
        "MATCH (n:Person), (m:Person {name: 'J'}) USING INDEX n:Person(name) RETURN n",
        // No compatible predicate at all.
        "MATCH (n:Person) USING INDEX n:Person(age) RETURN n",
        // `IS NULL` is not index-servable; live rejects the `NOT … IS NULL`
        // spelling too (the same meaning as `IS NOT NULL`, still 42N76).
        "MATCH (n:User) USING INDEX n:User(email) WHERE n.email IS NULL RETURN n",
        "MATCH (n:User) USING INDEX n:User(email) WHERE NOT n.email IS NULL RETURN n",
        // A TEXT or POINT index hint is not served by `IS NOT NULL`.
        "MATCH (n:User) USING TEXT INDEX n:User(email) WHERE n.email IS NOT NULL RETURN n",
        "MATCH (n:User) USING POINT INDEX n:User(loc) WHERE n.loc IS NOT NULL RETURN n",
        // A disjunctive label *predicate* asserts no single label (the
        // pattern's own disjunction is the accepted arm form, in the
        // accepted table below).
        "MATCH (n) USING INDEX n:A(p) WHERE n:A|B AND n.p = 1 RETURN n",
        // A label predicate under `OR` or `NOT` asserts nothing either.
        "MATCH (n) USING INDEX n:A(p) WHERE n:A OR n.p = 1 RETURN n",
        "MATCH (n) USING INDEX n:A(p) WHERE (n:A OR n:B) AND n.p = 1 RETURN n",
        "MATCH (n) USING INDEX n:A(p) WHERE NOT n:A AND n.p = 1 RETURN n",
        "MATCH (n) USING INDEX n:A(p) WHERE NOT (n:A) AND n.p = 1 RETURN n",
        // A pattern label disjunction serves only its arms' labels: the
        // hinted label is not an arm, or is only case-insensitively
        // equal to one, or sits under a negation or a wildcard.
        "MATCH (n:Person|Genre) USING INDEX n:Movie(title) \
         WHERE n.title = 'Heat' RETURN n",
        "MATCH (n:movie|Genre) USING INDEX n:Movie(title) \
         WHERE n.title = 'Heat' RETURN n",
        "MATCH (n:!Movie|Genre) USING INDEX n:Movie(title) \
         WHERE n.title = 'Heat' RETURN n",
        "MATCH (n:%) USING INDEX n:Movie(title) WHERE n.title = 'Heat' RETURN n",
        // The property occurs only under `XOR` or inside a non-boolean
        // expression: not a top-level predicate (live 2026.11).
        "MATCH (n:Movie) USING INDEX n:Movie(title) \
         WHERE (false XOR n.title = 'Heat') RETURN n",
        "MATCH (n:Movie) USING INDEX n:Movie(title) \
         WHERE n.title = 'Heat' XOR n.title = 'Alien' RETURN n",
        "MATCH (n:Movie) USING INDEX n:Movie(title) \
         WHERE CASE WHEN n.title = 'Heat' THEN true ELSE false END RETURN n",
        "MATCH (n:Movie) USING INDEX n:Movie(title) WHERE (n.title = 'Heat') = true RETURN n",
        // A TEXT hint compared against a value known not to be a string
        // (live 2026.11): a number, a signed number, a list holding a
        // non-string, a null.
        "MATCH (n:Person) USING TEXT INDEX n:Person(age) WHERE n.age = 30 RETURN n",
        "MATCH (n:Person) USING TEXT INDEX n:Person(age) WHERE 30 = n.age RETURN n",
        "MATCH (n:Person) USING TEXT INDEX n:Person(age) WHERE n.age = -30 RETURN n",
        "MATCH (n:Person) USING TEXT INDEX n:Person(age) WHERE n.age > 30 RETURN n",
        "MATCH (n:Person) USING TEXT INDEX n:Person(name) WHERE n.name = null RETURN n",
        "MATCH (n:Person) USING TEXT INDEX n:Person(name) \
         WHERE n.name IN ['Alice', null] RETURN n",
        "MATCH (n:Person) USING TEXT INDEX n:Person(name) WHERE n.name IN [null] RETURN n",
        "MATCH (n:Person) USING TEXT INDEX n:Person(name) WHERE n.name IN [1, 2] RETURN n",
        // A composite hint needs a predicate on every key (live 2026.11):
        // one key alone, inline or in WHERE, the other only under XOR,
        // on another variable, or against an id() value.
        "MATCH (n:Comp) USING INDEX n:Comp(a, b) WHERE n.a = 1 RETURN n",
        "MATCH (n:Comp) USING INDEX n:Comp(a, b) WHERE n.b = 'a' RETURN n",
        "MATCH (n:Comp) USING RANGE INDEX n:Comp(a, b) WHERE n.a = 1 RETURN n",
        "MATCH (n:Comp {a: 1}) USING INDEX n:Comp(a, b) RETURN n",
        "MATCH (n:Comp) USING INDEX n:Comp(a, b) WHERE n.a = 1 AND n.a = 2 RETURN n",
        "MATCH (n:Comp) USING INDEX n:Comp(a, b) \
         WHERE n.a = 1 AND (n.b = 'a' XOR false) RETURN n",
        "MATCH (n:Comp), (m:Comp) USING INDEX n:Comp(a, b) \
         WHERE n.a = 1 AND m.b = 'a' RETURN n",
        "MATCH (n:Comp) USING INDEX n:Comp(a, b) WHERE n.a = 1 AND n.b = id(n) RETURN n",
        "MATCH ()-[r:R]->() USING INDEX r:R(a, b) WHERE r.a = 1 RETURN r",
        // `USING SCAN` needs its label (node) or type (relationship) servable.
        "MATCH (n) USING SCAN n:Person RETURN n",
        "MATCH (n:Other) USING SCAN n:Person RETURN n",
        "MATCH (n:Person) USING SCAN n:person RETURN n",
        "MATCH (n:!Person) USING SCAN n:Person RETURN n",
        "MATCH ()-[r:OTHER]->() USING SCAN r:REL RETURN r",
        "MATCH ()-[r]->() USING SCAN r:REL RETURN r",
    ] {
        let err = validate(query).unwrap_err();
        assert!(err.contains("cannot be fulfilled"), "{query}: {err}");
    }
}

/// The fulfillable shapes stay accepted: label on the pattern or
/// asserted by a conjunction in WHERE, and an equality/range/IN/string
/// predicate on the hinted property. The RANGE INDEX, TEXT INDEX, and
/// POINT INDEX hints pass through the same battery; `IS NOT NULL` (plain
/// and RANGE serve it, TEXT and POINT do not) and spatial seeks (plain
/// and POINT hints only) are the predicates the kinds disagree on — the
/// refusals are pinned in the rejected table.
#[test]
fn fulfillable_index_hints_are_accepted() {
    for query in [
        "MATCH (n:Person) USING INDEX n:Person(age) WHERE n.age = 30 RETURN n",
        "MATCH (n) USING INDEX n:Person(name) WHERE n:Person AND n.name = 'Johan' RETURN n",
        "MATCH (n) USING INDEX n:Person(name) WHERE (n:Person) AND n.name = 'Johan' RETURN n",
        // The label supplied by an element-pattern `WHERE`.
        "MATCH (n WHERE n:Person) USING INDEX n:Person(name) WHERE n.name = 'J' RETURN n",
        "MATCH (n:Person) USING INDEX n:Person(name) WHERE n.name STARTS WITH 'J' RETURN n",
        "MATCH (n:Person) USING INDEX n:Person(name) WHERE n.name IN ['a', 'b'] RETURN n",
        "MATCH (n:Person) USING INDEX n:Person(age) WHERE n.age > 30 RETURN n",
        // `IS NOT NULL` is served from a RANGE index.
        "MATCH (n:User) USING INDEX n:User(email) WHERE n.email IS NOT NULL RETURN n",
        "OPTIONAL MATCH (n:User) USING INDEX n:User(email) WHERE n.email IS NOT NULL RETURN n",
        "MATCH (n:User) USING RANGE INDEX n:User(email) WHERE n.email IS NOT NULL RETURN n",
        // A relationship hint names the type of its relationship pattern.
        "MATCH ()-[r:REL]->() USING INDEX r:REL(age) WHERE r.age > 1 RETURN r",
        // A bounding box over the hinted point property, corners free.
        "MATCH (p:Label) USING INDEX SEEK p:Label(prop) \
         WHERE point.withinBBox(p.prop, point({x:1, y:1}), point({x:2, y:2})) RETURN p",
        // An inline property map is an equality on its property.
        "MATCH (n:Person {name: 'Johan'}) USING INDEX n:Person(name) RETURN n",
        "MATCH (n:Person {name: $name}) USING INDEX n:Person(name) RETURN n",
        "MATCH (n:Person {age: 30, name: 'J'}) USING INDEX n:Person(name) RETURN n",
        "MATCH ()-[r:REL {age: 5}]->() USING INDEX r:REL(age) RETURN r",
        // Element-pattern WHERE carries the predicate too.
        "MATCH (n:Person WHERE n.age > 30) USING INDEX n:Person(age) RETURN n",
        // The LOAD CSV shape: two hinted nodes, each with an inline map.
        "MATCH (l:Login {loginId: line.u}), (p:Permission {platformId: line.p}) \
         USING INDEX l:Login(loginId) USING INDEX p:Permission(platformId) RETURN l",
        // A conjunctive label expression asserts both labels.
        "MATCH (n:A&B) USING INDEX n:A(p) WHERE n.p = 1 RETURN n",
        // A pattern label disjunction serves a hint on an arm's label
        // (live 2026.11): the plain and RANGE spellings, the
        // composition with the `IS NOT NULL` predicate, and an arm's
        // own conjunct (the arm rule's reach, not a live shape).
        "MATCH (n:Movie|Genre) USING INDEX n:Movie(title) \
         WHERE n.title = 'Heat' RETURN n",
        "MATCH (n:Movie|Genre) USING RANGE INDEX n:Movie(title) \
         WHERE n.title = 'Heat' RETURN n",
        "MATCH (n:Movie|Genre) USING INDEX n:Movie(title) \
         WHERE n.title IS NOT NULL RETURN n",
        "MATCH (n:(Movie&Action)|Genre) USING INDEX n:Movie(title) \
         WHERE n.title = 'Heat' RETURN n",
        // The range-typed spelling: the LABS-1600 repro's shape.
        "MATCH (n:L1) USING RANGE INDEX n:L1(p1) WHERE n.p1 = 1 RETURN n",
        "MATCH (n:Person) USING RANGE INDEX n:Person(age) WHERE n.age > 30 RETURN n",
        // The text-typed spelling: the LABS-1608 repro's CONTAINS
        // shape, and an equality or `IN` against a string (or a value
        // that may be one at run time).
        "MATCH (n:L1) USING TEXT INDEX n:L1(p1) WHERE n.p1 CONTAINS 'a' RETURN n",
        "MATCH (n:Person) USING TEXT INDEX n:Person(name) WHERE n.name = 'Alice' RETURN n",
        "MATCH (n:Person) USING TEXT INDEX n:Person(name) WHERE n.name = $name RETURN n",
        "MATCH (n:Person) USING TEXT INDEX n:Person(name) \
         WHERE n.name IN ['Alice', 'Bob'] RETURN n",
        "MATCH (n:Person) USING TEXT INDEX n:Person(name) WHERE n.name IN $names RETURN n",
        // The point-typed spelling: equality, bounding box, bounded
        // distance (both directions), inline map, and label disjunction.
        "MATCH (n:PtC) USING POINT INDEX n:PtC(v) \
         WHERE n.v = point({x: 1.0, y: 2.0}) RETURN n",
        "MATCH (p:Label) USING POINT INDEX p:Label(prop) \
         WHERE point.withinBBox(p.prop, point({x:1, y:1}), point({x:2, y:2})) RETURN p",
        "MATCH (p:Label) USING POINT INDEX p:Label(prop) \
         WHERE point.distance(p.prop, point({x:1, y:1})) < 5.0 RETURN p",
        "MATCH (p:Label) USING POINT INDEX p:Label(prop) \
         WHERE 5.0 >= point.distance(point({x:1, y:1}), p.prop) RETURN p",
        "MATCH (n:PtC {v: point({x: 1.0, y: 2.0})}) USING POINT INDEX n:PtC(v) RETURN n",
        "MATCH (n:PtC|Other) USING POINT INDEX n:PtC(v) \
         WHERE n.v = point({x: 1.0, y: 2.0}) RETURN n",
        // The predicate reached through `AND`, `OR`, `NOT` and
        // parentheses is top-level (live 2026.11).
        "MATCH (n:Movie) USING INDEX n:Movie(title) \
         WHERE n.title = 'Heat' OR n.title = 'Alien' RETURN n",
        "MATCH (n:Movie) USING INDEX n:Movie(title) WHERE NOT (n.title = 'Heat') RETURN n",
        "MATCH (n:Movie) USING INDEX n:Movie(title) \
         WHERE (n.released > 1990 AND (n.title = 'Heat' OR false)) RETURN n",
        // A composite hint served on every key, each from any source:
        // WHERE, inline map, element WHERE, in either hint order, and
        // through AND, OR and NOT (live 2026.11).
        "MATCH (n:Comp) USING INDEX n:Comp(a, b) WHERE n.a = 1 AND n.b = 'a' RETURN n",
        "MATCH (n:Comp) USING INDEX n:Comp(b, a) WHERE n.a = 1 AND n.b = 'a' RETURN n",
        "MATCH (n:Comp {a: 1}) USING INDEX n:Comp(a, b) WHERE n.b = 'a' RETURN n",
        "MATCH (n:Comp {a: 1, b: 'a'}) USING INDEX n:Comp(a, b) RETURN n",
        "MATCH (n:Comp WHERE n.a = 1) USING INDEX n:Comp(a, b) WHERE n.b = 'a' RETURN n",
        "MATCH (n:Comp) USING INDEX n:Comp(a, b) \
         WHERE n.a IS NOT NULL AND n.b IS NOT NULL RETURN n",
        "MATCH (n:Comp) USING INDEX n:Comp(a, b) WHERE n.a IN [1] AND n.b > 'a' RETURN n",
        "MATCH (n:Comp) USING INDEX n:Comp(a, b) \
         WHERE n.a = 1 AND n.b STARTS WITH 'a' RETURN n",
        "MATCH (n:Comp) USING INDEX n:Comp(a, b) \
         WHERE (n.a = 1 AND n.b = 'a') OR (n.a = 2 AND n.b = 'b') RETURN n",
        "MATCH (n:Comp) USING INDEX n:Comp(a, b) WHERE NOT n.a = 1 AND n.b = 'a' RETURN n",
        "MATCH (n:Comp) USING RANGE INDEX n:Comp(a, b) WHERE n.a = 1 AND n.b = 'a' RETURN n",
        "MATCH (n:Comp) USING INDEX n:Comp(a, a) WHERE n.a = 1 RETURN n",
        "MATCH ()-[r:R]->() USING INDEX r:R(a, b) WHERE r.a = 1 AND r.b = 2 RETURN r",
        "MATCH ()-[r:R {a: 1}]->() USING INDEX r:R(a, b) WHERE r.b = 2 RETURN r",
        // `USING SCAN` fulfillable shapes.
        "MATCH (n:Person) USING SCAN n:Person RETURN n",
        "MATCH (n) USING SCAN n:Person WHERE n:Person RETURN n",
        "MATCH (n WHERE n:Person) USING SCAN n:Person RETURN n",
        "MATCH (n:Movie|Genre) USING SCAN n:Movie RETURN n",
        "MATCH ()-[r:REL]->() USING SCAN r:REL RETURN r",
    ] {
        assert!(validate(query).is_ok(), "{query}: {:?}", validate(query));
    }
}

/// 42N76 renders the hint as written: a typed hint (`RANGE INDEX`,
/// `TEXT INDEX`, `POINT INDEX`) or a `SCAN` hint that cannot be served names
/// its own spelling.
#[test]
fn an_unfulfillable_typed_hint_names_its_spelling() {
    for spelling in ["RANGE INDEX", "TEXT INDEX", "POINT INDEX", "INDEX SEEK"] {
        let err = validate(&format!(
            "MATCH (n:Person) USING {spelling} n:Person(name) \
             WHERE n.lastname = 'Teleman' RETURN n"
        ))
        .unwrap_err();
        assert!(
            err.contains(&format!(
                "USING {spelling} n:Person(name) cannot be fulfilled"
            )),
            "{spelling}: {err}"
        );
    }
    let scan_err = validate("MATCH (n:Other) USING SCAN n:Person RETURN n").unwrap_err();
    assert!(
        scan_err.contains("USING SCAN n:Person cannot be fulfilled"),
        "{scan_err}"
    );
}

/// 42N76: conflicting leaf-plan hints on one variable in the same query graph
/// are rejected — index+scan (every index kind and SEEK), index+index under
/// conjunction or competing identically across OR arms, relationship hints,
/// and consecutive non-optional MATCH clauses sharing one query graph.
#[test]
fn conflicting_hints_on_one_variable_are_rejected() {
    for query in [
        // Index + scan on the same variable (every index spelling).
        "MATCH (n:Int) USING INDEX n:Int(v) USING SCAN n:Int WHERE n.v = 2 RETURN n",
        "MATCH (n:Int) USING SCAN n:Int USING INDEX n:Int(v) WHERE n.v = 2 RETURN n",
        "MATCH (n:Int) USING RANGE INDEX n:Int(v) USING SCAN n:Int WHERE n.v = 2 RETURN n",
        "MATCH (n:Int) USING TEXT INDEX n:Int(v) USING SCAN n:Int WHERE n.v = 'a' RETURN n",
        "MATCH (n:PtC) USING POINT INDEX n:PtC(v) USING SCAN n:PtC \
         WHERE n.v = point({x: 1, y: 2}) RETURN n",
        "MATCH (n:Int) USING INDEX SEEK n:Int(v) USING SCAN n:Int WHERE n.v = 2 RETURN n",
        // Index + scan on different asserted labels of the same node (conjunction).
        "MATCH (n:A&B) USING INDEX n:A(p) USING SCAN n:B WHERE n.p = 1 RETURN n",
        // Index + scan where every OR arm already serves the index hint.
        "MATCH (n:Int) USING INDEX n:Int(v) USING SCAN n:Int \
         WHERE n.v = 2 OR n.v = 3 RETURN n",
        // Index + scan where OR is negated (De Morgan conjunction) or multi-variable.
        "MATCH (n:Int) USING INDEX n:Int(v) USING SCAN n:Int \
         WHERE NOT (n.v = 2 OR n.w = 3) RETURN n",
        "MATCH (n:Int), (m:Int) USING INDEX n:Int(v) USING SCAN n:Int \
         WHERE n.v = 2 OR m.v = 3 RETURN n",
        "MATCH (n:Int) USING INDEX n:Int(v) USING SCAN n:Int \
         WHERE n.v = 2 OR false RETURN n",
        // Index + scan on the same arm of a label disjunction.
        "MATCH (n:A|B) USING INDEX n:A(p) USING SCAN n:A WHERE n.p = 1 RETURN n",
        // Distinct index hints on the same variable under conjunction.
        "MATCH (n:Person) USING INDEX n:Person(name) USING INDEX n:Person(age) \
         WHERE n.name = 'Alice' AND n.age = 30 RETURN n",
        "MATCH (n:Person {name: 'Alice'}) USING INDEX n:Person(name) USING INDEX n:Person(age) \
         WHERE n.age = 30 RETURN n",
        "MATCH (n:A&B) USING INDEX n:A(p) USING INDEX n:B(p) WHERE n.p = 1 RETURN n",
        // Same label+property, different index kind or SEEK modifier.
        "MATCH (n:Int) USING INDEX n:Int(v) USING RANGE INDEX n:Int(v) \
         WHERE n.v = 2 RETURN n",
        "MATCH (n:Int) USING INDEX n:Int(v) USING INDEX SEEK n:Int(v) \
         WHERE n.v = 2 RETURN n",
        "MATCH (n:Person) USING RANGE INDEX n:Person(name) USING TEXT INDEX n:Person(name) \
         WHERE n.name = 'Alice' RETURN n",
        "MATCH (n:Int) USING INDEX n:Int(v) USING RANGE INDEX n:Int(v) \
         WHERE n.v = 2 OR n.v = 3 RETURN n",
        // Composite vs single or reversed composite order under conjunction.
        "MATCH (n:Comp) USING INDEX n:Comp(a, b) USING INDEX n:Comp(a) \
         WHERE n.a = 1 AND n.b = 'x' RETURN n",
        "MATCH (n:Comp) USING INDEX n:Comp(a, b) USING INDEX n:Comp(b, a) \
         WHERE n.a = 1 AND n.b = 'x' RETURN n",
        // Index+index under OR where one arm holds both and the other holds neither.
        "MATCH (n:Person) USING INDEX n:Person(name) USING INDEX n:Person(age) \
         WHERE (n.name = 'Alice' AND n.age = 30) OR n.city = 'NYC' RETURN n",
        // Index+index where both hints are equally servable on every OR arm.
        "MATCH (n:Person) USING INDEX n:Person(name) USING INDEX n:Person(age) \
         WHERE (n.name = 'Alice' AND n.age = 30) OR (n.name = 'Bob' AND n.age = 40) RETURN n",
        "MATCH (n:A:B) USING INDEX n:A(p) USING INDEX n:B(p) \
         WHERE n.p = 1 OR n.p = 2 RETURN n",
        "MATCH (n) USING INDEX n:A(p) USING SCAN n:A \
         WHERE (n:A AND n.p = 1) OR (n:A AND n.p = 2) RETURN n",
        // Three hints on two OR arms (no arm left for the scan hint).
        "MATCH (n:Person) USING INDEX n:Person(name) USING INDEX n:Person(age) \
         USING SCAN n:Person WHERE n.name = 'Alice' OR n.age = 30 RETURN n",
        // Relationship hints conflicting on the same relationship variable.
        "MATCH ()-[r:REL]->() USING INDEX r:REL(a) USING SCAN r:REL \
         WHERE r.a = 1 RETURN r",
        "MATCH ()-[r:REL]->() USING INDEX r:REL(a) USING INDEX r:REL(b) \
         WHERE r.a = 1 AND r.b = 2 RETURN r",
        // Consecutive non-optional MATCH clauses share one query graph.
        "MATCH (n:Int) USING INDEX n:Int(v) WHERE n.v = 2 \
         MATCH (n:Int) USING SCAN n:Int RETURN n",
        "MATCH (n:Int) USING INDEX n:Int(v) WHERE n.v = 2 \
         MATCH (n) USING SCAN n:Int RETURN n",
        "MATCH (n:Person) USING INDEX n:Person(name) WHERE n.name = 'Alice' \
         MATCH (n:Person) USING INDEX n:Person(age) WHERE n.age = 30 RETURN n",
    ] {
        let err = validate(query).unwrap_err();
        assert!(err.contains("cannot be fulfilled"), "{query}: {err}");
    }
}

/// Non-conflicting multi-hint combinations stay accepted: identical duplicates,
/// scan+scan, index/scan+join, distinct variables, disjunction-separated arms,
/// and separate query graphs across `WITH` or `OPTIONAL MATCH`.
#[test]
fn non_conflicting_multi_hint_combinations_are_accepted() {
    for query in [
        // Exact duplicate index or scan hints collapse in the query graph.
        "MATCH (n:Int) USING INDEX n:Int(v) USING INDEX n:Int(v) WHERE n.v = 2 RETURN n",
        "MATCH (n:Int) USING RANGE INDEX n:Int(v) USING RANGE INDEX n:Int(v) \
         WHERE n.v = 2 RETURN n",
        "MATCH (n:Int) USING INDEX SEEK n:Int(v) USING INDEX SEEK n:Int(v) \
         WHERE n.v = 2 RETURN n",
        "MATCH (n:Int) USING SCAN n:Int USING SCAN n:Int RETURN n",
        // Multiple scan hints on one variable (intersection / union label scan).
        "MATCH (n:A&B) USING SCAN n:A USING SCAN n:B RETURN n",
        "MATCH (n:A|B) USING SCAN n:A USING SCAN n:B RETURN n",
        // `USING JOIN ON` is not a leaf-plan hint and never conflicts.
        "MATCH (n:Int) USING INDEX n:Int(v) USING JOIN ON n WHERE n.v = 2 RETURN n",
        "MATCH (n:Int) USING SCAN n:Int USING JOIN ON n RETURN n",
        "MATCH (n:Int)-[]->(m) USING JOIN ON n USING JOIN ON n RETURN n, m",
        // Hints on different variables in the same MATCH.
        "MATCH (n:Int), (m:Int) USING INDEX n:Int(v) USING SCAN m:Int \
         WHERE n.v = 2 RETURN n, m",
        "MATCH (n:Int)-[r:REL]->(m:Int) USING INDEX n:Int(v) USING SCAN r:REL \
         WHERE n.v = 2 RETURN n, r, m",
        // Top-level OR disjunction serving distinct index hints on separate arms.
        "MATCH (n:Person) USING INDEX n:Person(name) USING INDEX n:Person(age) \
         WHERE n.name = 'Alice' OR n.age = 30 RETURN n",
        "MATCH (n:Person) USING INDEX n:Person(name) USING INDEX n:Person(age) \
         WHERE n.active = true AND (n.name = 'Alice' OR n.age = 30) RETURN n",
        "MATCH (n) USING INDEX n:Person(name) USING INDEX n:Person(age) \
         WHERE n:Person AND (n.name = 'Alice' OR n.age = 30) RETURN n",
        "MATCH (n) USING INDEX n:A(p) USING INDEX n:B(p) \
         WHERE (n:A AND n.p = 1) OR (n:B AND n.p = 2) RETURN n",
        "MATCH (n:A|B) USING INDEX n:A(p) USING INDEX n:B(p) \
         WHERE (n:A AND n.p = 1) OR (n:B AND n.p = 2) RETURN n",
        // Top-level OR disjunction serving index on one arm and scan on another.
        "MATCH (n:Int) USING INDEX n:Int(v) USING SCAN n:Int \
         WHERE n.v = 2 OR n.w = 3 RETURN n",
        "MATCH (n) USING INDEX n:A(p) USING SCAN n:B \
         WHERE (n:A AND n.p = 1) OR n:B RETURN n",
        "MATCH (n:Person) USING INDEX n:Person(name) USING INDEX n:Person(age) \
         USING SCAN n:Person WHERE n.name = 'Alice' OR n.age = 30 OR n.city = 'NYC' RETURN n",
        // Pattern label disjunction serving hints on separate label arms.
        "MATCH (n:Movie|Genre) USING INDEX n:Movie(title) USING INDEX n:Genre(title) \
         WHERE n.title = 'Heat' RETURN n",
        "MATCH (n:Movie|Genre) USING INDEX n:Movie(title) USING SCAN n:Genre \
         WHERE n.title = 'Heat' RETURN n",
        // Relationship hints served across separate OR arms.
        "MATCH ()-[r:REL]->() USING INDEX r:REL(a) USING INDEX r:REL(b) \
         WHERE r.a = 1 OR r.b = 2 RETURN r",
        // Consecutive non-optional MATCH sharing a label with a single hint.
        "MATCH (n:Int) MATCH (n) USING SCAN n:Int RETURN n",
        // Separate query graphs across `WITH` or `OPTIONAL MATCH`.
        "MATCH (n:Int) USING INDEX n:Int(v) WHERE n.v = 2 \
         WITH n.id AS id MATCH (n:Int) USING SCAN n:Int RETURN id, n",
        "MATCH (n:Int) USING INDEX n:Int(v) WHERE n.v = 2 \
         WITH n MATCH (m:Int) USING SCAN m:Int RETURN n, m",
        "MATCH (n:Int) USING INDEX n:Int(v) WHERE n.v = 2 \
         OPTIONAL MATCH (n:Int)-[r]->(m) USING SCAN n:Int RETURN n, m",
        "MATCH (n:Int) USING INDEX n:Int(v) WHERE n.v = 2 \
         OPTIONAL MATCH (m:Int) USING SCAN m:Int \
         MATCH (n:Int) USING SCAN n:Int RETURN n, m",
    ] {
        assert!(validate(query).is_ok(), "{query}: {:?}", validate(query));
    }
}

/// Polynomial bipartite matching: 20 distinct index hints over 19 `OR` arms
/// where every hint has a distinct eligible-arm subset (hint `i < 19` misses
/// only arm `i`; hint `19` fits all 19 arms) violates Hall's condition without
/// tripping the equal-set check; Kuhn's augmenting-path matching rejects it in
/// polynomial time rather than hanging in exponential backtracking.
#[test]
fn many_conflicting_hints_over_hall_violating_or_arms_reject_promptly() {
    let hint_count = 20;
    let arm_count = 19;
    let hints: String = (0..hint_count)
        .map(|i| format!("USING INDEX n:T(p{i})"))
        .collect::<Vec<_>>()
        .join(" ");
    let arms: String = (0..arm_count)
        .map(|arm| {
            let preds = (0..hint_count)
                .filter(|&i| i != arm)
                .map(|i| format!("n.p{i} = 1"))
                .collect::<Vec<_>>()
                .join(" AND ");
            format!("({preds})")
        })
        .collect::<Vec<_>>()
        .join(" OR ");
    let query = format!("MATCH (n:T) {hints} WHERE {arms} RETURN n");
    let err = validate(&query).unwrap_err();
    assert!(err.contains("cannot be fulfilled"), "{err}");
}
