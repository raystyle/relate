//! The INSERT/CREATE clause-parse pins: INSERT lowers to the same
//! `Clause::Create` AST as CREATE (tagged `is_insert` for the engine's
//! differing `+labels` stats) with a grammar of its own -- no legacy
//! colon-conjunction, no named paths, no parenthesised label expression
//! in a pattern's own label/type specs (CREATE-only grouping forms) --
//! while the shared expression grammar its property maps run keeps
//! parenthesised label *predicates* (`{active: n1:(Movie)}`) and
//! subquery expressions legal, and the clause-local flag group
//! (`ClauseLocalState`) stays scoped to one clause so no earlier clause
//! or nested body feeds or erases the rejections.

use super::*;

#[test]
fn test_parse_create() {
    let stmt = parse("CREATE (n:Person {name: 'Bob'})").unwrap();
    assert_eq!(stmt.clauses.len(), 1);
    match &stmt.clauses[0] {
        Clause::Create(c) => {
            assert_eq!(c.pattern.len(), 1);
        }
        _ => panic!("expected create"),
    }
}

#[test]
fn test_parse_insert_basic() {
    // INSERT parses to the same Clause::Create AST as CREATE, tagged
    // `is_insert` for the engine's differing `+labels` stats.
    let stmt = parse("INSERT (n:A&B {x: 1})").unwrap();
    match &stmt.clauses[0] {
        Clause::Create(cc) => assert!(cc.is_insert),
        _ => panic!("expected create"),
    }
    let stmt = parse("CREATE (n:A)").unwrap();
    match &stmt.clauses[0] {
        Clause::Create(cc) => assert!(!cc.is_insert),
        _ => panic!("expected create"),
    }
}

#[test]
fn test_parse_insert_rejects_colon_conjunction() {
    assert!(parse("INSERT (n :A:B)").is_err());
}

#[test]
fn test_parse_insert_rejects_named_path() {
    assert!(parse("INSERT p = (a)-[r:R]->(b)").is_err());
}

#[test]
fn test_parse_insert_rejects_parenthesized_label_expr() {
    assert!(parse("INSERT (n:(A:B):C)").is_err());
}

#[test]
fn test_parse_insert_accepts_parenthesized_label_predicates_in_property_maps() {
    // A property map's values run the shared expression grammar: a label
    // predicate with a parenthesised label expression (`n1:(Movie)`, the
    // `IS` spelling included) is legal in INSERT exactly as in CREATE --
    // only a pattern's own label/type specs reject the grouping. These
    // used to fail with the pattern-position 42I06.
    for (query, is_insert) in [
        ("INSERT (c:Person {active: n1:(Movie)})", true),
        ("INSERT (c:Person {active: n1:Movie&(Person)})", true),
        ("INSERT (c:Person {active: n1 IS (Movie)})", true),
        (
            "INSERT (c:Person)-[r:R {active: n1:(Movie)}]->(d:Person)",
            true,
        ),
        // The non-grouped predicate form INSERT always accepted.
        ("INSERT (c:Person {active: n1:Movie&Person})", true),
        // The CREATE guards keep their acceptance.
        ("CREATE (c:Person {active: n1:(Movie)})", false),
        ("CREATE (c:Person {active: n1:Movie&(Person)})", false),
    ] {
        let stmt = parse(query).unwrap();
        let Clause::Create(cc) = &stmt.clauses[0] else {
            panic!("expected create for {query}");
        };
        assert_eq!(cc.is_insert, is_insert, "{query}");
    }
    // A grouped predicate in the same clause does not stop the
    // pattern-position rejection from firing beside it.
    assert!(parse("INSERT (c:Person {active: n1:(Movie)}), (d:(Movie))").is_err());
}

#[test]
fn test_parse_insert_still_rejects_parenthesized_label_specs() {
    // The pattern-position rule unchanged: the grouping is CREATE-only
    // in a pattern's own label/type specs -- the primary group and the
    // relationship type spec beside the colon-chain segment pinned
    // above.
    for query in ["INSERT (n:(A&B))", "INSERT (a)-[r:(R)]->(b)"] {
        assert!(parse(query).is_err(), "{query} must be rejected");
    }
    for query in ["CREATE (n:(A&B))", "CREATE (a)-[r:(R)]->(b)"] {
        assert!(parse(query).is_ok(), "{query} must parse");
    }
}

#[test]
fn test_parse_create_still_allows_named_path_and_parens() {
    // Unaffected CREATE baselines, contrasted with INSERT's rejections.
    assert!(parse("CREATE p = (a)-[r:R]->(b)").is_ok());
    assert!(parse("CREATE (n:(A:B):C)").is_ok());
}

#[test]
fn test_parse_insert_clause_local_flags_are_clause_local() {
    // The clause-local group (see `ClauseLocalState`) resets at every
    // clause start, nested included, and a subquery expression's body
    // runs isolated from it: `parse_insert` decides on one clause's own
    // pattern, so an earlier clause of the same `CALL () { ... }` body
    // -- or an `EXISTS {}` / `COUNT {}` / `COLLECT {}` reached through
    // the property map's expression grammar -- must neither feed nor
    // erase the fact. These used to fail with the pattern-position
    // 42I06 / 42I54 (cross-clause and cross-body leaks).
    for query in [
        // An earlier clause's grouped CREATE spec must not reach the
        // clean INSERT after it in the same body.
        "CALL () { CREATE (c:(A&B)) INSERT (m:Person) }",
        // An EXISTS subquery expression inside the property map: its
        // body's own pattern is not the INSERT pattern's.
        "INSERT (c:Person {a: EXISTS { MATCH (x:(A&B)) RETURN true }})",
        // The bare-pattern EXISTS form, and the COUNT/COLLECT twins.
        "INSERT (c:Person {a: EXISTS { (x:(A&B)) }})",
        "INSERT (c:Person {a: COUNT { MATCH (x:(A&B)) RETURN x }})",
        "INSERT (c:Person {a: COLLECT { MATCH (x:(A&B)) RETURN x }})",
        // An EXISTS in an earlier clause of the same body must not
        // reach the INSERT after it.
        "CALL () { MATCH (x) WHERE EXISTS { MATCH (y:(A&B)) RETURN true } INSERT (m:Person) }",
        // The colon-conjunction twin of the same family: a chain inside
        // a subquery body's pattern (bare or full-statement form) is
        // not the INSERT pattern's chain.
        "INSERT (c:Person {a: EXISTS { MATCH (x:A:B) RETURN true }})",
        "INSERT (c:Person {a: EXISTS { (x:A:B) }})",
        // A pattern comprehension's inner pattern is a nested pattern
        // context too: its spec groups and chains are not the INSERT
        // pattern's.
        "INSERT (c:Person {xs: [(x:(A&B))-->() | x]})",
        "INSERT (c:Person {xs: [(x:A:B)-->() | x]})",
    ] {
        assert!(parse(query).is_ok(), "{query} must parse");
    }
    // The isolation cuts both ways: the INSERT's own spec facts survive
    // a subquery body in its property map, and an INSERT after it in
    // the same body still rejects its own grouped spec.
    for query in [
        "INSERT (c:(A&B) {a: EXISTS { MATCH (x) RETURN true }})",
        "CALL () { CREATE (c:Person) INSERT (m:(A&B)) }",
        // The colon-conjunction fail-open: the INSERT's own `:A:B` used
        // to escape the 42I54 when a full-statement subquery body (its
        // clause starts re-defaulting the group) sat in its property
        // map.
        "INSERT (c:A:B {a: EXISTS { MATCH (x) RETURN true }})",
        "INSERT (c:A:B {a: EXISTS { (x) }})",
        // The comprehension twin of the same fail-open: the INSERT's own
        // spec facts survive a comprehension in its property map.
        "INSERT (c:(A&B) {xs: [(x)-->() | x]})",
    ] {
        assert!(parse(query).is_err(), "{query} must be rejected");
    }
}

#[test]
fn test_parse_quantifier_mixing_stays_within_one_clause() {
    // The quantifier accumulators share the clause-local discipline: a
    // subquery body's or comprehension's forms neither feed nor erase
    // the enclosing clause's own forms, one clause's own mixed forms
    // still reject, and each nested pattern context's own mixing is
    // still caught -- the bare-pattern subquery body (no clause end of
    // its own) through the isolation's check, the comprehension's inner
    // pattern through the fold into `comprehension_quantifiers`.
    for query in [
        // The enclosing clause's legacy form beside a subquery body's
        // GPM form: two pattern contexts, never a mix.
        "MATCH (a)-[:R*1..2]->(b) WHERE EXISTS { MATCH ((x)-[:S]->(y))+ RETURN true } RETURN a",
        // A comprehension's legacy form beside the clause's own: the
        // comprehension accumulator is checked separately.
        "MATCH (a)-[:R*1..2]->(b) RETURN [(x)-[:S]->(y) | x] AS l",
        // A comprehension nested inside another's map expression: the
        // inner pattern's forms still fold into the shared accumulator.
        "MATCH (a) RETURN [(x)-[:R*1..2]->(y) | [(z)-[:S]->(w) | z]] AS l",
    ] {
        assert!(parse(query).is_ok(), "{query} must parse");
    }
    for query in [
        // One clause's own mixed forms.
        "MATCH (a)-[:R*1..2]->(b), ((x)-[:S]->(y))+ RETURN a",
        // A bare-pattern subquery body's own mixed forms: no clause end
        // of its own, the isolation's check catches them (it used to be
        // lost when the body's state started being discarded).
        "MATCH (a) WHERE EXISTS { (b)-[:R*1..2]->(c), ((d)-[:S]->(e))+ } RETURN a",
        // A comprehension's inner pattern with both forms in one path:
        // the fold puts them in `comprehension_quantifiers`, whose
        // per-clause check rejects the mix.
        "MATCH (a) RETURN [(x)-[:R*1..2]->(y) ((z)-[:S]->(w))+ | x] AS l",
    ] {
        assert!(parse(query).is_err(), "{query} must be rejected");
    }
}

#[test]
fn test_parse_insert_rejects_dynamic_labels_and_types() {
    // A dynamic `$(...)`/`$all(...)`/`$any(...)` atom in a pattern's own
    // label/type spec is CREATE-only: the GQL INSERT grammar takes plain
    // identifiers (a syntax error naming the `$`), through every spec
    // shape -- bare, colon-chain, `&`/`|`/`!`-composed, `IS`-introduced.
    for query in [
        "INSERT (c:$('City'))",
        "INSERT (c:$($param))",
        "INSERT (c:$all(['A', 'B']))",
        "INSERT (c:$any(['A', 'B']))",
        "INSERT (c:$ALL(['A']))",
        "INSERT (c:A:$('B'))",
        "INSERT (c:$('A'):B)",
        "INSERT (c:$('A'):$('B'))",
        "INSERT (c:$('A')&$('B'))",
        "INSERT (c:A&$('B'))",
        "INSERT (c:A|$('B'))",
        "INSERT (c:!$('B'))",
        "INSERT (c:A&!$('B'))",
        "INSERT (c:A&(B|$('C')))",
        "INSERT (c IS $('A'))",
        "INSERT (c IS A&$('B'))",
        "INSERT (:$('City'))",
        "INSERT (c:$('City') {name: 'Paris'})",
        "INSERT (a)-[r:$('KNOWS')]->(b)",
        "INSERT (a)-[:$('KNOWS')]->(b)",
        "INSERT (a)-[r:$($param)]->(b)",
        "INSERT (a)-[r IS $('KNOWS')]->(b)",
        "INSERT (a)<-[r:$('KNOWS')]-(b)",
        "INSERT (a)-[r:KNOWS|$('LIKES')]->(b)",
        "INSERT (a)-[r:$any(['KNOWS'])]->(b)",
        // Second pattern of the clause, and a clean first pattern.
        "INSERT (a:Person), (b:$('City'))",
        "INSERT (a:Person)-[:KNOWS]->(b:$('City'))",
        // Behind a prior clause, and inside nested clause contexts.
        "MATCH (a:City) INSERT (a)-[r:$('KNOWS')]->(a) RETURN type(r) AS t",
        "CALL () { INSERT (c:$('City')) }",
        "CALL () { MATCH (a) INSERT (a)-[:$('R')]->(a) }",
        "FOREACH (x IN [1] | INSERT (c:$('City')))",
        "MATCH (a) RETURN a UNION INSERT (c:$('City')) RETURN c AS a",
        // The INSERT's own atom survives a subquery body or a
        // comprehension in its property map.
        "INSERT (c:$('A') {a: EXISTS { MATCH (x) RETURN true }})",
        "INSERT (c:$('A') {xs: [(x)-->() | x]})",
    ] {
        assert!(parse(query).is_err(), "{query} must be rejected");
    }
    let message = format!("{:?}", parse("INSERT (c:$('City'))").unwrap_err());
    assert!(
        message.contains("Invalid input '$', expected an identifier"),
        "{message}"
    );
}

#[test]
fn test_parse_insert_dynamic_atom_stays_pattern_position_only() {
    // The CREATE-only dynamic atom is a pattern-position rule like the
    // colon-conjunction and the grouping: CREATE keeps every spelling,
    // INSERT keeps static labels/types, and a dynamic atom outside the
    // INSERT pattern's own specs (property-map label predicates, nested
    // bodies, earlier clauses of the same scope) never feeds the check.
    for (query, is_insert) in [
        ("CREATE (c:$('City'))", false),
        ("CREATE (c:A:$('B'))", false),
        ("CREATE (c:$('A')&$('B'))", false),
        ("CREATE (c:$all(['A', 'B']))", false),
        ("CREATE (a)-[r:$('KNOWS')]->(b)", false),
        ("CREATE (a)-[:$('KNOWS')]->(b)", false),
        ("INSERT (c:City)", true),
        ("INSERT (c:A&B)", true),
        ("INSERT (c IS A&B)", true),
        ("INSERT (a)-[r:KNOWS]->(b)", true),
        ("INSERT (a)-[r:KNOWS|LIKES]->(b)", true),
        // A dynamic atom in a property map's label predicate or value.
        ("INSERT (c:Person {active: n1:$('Movie')})", true),
        ("INSERT (c:Person {v: $p})", true),
        (
            "INSERT (c:Person {a: EXISTS { MATCH (x:$('A')) RETURN true }})",
            true,
        ),
        ("INSERT (c:Person {xs: [(x:$('A'))-->() | x]})", true),
    ] {
        let stmt = parse(query).unwrap_or_else(|e| panic!("{query} must parse: {e:?}"));
        let Clause::Create(cc) = &stmt.clauses[0] else {
            panic!("expected create for {query}");
        };
        assert_eq!(cc.is_insert, is_insert, "{query}");
    }
    // Earlier clauses of the same scope neither feed nor erase it.
    assert!(parse("CALL () { CREATE (c:$('A')) INSERT (m:Person) }").is_ok());
    assert!(parse("CALL () { INSERT (m:Person) CREATE (c:$('A')) }").is_ok());
    assert!(parse("CALL () { CREATE (c:Person) INSERT (m:$('A')) }").is_err());
    // SET/REMOVE dynamic labels are untouched.
    assert!(parse("MATCH (n) SET n:$('A')").is_ok());
    assert!(parse("MATCH (n) REMOVE n:$('A')").is_ok());
    assert!(parse("MATCH (n:$('A')) INSERT (m:Person)").is_ok());
}
