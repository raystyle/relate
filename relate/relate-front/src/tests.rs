use super::*;
use crate::test_gates::assert_preview_gate_closed;

/// Each typed gate site the registry declares does what it names. A
/// `ParseOption` site changes `ParseOptions` when its feature is enabled, a
/// feature with none leaves them untouched, an `AstDetector` site's detector
/// fires on a statement using the construct, and a `GraphTypeMembership` site
/// is reported by the graph-type walk. The detector probes are keyed by the
/// site vocabulary (`DetectorKind`), never by feature, so the test restates
/// no row; a new site kind is classified in `GateSite::owner`, and this
/// test's match over the owner vocabulary is untouched by it. The negative
/// direction: every payload vocabulary row — each detector kind and each
/// parse option — is declared by some registry row, so a row dropping its
/// last site of a kind fails here.
#[test]
fn declared_gate_sites_behave_as_named() {
    use relate_core::{
        DetectorKind, GateOwner, GateSite, ParseOption, PreviewFeature, PreviewFeatures,
        PREVIEW_FEATURES,
    };
    fn probe(kind: DetectorKind) -> &'static str {
        match kind {
            DetectorKind::HybridSearch => COMBINE_QUERY,
            DetectorKind::LocalCallables => "DEFINE FUNCTION f() = 1 RETURN f()",
            DetectorKind::Float16 => "RETURN vector([1.0], 1, FLOAT16)",
            DetectorKind::PathConstruction => PATH_CONSTRUCT_QUERY,
            DetectorKind::GqlValue => GQL_VALUE_QUERY,
            DetectorKind::SimplePathMode => SIMPLE_PATH_MODE_QUERY,
        }
    }
    fn graph_type_probe(feature: PreviewFeature) -> &'static str {
        match feature {
            PreviewFeature::GraphTypeOptProps => {
                "ALTER CURRENT GRAPH TYPE SET { (:L => {p :: ANY}) }"
            }
            PreviewFeature::GraphTypeDefaultValues => {
                "ALTER CURRENT GRAPH TYPE SET { (:L => {p :: STRING DEFAULT ON COMMIT 'x'}) }"
            }
            PreviewFeature::GraphTypeImpliedLabels => {
                "ALTER CURRENT GRAPH TYPE SET { (:A => {p :: STRING}), (:B => :A) }"
            }
            PreviewFeature::GraphTypeShowVariants => "SHOW CURRENT GRAPH TYPE AS CONSOLIDATED",
            other => panic!(
                "{}: GraphTypeMembership is declared only by graph-type rows",
                other.kebab_name()
            ),
        }
    }
    let mut declared_kinds = std::collections::HashSet::new();
    let mut declared_options = std::collections::HashSet::new();
    for feature in PREVIEW_FEATURES {
        let name = feature.kebab_name();
        // The canonical options with the feature enabled, so a probe that
        // needs a parse-time gate still parses.
        let options = parse_options(PreviewFeatures::none().with_feature(*feature));
        let parse_gated = feature
            .gate_sites()
            .iter()
            .any(|site| matches!(site, GateSite::ParseOption(_)));
        assert_eq!(
            parse_gated,
            options != relate_parser::lexer::ParseOptions::default(),
            "{name}: parse-site mismatch"
        );
        for site in feature.gate_sites() {
            // The owner vocabulary: a site the front does not own lands
            // in one no-op arm whatever it is. A new site kind names its
            // consumer in `GateSite::owner` and lands in one of these
            // arms.
            match site.owner() {
                GateOwner::Detect(kind) => {
                    declared_kinds.insert(kind);
                    let src = probe(kind);
                    let stmt = parse_sized_with_options(src, options).expect("probe parses");
                    let detected =
                        crate::preview_gate::scan_detected_gates(&stmt, PreviewFeatures::none())
                            .expect("detector runs");
                    assert!(
                        detected.uses_detector(kind),
                        "{name}: {kind:?} detector did not fire on {src}"
                    );
                }
                GateOwner::GraphTypeWalk => {
                    let src = graph_type_probe(*feature);
                    let stmt = parse_sized_with_options(src, options).expect("probe parses");
                    let detected =
                        crate::preview_gate::scan_detected_gates(&stmt, PreviewFeatures::none())
                            .expect("gate walk");
                    assert!(
                        detected.uses_graph_type_feature(*feature),
                        "{name}: the graph-type walk did not report it on {src}"
                    );
                }
                // Covered by the parse-site assertion above (the option
                // joins the declared set) or by the consumer test in
                // `relate/src/tests/preview.rs`.
                GateOwner::Parse(option) => {
                    declared_options.insert(option);
                }
                GateOwner::External => {}
            }
        }
    }
    for kind in DetectorKind::ALL {
        assert!(
            declared_kinds.contains(kind),
            "no registry row declares the {kind:?} detector site"
        );
    }
    for option in ParseOption::ALL {
        assert!(
            declared_options.contains(option),
            "no registry row declares the {option:?} parse site"
        );
    }
}

use relate_ir::{Clause, Expr};

#[test]
fn oversized_query_is_rejected() {
    let oversized = "a".repeat(relate_parser::parser::MAX_QUERY_BYTES + 1);
    let error = match parse_and_lower_statement(&oversized) {
        Ok(_) => panic!("oversized query unexpectedly parsed"),
        Err(error) => error.to_string(),
    };
    assert!(error.contains("maximum query size"), "{error}");
    assert!(
        error.contains(&relate_parser::parser::MAX_QUERY_BYTES.to_string()),
        "{error}"
    );
}

/// The hybrid-search showcase query, shared by the two preview-gate tests.
const COMBINE_QUERY: &str = "MATCH (node) \
    SEARCH node IN ( \
      COMBINE ( \
        VECTOR INDEX v FOR [1.0] LIMIT 10 WEIGHT 0.7, \
        FULLTEXT INDEX f FOR 'text' LIMIT 10 WEIGHT 0.3 \
      ) USING WRRF WITH CONSTANT 60 \
    ) SCORE AS score \
    RETURN node, score";

#[test]
fn hybrid_search_gate_fails_closed_without_the_opt_in() {
    // ADR-0371: a COMBINE query behind a preview set that does not
    // include `hybrid-search` fails with the authored opt-in error —
    // a listed row's closed form teaches the opt-in by design — before
    // anything of it lowers.
    assert_preview_gate_closed(COMBINE_QUERY, relate_core::PreviewFeature::HybridSearch);
}

#[test]
fn hybrid_search_gate_admits_the_opt_in() {
    let enabled = relate_core::PreviewFeatures::parse("hybrid-search").features();
    let lowered = parse_and_lower_statement_with_preview(COMBINE_QUERY, enabled)
        .expect("the gated entry lowers a COMBINE under the opt-in");
    assert_eq!(lowered.preamble, relate_parser::PreambleMode::Execute);
    let relate_ir::Clause::Match {
        search: Some(_), ..
    } = &lowered.query.parts[0].clauses[0]
    else {
        panic!("expected a MATCH with a SEARCH clause");
    };
}

/// The CIP-231 showcase query, shared by the two preview-gate tests.
const LOCAL_CALLABLES_QUERY: &str = "DEFINE FUNCTION isEven(num) = \
    CASE WHEN num % 2 = 0 THEN true ELSE false END \
    UNWIND range(1,4) AS x RETURN x, isEven(x) AS isEven";

#[test]
fn local_callables_gate_fails_closed_without_the_opt_in() {
    // ADR-0371: a DEFINE query behind a preview set that does not
    // include `local-callables` fails with the authored opt-in error —
    // a listed row's closed form teaches the opt-in by design — before
    // anything of it rewrites or lowers.
    assert_preview_gate_closed(
        LOCAL_CALLABLES_QUERY,
        relate_core::PreviewFeature::LocalCallables,
    );
}

#[test]
fn local_callables_gate_admits_the_opt_in() {
    let enabled = relate_core::PreviewFeatures::parse("local-callables").features();
    let lowered = parse_and_lower_statement_with_preview(LOCAL_CALLABLES_QUERY, enabled)
        .expect("the gated entry lowers a local callable under the opt-in");
    assert_eq!(lowered.preamble, relate_parser::PreambleMode::Execute);
    // The rewrite eliminated the definition: the lowered query is
    // plain pre-existing Cypher (a COLLECT subquery under `head`).
    assert!(lowered.query.parts[0]
        .clauses
        .iter()
        .any(|clause| matches!(clause, relate_ir::Clause::Unwind { .. })));
}

/// Invariant (LABS-1120): `lex_parse` has ONE meaning — the parse
/// call's own window — so the two stamping entries (the plain entry
/// and the engine's gated entry) must measure the same work under the
/// name. Pinned by comparing both entries' `lex_parse` on the same
/// statement: the gated entry additionally runs the preview-detector
/// walk after its parse, so if either entry ever again closes the
/// window late (swallowing that walk, which the local-callables
/// statement makes real work), the ratio diverges past the bound.
#[test]
fn both_entries_lex_parse_measure_the_same_span() {
    for src in [
        "MATCH (n:Person) WHERE n.name = 'a' RETURN n.name",
        LOCAL_CALLABLES_QUERY,
    ] {
        let enabled = relate_core::PreviewFeatures::parse("local-callables").features();
        // Min of three per entry: the first call through a cold path
        // pays warmup the second entry does not, and min-of-same-work
        // is the stable estimator of the span itself.
        let min_lex_parse = |lower: &dyn Fn(&str) -> Result<LoweredStatement>| {
            (0..3)
                .map(|_| {
                    lower(src)
                        .expect("the sample statement lowers")
                        .stages
                        .lex_parse
                        .as_nanos()
                })
                .min()
                .expect("three samples")
        };
        let (plain_ns, gated_ns) = (
            min_lex_parse(&parse_and_lower_statement),
            min_lex_parse(&|s| parse_and_lower_statement_with_preview(s, enabled)),
        );
        let ratio = plain_ns.max(gated_ns) as f64 / plain_ns.min(gated_ns).max(1) as f64;
        assert!(
            ratio <= 3.0,
            "{src}: the entries' lex_parse windows diverged ({plain_ns} ns vs                  {gated_ns} ns, ratio {ratio}) — they no longer measure the same span"
        );
    }
}

/// Invariant (LABS-1120): the PARSE stage's fine sub-split partitions
/// the entry's own measured window — `lex_parse + rewrite + lower`
/// never exceeds the whole entry call's duration, and each sub-window
/// is non-negative. Pinned over a plain statement and a local-callables
/// statement so the rewrite window is exercised with real work in it.
#[test]
fn parse_stages_partition_the_entry_window() {
    let samples = [
        "MATCH (n:Person) WHERE n.name = 'a' RETURN n.name",
        LOCAL_CALLABLES_QUERY,
    ];
    for src in samples {
        let enabled = relate_core::PreviewFeatures::parse("local-callables").features();
        let started = Instant::now();
        let lowered = parse_and_lower_statement_with_preview(src, enabled)
            .expect("the sample statement lowers");
        let whole = started.elapsed();
        let sum = lowered.stages.lex_parse + lowered.stages.rewrite + lowered.stages.lower;
        assert!(
            sum <= whole,
            "{src}: stages {sum:?} exceed the entry window {whole:?}"
        );
    }
}

/// The `FOR` clause showcase query: the clause is default
/// dialect, so it lowers with no preview opt-in.
const GQL_FOR_QUERY: &str = "FOR x IN [1, 2, 3] RETURN x";

#[test]
fn gql_for_lowers_onto_unwind_without_a_gate() {
    let lowered =
        parse_and_lower_statement_with_preview(GQL_FOR_QUERY, relate_core::PreviewFeatures::none())
            .expect("the graduated FOR clause lowers without any opt-in");
    assert_eq!(lowered.preamble, relate_parser::PreambleMode::Execute);
    // CIP-250: the FOR clause lowers onto the existing UNWIND
    // operator -- no new IR clause shape.
    assert!(matches!(
        &lowered.query.parts[0].clauses[0],
        relate_ir::Clause::Unwind { .. }
    ));
}

/// The gated entry lowers plain statements with no opt-in — the
/// entry-level property the per-gate closed tests do not restate.
#[test]
fn an_ungated_statement_lowers_through_the_gated_entry() {
    parse_and_lower_statement_with_preview("RETURN 1", relate_core::PreviewFeatures::none())
        .expect("the gated entry lowers plain statements with no opt-in");
}

/// The four Cypher 25 chronological operators, in one showcase query.
const CHRONOLOGICAL_QUERY: &str = "RETURN date('2020-01-01') IS BEFORE date('2020-01-02') \
    AS result";

#[test]
fn chronological_comparisons_lower_without_a_gate() {
    // Default dialect since the graduation (ADR-0922): the operators
    // lower with no preview opt-in in any source.
    let lowered = parse_and_lower_statement_with_preview(
        CHRONOLOGICAL_QUERY,
        relate_core::PreviewFeatures::none(),
    )
    .expect("a chronological comparison lowers with no opt-in");
    let Clause::Return { items, .. } = &lowered.query.parts[0].clauses[0] else {
        panic!("expected a RETURN clause");
    };
    assert!(
        matches!(items[0].expr, Expr::ChronoCompare { .. }),
        "expected the chronological comparison, got {:?}",
        items[0].expr
    );
}

const PATH_CONSTRUCT_QUERY: &str = "MATCH (a)-[r]->(b) RETURN PATH [a, r, b] AS p";

#[test]
fn path_construction_gate_fails_closed_without_the_opt_in() {
    assert_preview_gate_closed(
        PATH_CONSTRUCT_QUERY,
        relate_core::PreviewFeature::PathConstruction,
    );
}

#[test]
fn path_construction_gate_admits_the_opt_in() {
    let enabled = relate_core::PreviewFeatures::parse("path-construction").features();
    let lowered = parse_and_lower_statement_with_preview(PATH_CONSTRUCT_QUERY, enabled)
        .expect("the gated entry lowers a path constructor under the opt-in");
    let Clause::Return { items, .. } = &lowered.query.parts[0].clauses[1] else {
        panic!("expected a RETURN clause");
    };
    assert!(
        matches!(&items[0].expr, Expr::PathConstruct { elements } if elements.len() == 3),
        "expected the path constructor, got {:?}",
        items[0].expr
    );
}

/// The complex-pattern showcase: two components and a two-hop pattern, the
/// shape `FulltextSearchWithComplexPatternAcceptance` admits under
/// Neo4j's complex-pattern mode.
const COMPLEX_SEARCH_QUERY: &str = "MATCH (seed:Person {name: 'Alice'}), (p:Person) \
    SEARCH p IN (FULLTEXT INDEX personBios FOR 'brave' LIMIT 5) \
    RETURN p.name AS person";

/// ADR-0678: the complex-pattern mode graduated — every pattern shape the
/// general MATCH machinery accepts lowers under the default dialect, and
/// the `complex-search-patterns` opt-in is gone with the gate it widened.
#[test]
fn complex_search_patterns_lower_under_the_default_dialect() {
    let lowered = parse_and_lower(COMPLEX_SEARCH_QUERY)
        .expect("a complex SEARCH pattern lowers without any opt-in");
    let Clause::Match {
        search: Some(_), ..
    } = &lowered.parts[0].clauses[0]
    else {
        panic!("expected a MATCH with a SEARCH clause");
    };
    let graduated = relate_core::PreviewFeatures::parse("complex-search-patterns");
    assert_eq!(graduated.features(), relate_core::PreviewFeatures::none());
    assert_eq!(graduated.warnings().len(), 1);
    assert!(
        graduated.warnings()[0]
            .to_string()
            .contains("unknown preview feature"),
        "{}",
        graduated.warnings()[0]
    );
}

const GQL_VALUE_QUERY: &str = "VALUE x = 1 RETURN x";

const SIMPLE_PATH_MODE_QUERY: &str = "MATCH SIMPLE (a)-[:R]-{1,3}(b) RETURN count(*) AS c";

#[test]
fn simple_path_mode_gate_fails_closed_in_every_pattern_position() {
    for query in [
        SIMPLE_PATH_MODE_QUERY,
        "MATCH p = SIMPLE (a)-->(b) RETURN p",
        "MATCH SIMPLE PATHS (a)-->(b) RETURN a",
        "MATCH p = ANY SHORTEST SIMPLE (a)-[*]->(b) RETURN p",
        "MATCH (a) WHERE EXISTS { MATCH SIMPLE (a)-->+(b) } RETURN a",
        "MATCH (a) CALL (a) { MATCH SIMPLE (a)-->(b) RETURN b } RETURN b",
        "MATCH (a) RETURN COUNT { MATCH p = SIMPLE (a)-->{2}(a) RETURN p } AS c",
    ] {
        assert_preview_gate_closed(query, relate_core::PreviewFeature::SimplePathMode);
    }
}

#[test]
fn simple_path_mode_gate_admits_the_opt_in_and_spares_the_other_modes() {
    let enabled = relate_core::PreviewFeatures::none()
        .with_feature(relate_core::PreviewFeature::SimplePathMode);
    parse_and_lower_statement_with_preview(SIMPLE_PATH_MODE_QUERY, enabled)
        .expect("SIMPLE lowers under the opt-in");
    for mode in
        relate_parser::PathMode::modes().filter(|mode| *mode != relate_parser::PathMode::Simple)
    {
        let query = format!(
            "MATCH {} (a)-[:R]-{{1,3}}(b) RETURN count(*) AS c",
            mode.keyword()
        );
        assert!(
            parse_and_lower_statement_with_preview(&query, relate_core::PreviewFeatures::none())
                .is_ok(),
            "{mode:?} stays ungated"
        );
    }
    assert!(parse_and_lower_statement_with_preview(
        "MATCH (simple)-->(b) RETURN simple",
        relate_core::PreviewFeatures::none()
    )
    .is_ok());
}

#[test]
fn gql_value_gate_fails_closed_without_the_opt_in() {
    assert_preview_gate_closed(GQL_VALUE_QUERY, relate_core::PreviewFeature::GqlValue);
}

#[test]
fn gql_value_gate_admits_the_opt_in() {
    let enabled = relate_core::PreviewFeatures::parse("gql-value").features();
    let lowered = parse_and_lower_statement_with_preview(GQL_VALUE_QUERY, enabled)
        .expect("the gated entry lowers VALUE under the opt-in");
    assert_eq!(lowered.query.value_defs.len(), 1);
    assert_eq!(lowered.query.value_defs[0].bindings.len(), 1);
    assert_eq!(lowered.query.value_defs[0].bindings[0].name, "x");
}

#[test]
fn gql_value_gate_detects_nested_value_definitions() {
    for query in [
        "{ VALUE x = 1 RETURN x }",
        "CALL () { VALUE x = 1 RETURN x } RETURN x",
        "RETURN EXISTS { VALUE x = 1 RETURN x } AS res",
        "WHEN true THEN { VALUE x = 1 RETURN x }",
    ] {
        assert_preview_gate_closed(query, relate_core::PreviewFeature::GqlValue);
    }
}

#[test]
fn gql_value_local_callables_resolve_and_lower() {
    let enabled = relate_core::PreviewFeatures::parse("local-callables,gql-value").features();
    for query in [
        "DEFINE FUNCTION func(a) = a + 1 VALUE x = 1 VALUE y = func(x) RETURN y",
        "DEFINE FUNCTION func(a) { RETURN a + 1 AS b LIMIT 1 } VALUE x = 1 VALUE y = func(x) RETURN y",
        "DEFINE FUNCTION func(a) { VALUE k = a + 1 RETURN k LIMIT 1 } RETURN func(5)",
        "DEFINE PROCEDURE p(a) { VALUE k = a + 1 RETURN k AS a } CALL p(5) YIELD a RETURN a",
        "DEFINE PROCEDURE p(a) { VALUE k = a + 1 RETURN k AS b } CALL p(5) YIELD b AS a RETURN a",
    ] {
        parse_and_lower_statement_with_preview(query, enabled)
            .unwrap_or_else(|e| panic!("failed to lower `{query}`: {e}"));
    }
}

#[test]
fn gql_value_unions_isolate_their_definitions() {
    let union = parse_and_lower("{ VALUE x = 1 RETURN x } UNION { VALUE x = 1 RETURN x }").unwrap();
    assert!(union.value_defs.is_empty());
    assert_eq!(union.parts.len(), 2);
    assert_eq!(union.parts[0].value_defs.len(), 1);
    assert_eq!(union.parts[1].value_defs.len(), 1);
}

#[test]
fn gql_value_front_rules_accept_the_valid_shapes() {
    for ok_query in [
        "VALUE x = 1 VALUE y = x + 1 RETURN x + y AS z",
        "VALUE x = 1 UNWIND [1, 2, 3] AS n WITH count(*) AS cnt RETURN cnt + x AS total",
        "VALUE x = 1 UNWIND [1, 2, 3] AS n RETURN count(*) + x AS total",
        "VALUE x = 1 UNWIND [1, 2] AS n RETURN count(*) AS c ORDER BY c + x",
        "VALUE x = 1 CALL (x) { RETURN x + 1 AS y } RETURN x + y AS z",
        "UNWIND [1, 2] AS r CALL (r) { VALUE x = r + 1 RETURN x } RETURN r, x",
        "VALUE x = COUNT { MATCH (n) RETURN count(n) } RETURN x",
        "VALUE x = EXISTS { MATCH (n) RETURN n } RETURN x",
        "VALUE x = 1 USE neo4j RETURN x",
        "CALL () { RETURN 1 AS a NEXT { VALUE y = 2 RETURN a + y AS b NEXT RETURN EXISTS { RETURN y } AS c } } RETURN c",
        "RETURN EXISTS { RETURN 1 AS a NEXT { VALUE y = 2 RETURN a + y AS b NEXT RETURN b + y AS c } } AS res",
        "RETURN EXISTS { { VALUE x = 1 RETURN x } NEXT RETURN x } AS res",
        "RETURN EXISTS { { VALUE x = 1 WITH x RETURN * } NEXT RETURN x } AS res",
        "CALL () { { VALUE x = 1 WITH x RETURN * } NEXT RETURN x } RETURN x",
        "WITH 1 AS x CALL { VALUE x = 2 RETURN x AS y } RETURN x, y",
        "VALUE x = 1 CALL { VALUE x = 2 RETURN x AS y } RETURN x, y",
        "MATCH (n) CALL () { VALUE n = 'hello' RETURN left(n, 1) AS x } RETURN n, x",
        "MATCH (n) CALL () { VALUE n = true RETURN n AND true AS x } RETURN n, x",
        "WITH 1 AS k CALL () { VALUE k = 'prop' MATCH (n) SET n[k] = 1 RETURN n } RETURN n",
    ] {
        parse_and_lower(ok_query).unwrap_or_else(|e| panic!("expected ok for `{ok_query}`: {e}"));
    }
}

#[test]
fn gql_value_front_rules_reject_the_invalid_shapes() {
    for (bad_query, expected) in [
        ("VALUE x = count(*) RETURN x", "InvalidAggregation"),
        (
            "VALUE x = 1 VALUE y = count(x) RETURN x, y",
            "InvalidAggregation",
        ),
        ("VALUE x = unk RETURN x", "UndefinedVariable"),
        ("VALUE x = 1, y = x RETURN x, y", "UndefinedVariable"),
        (
            "VALUE x = 1 CALL () { RETURN x + 1 AS y } RETURN y",
            "UndefinedVariable",
        ),
        ("VALUE x = 1 VALUE x = 2 RETURN x", "VariableAlreadyBound"),
        ("VALUE x = 1, x = 2 RETURN x", "VariableAlreadyBound"),
        ("VALUE x = 1 MATCH (x) RETURN x", "VariableTypeConflict"),
        (
            "VALUE x = 1 UNWIND [1] AS x RETURN x",
            "VariableAlreadyBound",
        ),
        (
            "CALL () { VALUE x = true RETURN * } RETURN x",
            "NoVariablesInScope",
        ),
        ("VALUE x = ()-->() RETURN x", "pattern"),
        (
            "CALL () { RETURN 1 AS a NEXT { VALUE x = ()-->() RETURN x UNION RETURN 2 AS x } } RETURN x",
            "pattern",
        ),
        (
            "CALL () { { VALUE x = 1 RETURN 2 AS a } NEXT MATCH (n) WHERE n.p = x RETURN a } RETURN a",
            "UndefinedVariable",
        ),
        (
            "RETURN EXISTS { { VALUE x = 1 RETURN 2 AS a } NEXT RETURN x } AS res",
            "UndefinedVariable",
        ),
        (
            "WITH 1 AS x CALL { VALUE y = x RETURN y } RETURN x, y",
            "UndefinedVariable",
        ),
    ] {
        let err = parse_and_lower(bad_query)
            .expect_err(&format!("expected error for `{bad_query}`"))
            .to_string();
        assert!(
            err.to_lowercase().contains(&expected.to_lowercase()),
            "wrong error for `{bad_query}` (expected `{expected}`): {err}"
        );
    }
}

#[test]
fn return_one() {
    let q = parse_and_lower("RETURN 1 AS n").unwrap();
    assert!(matches!(q.parts[0].clauses[0], Clause::Return { .. }));
    let Clause::Return { items, .. } = &q.parts[0].clauses[0] else {
        panic!("expected return");
    };
    assert!(matches!(items[0].expr, Expr::Int(1)));
    assert!(items[0].alias.as_ref().is_some_and(|a| a == "n"));
}

#[test]
fn create_match_roundtrip_shape() {
    let q = parse_and_lower("CREATE (a:Person {name: 'Ada'}) RETURN a.name").unwrap();
    assert!(matches!(q.parts[0].clauses[0], Clause::Create { .. }));
    assert!(matches!(q.parts[0].clauses[1], Clause::Return { .. }));
}

#[test]
fn rejects_parameter_maps_in_patterns() {
    for cypher in [
        "MATCH (n $param) RETURN n",
        "MATCH ()-[r:FOO $param]->() RETURN r",
        "MERGE (n $param)",
    ] {
        let error = parse_and_lower(cypher).unwrap_err().to_string();
        assert!(
            error.contains("InvalidParameterUse"),
            "wrong error for {cypher}: {error}"
        );
    }
}

#[test]
fn yield_star_is_marked_on_call() {
    let q = parse_and_lower("CALL test.my.proc() YIELD *").unwrap();
    let Clause::Call { yield_items, .. } = &q.parts[0].clauses[0] else {
        panic!("expected call");
    };
    assert!(matches!(yield_items, relate_ir::YieldItems::Star));
}

#[test]
fn malformed_var_length_is_invalid_relationship_pattern() {
    let error = parse_and_lower("MATCH (a)-[:LIKES..]->(c) RETURN a")
        .unwrap_err()
        .to_string();
    assert!(error.contains("InvalidRelationshipPattern"), "{error}");
}

#[test]
fn with_order_by_complex_agg_is_ambiguous() {
    // The non-aggregate side is NOT a projection item, so mixing it with
    // the aggregation stays the ambiguous shape.
    let error = parse_and_lower(
        "MATCH (me: Person)--(you: Person)
         WITH me.age + you.age AS agg, count(*) AS cnt
         ORDER BY me.age + you.age * 2 + count(*)
         RETURN *",
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("AmbiguousAggregationExpression"), "{error}");
}

#[test]
fn with_order_by_may_decompose_a_projected_expression() {
    // The non-aggregate side is verbatim a projection item, which is the
    // grouping key (ReturnOrderBy6 [5]'s WITH spelling).
    parse_and_lower(
        "MATCH (me: Person)--(you: Person)
         WITH me.age + you.age AS agg, count(*) AS cnt
         ORDER BY me.age + you.age + count(*)
         RETURN *",
    )
    .unwrap();
}
