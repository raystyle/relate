// ADR-0191: the alias and reference groups of the keyword-symbolic-names
// probe -- an unquoted keyword after `AS` in RETURN/WITH items, UNWIND,
// LOAD CSV and CALL/SHOW YIELD, and an unquoted keyword as a variable
// reference (a bare RETURN/WITH item, an arithmetic/comparison operand, a
// function and aggregate argument, a WHERE operand, an ORDER BY key, a
// property/subscript base, a list element). The existing meanings of the
// reference spellings (the TRUE/FALSE/NULL/INF/INFINITY/NAN literals,
// prefix NOT, the RETURN/WITH DISTINCT/ALL modifiers, the in-`fn(` set
// quantifiers, the CASE/COUNT/EXISTS/COLLECT forms and bare REDUCE) stay
// ahead of the variable fallthrough.

use super::*;
use relate_names::SmallName;

/// ADR-0191's `exception_rows` for the alias and reference groups: the 16
/// over-acceptance rows (literal and set-quantifier spellings Relate accepts
/// where Neo4j rejects; ADR-0792 retired the 4 `ALL` rows and ADR-1005
/// retired the 14 `NOT`/`DISTINCT` rows). Each keeps the `relate` outcome
/// recorded in `probe.tsv`; every other row of the two groups with
/// `neo4j=accepted` parses.
const EXCEPTION_IDS: [&str; 16] = [
    "ref-arithmetic/FALSE",
    "ref-arithmetic/TRUE",
    "ref-function-arg/ALL",
    "ref-function-arg/DISTINCT",
    "ref-function-arg/FALSE",
    "ref-function-arg/TRUE",
    "ref-property-base/FALSE",
    "ref-property-base/INF",
    "ref-property-base/INFINITY",
    "ref-property-base/NAN",
    "ref-property-base/TRUE",
    "ref-subscript-base/FALSE",
    "ref-subscript-base/INF",
    "ref-subscript-base/INFINITY",
    "ref-subscript-base/NAN",
    "ref-subscript-base/TRUE",
];

/// The first item of a statement's (single) RETURN clause.
fn return_item(s: &Statement) -> &ReturnItem {
    match s.clauses.last() {
        Some(Clause::Return(r)) if r.items.len() == 1 => &r.items[0],
        other => panic!("expected a one-item RETURN, got {other:?}"),
    }
}

/// Extracts the alias a query binds at one alias site.
type AliasOf = fn(&Statement) -> SmallName;

fn return_alias(s: &Statement) -> SmallName {
    return_item(s).alias.clone().expect("RETURN item alias")
}

fn unwind_alias(s: &Statement) -> SmallName {
    match &s.clauses[0] {
        Clause::Unwind(u) => u.alias.clone(),
        other => panic!("expected UNWIND, got {other:?}"),
    }
}

fn load_csv_alias(s: &Statement) -> SmallName {
    match &s.clauses[0] {
        Clause::LoadCSV(l) => l.alias.clone(),
        other => panic!("expected LOAD CSV, got {other:?}"),
    }
}

/// The first `YIELD <col> AS <alias>` alias of a CALL ... YIELD or SHOW ...
/// YIELD clause (the two share `parse_show_yield_list`'s reader).
fn yield_alias(s: &Statement) -> SmallName {
    let yields = match &s.clauses[0] {
        Clause::CallProcedure(c) => &c.yields,
        Clause::ShowFunctions(f) => &f.yields,
        Clause::ShowIndexes(i) => &i.yields,
        other => panic!("expected CALL/SHOW YIELD, got {other:?}"),
    };
    yields
        .items()
        .first()
        .and_then(|item| item.alias.clone())
        .expect("YIELD alias")
}

/// The shared `probe_group_rows` check for the alias group: the group is
/// non-empty and every row id is unique.
#[test]
fn probe_fixture_has_alias_rows() {
    super::probe_group_rows("alias");
}

/// ADR-0191's acceptance test for the two groups this module owns: every
/// alias and reference row with `neo4j=accepted` parses, and every
/// `exception_rows` id keeps the `relate` outcome recorded in
/// `probe.tsv`.
#[test]
fn probe_alias_and_reference_rows_parse_as_decided() {
    let mut rows = super::probe_group_rows("alias");
    rows.extend(super::probe_group_rows("reference"));
    assert_eq!(rows.len(), 1207, "alias + reference rows");

    let mut accepted_checked = 0;
    let mut exception_checked = 0;
    for row in &rows {
        let parsed = parse(row.query);
        if EXCEPTION_IDS.contains(&row.id) {
            exception_checked += 1;
            assert_eq!(
                parsed.is_ok(),
                row.relate == "accepted",
                "{}: the recorded relate outcome {:?} must stay ({:?})",
                row.id,
                row.relate,
                parsed.err()
            );
        } else if row.neo4j == "accepted" {
            accepted_checked += 1;
            assert!(
                parsed.is_ok(),
                "{}: {:?} must parse: {:?}",
                row.id,
                row.query,
                parsed.err()
            );
        }
    }
    assert_eq!(accepted_checked, 1175, "neo4j-accepted non-exception rows");
    assert_eq!(exception_checked, EXCEPTION_IDS.len(), "exception rows");
}

/// ADR-0191 Decision point 2: the keyword after `AS` is the alias at all
/// five alias sites, kept as written -- the recommendations walkthrough's
/// `AS as` and `AS union` included.
#[test]
fn keyword_alias_sites_keep_the_spelling() {
    let cases: [(&str, AliasOf, &str); 8] = [
        ("WITH 1 AS a RETURN a AS as", return_alias, "as"),
        ("WITH [1] AS s RETURN s AS union", return_alias, "union"),
        ("RETURN 1 AS MATCH", return_alias, "MATCH"),
        ("UNWIND [1] AS MATCH RETURN 1", unwind_alias, "MATCH"),
        (
            "LOAD CSV FROM 'file:///x.csv' AS MATCH RETURN 1",
            load_csv_alias,
            "MATCH",
        ),
        (
            "CALL db.labels() YIELD label AS MATCH RETURN 1",
            yield_alias,
            "MATCH",
        ),
        (
            "SHOW FUNCTIONS YIELD name AS MATCH RETURN 1",
            yield_alias,
            "MATCH",
        ),
        (
            "SHOW INDEXES YIELD name AS MATCH RETURN 1",
            yield_alias,
            "MATCH",
        ),
    ];
    for (query, extract, expected) in cases {
        assert_eq!(extract(&parse_ok(query)), expected, "{query}");
    }
}

/// A predicate over a parsed literal value.
type IsLiteral = fn(&LiteralValue) -> bool;

/// ADR-0191 Decision point 6: the literal spellings keep their literal
/// meaning ahead of the variable fallthrough (`res-null-ref`,
/// `res-true-ref`, `res-false-ref`, `res-inf-ref`, `res-nan-ref`).
#[test]
fn keyword_literals_keep_their_literal_meaning() {
    let cases: [(&str, IsLiteral, &str); 6] = [
        ("RETURN null", |v| *v == LiteralValue::Null, "null"),
        ("RETURN true", |v| *v == LiteralValue::Bool(true), "true"),
        ("RETURN false", |v| *v == LiteralValue::Bool(false), "false"),
        (
            "RETURN inf",
            |v| matches!(v, LiteralValue::Float(f) if f.is_infinite()),
            "inf",
        ),
        (
            "RETURN infinity",
            |v| matches!(v, LiteralValue::Float(f) if f.is_infinite()),
            "infinity",
        ),
        (
            "RETURN nan",
            |v| matches!(v, LiteralValue::Float(f) if f.is_nan()),
            "nan",
        ),
    ];
    for (query, is_expected, what) in cases {
        match &return_expr(&parse_ok(query)).kind {
            ExprKind::Literal(v) => assert!(
                is_expected(v),
                "{query}: expected the {what} literal, got {v:?}"
            ),
            other => panic!("{query}: expected a literal, got {other:?}"),
        }
    }
}

/// ADR-0191 Decision point 6: prefix NOT keeps negation, the RETURN/WITH
/// DISTINCT/ALL modifiers and the in-`fn(` set quantifiers keep their
/// meaning, and the resolutions rows that record a syntax error stay
/// syntax errors (`res-return-distinct`, `res-with-distinct`,
/// `res-count-distinct`, `res-return-not`). ADR-0792: `ALL` with no return
/// item after it is a variable; `RETURN ALL 1` keeps the modifier.
#[test]
fn keyword_reference_existing_meanings_keep_priority() {
    // `RETURN NOT true` is negation, not a variable named NOT.
    match &return_expr(&parse_ok("RETURN NOT true")).kind {
        ExprKind::Unary(u) => {
            assert_eq!(u.op, "NOT");
            assert_eq!(
                u.expr,
                Expr::unspanned(ExprKind::Literal(LiteralValue::Bool(true)))
            );
        }
        other => panic!("expected NOT negation, got {other:?}"),
    }

    // `RETURN DISTINCT 1` / `WITH DISTINCT 1` keep the modifier; `RETURN
    // ALL 1` keeps ALL as the explicit (default) modifier.
    assert!(return_clause(&parse_ok("RETURN DISTINCT 1")).distinct);
    assert!(with_clause(&parse_ok("WITH DISTINCT 1 RETURN 1")).distinct);
    let all_stmt = parse_ok("RETURN ALL 1");
    let all = return_clause(&all_stmt);
    assert!(!all.distinct);
    assert_eq!(
        all.items[0].expr,
        Expr::unspanned(ExprKind::Literal(LiteralValue::Integer(1)))
    );

    // `count(DISTINCT x)` keeps `distinct = true`; `count(ALL x)` keeps the
    // explicit-default quantifier.
    match &return_expr(&parse_ok("RETURN count(DISTINCT x)")).kind {
        ExprKind::FunctionCall(f) => {
            assert_eq!(f.name, "count");
            assert!(f.distinct);
            assert_eq!(
                f.args,
                vec![Expr::unspanned(ExprKind::Variable("x".into()))]
            );
        }
        other => panic!("expected count(), got {other:?}"),
    }
    match &return_expr(&parse_ok("RETURN count(ALL x)")).kind {
        ExprKind::FunctionCall(f) => {
            assert_eq!(f.name, "count");
            assert!(!f.distinct);
            assert_eq!(
                f.args,
                vec![Expr::unspanned(ExprKind::Variable("x".into()))]
            );
        }
        other => panic!("expected count(), got {other:?}"),
    }

    // `RETURN 1 + 2` is untouched.
    match &return_expr(&parse_ok("RETURN 1 + 2")).kind {
        ExprKind::Binary(b) => {
            assert_eq!(b.op, "+");
            assert_eq!(
                b.left,
                Expr::unspanned(ExprKind::Literal(LiteralValue::Integer(1)))
            );
            assert_eq!(
                b.right,
                Expr::unspanned(ExprKind::Literal(LiteralValue::Integer(2)))
            );
        }
        other => panic!("expected 1 + 2, got {other:?}"),
    }

    // The resolutions rows that keep a syntax error (ADR-1005 retired
    // RETURN distinct, WITH distinct, and RETURN not).
    assert!(parse("RETURN count(distinct)").is_err());

    // ADR-0191 pins the operator spelling `RETURN NOT + 1` as a syntax
    // error (KeywordSymbolicNames [34]); a unary plus directly after NOT
    // keeps that pin.
    assert!(parse("RETURN NOT + 1").is_err());

    // The two over-acceptance spellings stay accepted (`exception_rows`):
    // `DISTINCT`/`ALL` inside `fn(` keep the set-quantifier meaning even
    // with no argument.
    for query in ["RETURN abs(DISTINCT)", "RETURN abs(ALL)"] {
        assert!(parse(query).is_ok(), "{query:?} stays accepted");
    }
}

/// ADR-0792: `ALL` with no return item after it is a variable; `RETURN ALL 1`
/// keeps the modifier (pinned in
/// `keyword_reference_existing_meanings_keep_priority`).
#[test]
fn all_without_a_return_item_is_a_variable() {
    // Each query's first RETURN item reads back as the variable `all`.
    for query in [
        "WITH 1 AS `all` RETURN all AS r",
        "WITH 1 AS all RETURN all",
        "WITH 1 AS all RETURN all, 2 AS b",
        "WITH 1 AS all WITH all RETURN all ORDER BY all",
        "UNWIND [1] AS all WITH all WHERE all = 1 RETURN all",
    ] {
        assert_eq!(
            return_expr(&parse_ok(query)),
            &Expr::unspanned(ExprKind::Variable("all".into())),
            "{query:?}"
        );
    }
    // Before an infix-only operator `all` is the left operand.
    for query in [
        "WITH 'a' AS all RETURN all || 'b' AS r",
        "WITH 1 AS all RETURN all < 2 AS r",
    ] {
        match &return_item(&parse_ok(query)).expr.kind {
            ExprKind::Binary(b) => {
                assert_eq!(
                    b.left,
                    Expr::unspanned(ExprKind::Variable("all".into())),
                    "{query:?}"
                )
            }
            ExprKind::Comparison(c) => {
                assert_eq!(
                    c.left,
                    Expr::unspanned(ExprKind::Variable("all".into())),
                    "{query:?}"
                )
            }
            other => panic!("{query:?}: expected an infix expression, got {other:?}"),
        }
    }
}

/// ADR-0191 Decision point 6: CASE/COUNT/EXISTS/COLLECT/REDUCE keep their
/// forms when their grammar applies, and fall back to a variable otherwise
/// (`res-case-ref`, `res-count-ref`, `res-exists-ref`, `res-collect-ref`);
/// the EXISTS fallback keeps the token's spelling.
#[test]
fn keyword_forms_and_variable_fallbacks() {
    // The forms.
    assert!(matches!(
        return_expr(&parse_ok("RETURN CASE WHEN true THEN 1 END AS r")),
        Expr {
            kind: ExprKind::Case(_),
            ..
        }
    ));
    for (query, name) in [
        ("RETURN count(x) AS r", "count"),
        ("RETURN collect(x) AS r", "collect"),
        ("RETURN exists(n.p) AS r", "exists"),
    ] {
        match &return_expr(&parse_ok(query)).kind {
            ExprKind::FunctionCall(f) => assert_eq!(f.name, name, "{query}"),
            other => panic!("{query}: expected a function call, got {other:?}"),
        }
    }
    assert!(matches!(
        return_expr(&parse_ok("RETURN reduce(s = 0, x IN [1] | s + x) AS r")),
        Expr {
            kind: ExprKind::Reduce(_),
            ..
        }
    ));

    // The bare spellings fall back to variables, spelling kept as written.
    for (query, name) in [
        ("RETURN case AS r", "case"),
        ("RETURN count AS r", "count"),
        ("RETURN collect AS r", "collect"),
        ("RETURN exists AS r", "exists"),
        ("RETURN EXISTS AS r", "EXISTS"),
        ("RETURN REDUCE AS r", "REDUCE"),
        ("RETURN reduce AS r", "reduce"),
        ("RETURN VECTOR AS r", "VECTOR"),
    ] {
        assert_eq!(
            return_expr(&parse_ok(query)),
            &Expr::unspanned(ExprKind::Variable(SmallName::from_name(name))),
            "{query}"
        );
    }
}

// ---- ADR-0191 follow-up sweep: the remaining same-class name positions ----
//
// A second probe against the same Neo4j `2026.09.0 Community` container (all
// 71 `lookup_keyword` spellings through each shape with `EXPLAIN`) found
// every clause keyword accepted at the four positions the original 31-shape
// probe did not reach: the SEARCH binding variable reference, `SCORE AS`,
// `REPORT STATUS AS` (with `ON ERROR CONTINUE`, which Neo4j requires) and
// the SET/REMOVE target variable. They read `is_schema_name()` like the
// alias, reference, binding and key positions above (ADR-0191 Decision
// point 7).

/// The 22 `CLAUSE_KEYWORDS` spellings (`token.rs`), lowercase.
const CLAUSE_KEYWORD_SPELLINGS: [&str; 22] = [
    "match", "optional", "create", "insert", "merge", "delete", "detach", "set", "remove", "with",
    "unwind", "where", "order", "by", "limit", "skip", "as", "distinct", "foreach", "union",
    "require", "drop",
];

/// The leading MATCH clause's `<search clause>`.
fn search_clause(s: &Statement) -> &SearchClause {
    match_clause(s).search.as_ref().expect("SEARCH clause")
}

/// The statement's SET clause.
fn set_clause_of(s: &Statement) -> &SetClause {
    s.clauses
        .iter()
        .find_map(|c| match c {
            Clause::Set(sc) => Some(sc),
            _ => None,
        })
        .expect("no SET clause")
}

/// The statement's REMOVE clause.
fn remove_clause_of(s: &Statement) -> &RemoveClause {
    s.clauses
        .iter()
        .find_map(|c| match c {
            Clause::Remove(rc) => Some(rc),
            _ => None,
        })
        .expect("no REMOVE clause")
}

/// The variable a SET/REMOVE item's `.prop` target navigates from.
fn property_target_variable(pa: &PropertyAccess, query: &str) -> SmallName {
    match &pa.expr.kind {
        ExprKind::Variable(v) => v.clone(),
        other => panic!("{query}: expected a variable base, got {other:?}"),
    }
}

/// ADR-0191 Decision point 7: the SEARCH binding variable reference reads
/// `is_schema_name()` -- Neo4j 2026.09 reads every keyword spelling there
/// as a variable name (the probe bound it backticked in the MATCH and
/// referenced it unquoted in SEARCH).
#[test]
fn keyword_search_binding_variable() {
    for kw in CLAUSE_KEYWORD_SPELLINGS {
        let query = format!(
            "MATCH (`{kw}`:Doc) SEARCH {kw} IN (VECTOR INDEX docs FOR [1.0] LIMIT 2) RETURN 1"
        );
        assert_eq!(search_clause(&parse_ok(&query)).binding_var, kw, "{query}");
    }

    // NULL reads as a variable too: Neo4j parses `SEARCH NULL IN (...)`
    // and rejects it semantically ("Variable `NULL` not defined" --
    // exactly what the binding-variable rule expects). The
    // unbound-reference rejection is relate-front's
    // `InvalidSearchVariableReference` check, not this read.
    let stmt =
        parse_ok("MATCH (n:Doc) SEARCH null IN (VECTOR INDEX docs FOR [1.0] LIMIT 2) RETURN 1");
    assert_eq!(search_clause(&stmt).binding_var, "null");

    // A non-name token is still rejected, as is a property access
    assert!(
        parse("MATCH (n:Doc) SEARCH 5 IN (VECTOR INDEX docs FOR [1.0] LIMIT 2) RETURN 1").is_err()
    );
    assert!(parse(
        "MATCH (n:Doc) SEARCH n.title IN (VECTOR INDEX docs FOR [1.0] LIMIT 2) RETURN 1"
    )
    .is_err());
}

/// ADR-0191 Decision point 7: the `SCORE AS` variable reads
/// `is_schema_name()` -- Neo4j 2026.09 accepts every keyword spelling
/// there.
#[test]
fn keyword_score_as_variable() {
    for kw in CLAUSE_KEYWORD_SPELLINGS {
        let query = format!(
            "MATCH (n:Doc) SEARCH n IN (VECTOR INDEX docs FOR [1.0] LIMIT 2) SCORE AS {kw} RETURN 1"
        );
        assert_eq!(
            search_clause(&parse_ok(&query)).score_var.as_ref(),
            Some(&SmallName::from_name(kw)),
            "{query}"
        );
    }
}

/// ADR-0191 Decision point 7: the `REPORT STATUS AS` variable of a
/// `CALL { ... } IN TRANSACTIONS` subquery reads `is_schema_name()` --
/// Neo4j 2026.09 accepts every keyword spelling there.
#[test]
fn keyword_report_status_as_variable() {
    for kw in CLAUSE_KEYWORD_SPELLINGS {
        let query = format!(
            "CALL {{ CREATE (x) }} IN TRANSACTIONS ON ERROR CONTINUE REPORT STATUS AS {kw} RETURN 1"
        );
        let stmt = parse_ok(&query);
        let in_tx = call_subquery_of(&stmt)
            .in_transactions
            .as_ref()
            .expect("IN TRANSACTIONS");
        assert_eq!(
            in_tx.report_status.as_ref(),
            Some(&SmallName::from_name(kw)),
            "{query}"
        );
    }
}

/// ADR-0191 Decision point 7: the SET target variable reads
/// `is_schema_name()` -- Neo4j 2026.09 accepts every keyword spelling in
/// `SET <kw>.prop = 1`, `SET <kw>:Label`, `SET <kw> = ...` and
/// `SET <kw> += {...}`.
#[test]
fn keyword_set_target_variable() {
    for kw in CLAUSE_KEYWORD_SPELLINGS {
        let query = format!("MATCH (`{kw}`:Doc) SET {kw}.prop = 1 RETURN 1");
        let stmt = parse_ok(&query);
        let SetItemKind::Property { target, .. } = &set_clause_of(&stmt).items[0].kind else {
            panic!("{query}: expected SET property target");
        };
        assert_eq!(property_target_variable(target, &query), kw, "{query}");
    }

    // The label, whole-variable and `+=` forms too.
    let stmt = parse_ok("MATCH (`match`:Doc) SET match:Label RETURN 1");
    match &set_clause_of(&stmt).items[0].kind {
        SetItemKind::Labels(set) => {
            assert_eq!(set.variable, SmallName::from_name("match"));
            assert_eq!(set.labels.len(), 1);
        }
        other => panic!("expected SET labels, got {other:?}"),
    }
    let stmt = parse_ok("MATCH (`match`:Doc) SET match = 1 RETURN 1");
    assert!(matches!(
        &set_clause_of(&stmt).items[0].kind,
        SetItemKind::Variable {
            variable,
            op: VariableSetOp::Assign,
            ..
        } if variable == "match"
    ));
    let stmt = parse_ok("MATCH (`match`:Doc) SET match += {p: 1} RETURN 1");
    assert!(matches!(
        &set_clause_of(&stmt).items[0].kind,
        SetItemKind::Variable {
            variable,
            op: VariableSetOp::Merge,
            ..
        } if variable == "match"
    ));

    // A non-name target is still rejected.
    assert!(parse("MATCH (n:Doc) SET 5.prop = 1 RETURN 1").is_err());
}

/// ADR-0191 Decision point 7: the REMOVE target variable reads
/// `is_schema_name()` -- Neo4j 2026.09 accepts every keyword spelling in
/// `REMOVE <kw>.prop` and `REMOVE <kw>:Label`.
#[test]
fn keyword_remove_target_variable() {
    for kw in CLAUSE_KEYWORD_SPELLINGS {
        let query = format!("MATCH (`{kw}`:Doc) REMOVE {kw}.prop RETURN 1");
        let stmt = parse_ok(&query);
        let RemoveItemKind::Property(target) = &remove_clause_of(&stmt).items[0].kind else {
            panic!("{query}: expected REMOVE property target");
        };
        assert_eq!(property_target_variable(target, &query), kw, "{query}");
    }

    // The label form too.
    let stmt = parse_ok("MATCH (`match`:Doc) REMOVE match:Label RETURN 1");
    assert!(matches!(
        &remove_clause_of(&stmt).items[0].kind,
        RemoveItemKind::Labels(LabelSet { variable, .. }) if variable == "match"
    ));

    // A non-name target is still rejected.
    assert!(parse("MATCH (n:Doc) REMOVE 5.prop RETURN 1").is_err());
}

/// A `DISTINCT` right after `RETURN`/`WITH` that is immediately followed by
/// `AS` is an ordinary variable being aliased, not the row modifier (Neo4j
/// `LetAcceptance` [17]: `LET DISTINCT = 1 RETURN DISTINCT AS x`). Without
/// the `AS`, the modifier reading is unchanged.
#[test]
fn distinct_immediately_before_as_is_a_variable() {
    let stmt = parse("WITH 1 AS `DISTINCT` RETURN DISTINCT AS x").expect("parses");
    assert!(
        !return_clause(&stmt).distinct,
        "DISTINCT here is a variable, not the row modifier"
    );
    assert_eq!(
        return_item(&stmt).alias.as_ref(),
        Some(&SmallName::from_name("x"))
    );

    let stmt = parse("WITH 1 AS n RETURN DISTINCT n").expect("parses");
    assert!(return_clause(&stmt).distinct, "DISTINCT stays the modifier");
}

/// Unary `+` is the identity on a numeric expression, bare and
/// parenthesized alike (live Neo4j 2026.09 parses `RETURN +1`,
/// `RETURN DISTINCT + 1`). ADR-0191 keeps one pinned divergence: the
/// operator spelling `RETURN NOT + 1` stays a syntax error. A directly
/// nested unary plus stays an invalid expression start (`+ +1`).
#[test]
fn unary_plus_parses_bare_and_parenthesized() {
    for query in [
        "RETURN (+1) AS x",
        "RETURN +1 AS x",
        "RETURN DISTINCT + 1",
        "WITH 1 AS x RETURN +x AS y",
        "WITH 2 AS v RETURN CASE v WHEN 2 CONTAINS (+1) THEN 'A' ELSE 'B' END AS t",
    ] {
        assert!(parse(query).is_ok(), "{query} must parse");
    }
    for query in ["RETURN NOT + 1 AS x", "RETURN + +1 AS x", "RETURN ++1 AS x"] {
        assert!(parse(query).is_err(), "{query} must stay a syntax error");
    }
}

/// CIP-213: a `NEXT` chain hanging off a UNION head belongs to the whole
/// composite, so the arms' columns are compared *before* the NEXT stage's
/// projection (Neo4j `NextStatementAcceptance` "Should pass constant through
/// NEXT 5": `RETURN b UNION RETURN b NEXT RETURN a + b AS x`).
#[test]
fn union_head_next_does_not_change_arm_columns() {
    assert!(
        parse("RETURN EXISTS { RETURN 1 AS b UNION RETURN 2 AS b NEXT RETURN b + 1 AS x } AS x")
            .is_ok(),
        "the arms agree on `b`; the NEXT stage's `x` is not an arm column"
    );
}
