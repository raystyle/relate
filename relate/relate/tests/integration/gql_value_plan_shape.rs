//! The GQL `VALUE` plan-shape proofs (ADR-0811): the ADR-0555 streaming
//! shape (a generated `UNWIND` feed with `VALUE` definitions in scope
//! streams into the bounded page), the PROFILE plan-shape proof that
//! `VALUE`-bound node predicates stay on the batched `NodeBytecode` path,
//! and the EXPLAIN/PROFILE plan tree's `Value` operator — split from
//! `gql_value.rs` (the gate and the definition rules), whose fixtures and
//! gated connections this module shares.

use super::gql_value::{gated, people};
use crate::common;

use common::plan::{find_node, find_nodes, plan, served};
use common::rows::{rows, run};
use common::values::{int, string};
use relate::{PreviewFeature, Value};
use relate_model::wire::plan_keys;

/// The ADR-0555 streaming shape: a generated `UNWIND` feed with `VALUE`
/// definitions in scope streams into the bounded window — 200k rows
/// answer under the 16 MiB workspace pool a materialized 200k-row hold
/// refuses, whatever the input count.
#[test]
fn an_unwind_feed_with_value_definitions_streams_into_the_page() {
    const BUDGET: u64 = 16 << 20;
    let mut c = common::fixtures::connection_with(relate::OpenOptions {
        concurrent_logical_workspace_limit: Some(BUDGET),
        ..common::fixtures::preview_options(&[PreviewFeature::GqlValue])
    });
    let windowed = common::rows::first_column(&common::rows::run(
        &mut c,
        "VALUE x = 5 UNWIND range(1, 200000) AS i WITH i + x AS y \
         ORDER BY y DESC LIMIT 5 RETURN y",
    ));
    assert_eq!(
        windowed,
        vec![
            int(200005),
            int(200004),
            int(200003),
            int(200002),
            int(200001)
        ]
    );
    let paged = common::rows::first_column(&common::rows::run(
        &mut c,
        "VALUE x = 5 UNWIND range(1, 200000) AS i WITH i + x AS y LIMIT 5 RETURN y",
    ));
    assert_eq!(paged, vec![int(6), int(7), int(8), int(9), int(10)]);
}

/// The perturbation grid every plan-shape proof reads: each spelling
/// beside its `$parameter` twin — the base comparison, the mirrored
/// comparison, `AND` and `OR` over two properties, and the negated form.
const PERTURBATIONS: [(&str, &str); 5] = [
    (
        "VALUE minAge = 30 MATCH (n:Person) WHERE n.age > minAge \
         RETURN n.name AS name LIMIT 99",
        "MATCH (n:Person) WHERE n.age > $minAge RETURN n.name AS name LIMIT 99",
    ),
    (
        "VALUE minAge = 30 MATCH (n:Person) WHERE minAge < n.age \
         RETURN n.name AS name LIMIT 99",
        "MATCH (n:Person) WHERE $minAge < n.age RETURN n.name AS name LIMIT 99",
    ),
    (
        "VALUE minAge = 30 MATCH (n:Person) WHERE n.age > minAge AND n.score >= minAge - 10 \
         RETURN n.name AS name LIMIT 99",
        "MATCH (n:Person) WHERE n.age > $minAge AND n.score >= $minAge - 10 \
         RETURN n.name AS name LIMIT 99",
    ),
    (
        "VALUE minAge = 30 MATCH (n:Person) WHERE n.age > minAge OR n.score >= minAge + 50 \
         RETURN n.name AS name LIMIT 99",
        "MATCH (n:Person) WHERE n.age > $minAge OR n.score >= $minAge + 50 \
         RETURN n.name AS name LIMIT 99",
    ),
    (
        "VALUE minAge = 30 MATCH (n:Person) WHERE NOT (n.age <= minAge) \
         RETURN n.name AS name LIMIT 99",
        "MATCH (n:Person) WHERE NOT (n.age <= $minAge) RETURN n.name AS name LIMIT 99",
    ),
];

/// The PROFILE plan-shape proof (ADR-0720): a node predicate whose bound
/// operand is a `VALUE` definition compiles into the batched
/// `NodeBytecode` path — the label scan reports the batched arg and no
/// rung serves the clause — for the base comparison and every syntactic
/// perturbation over a bounded page, exactly as the literal spelling
/// does.
#[test]
fn value_bound_node_predicates_stay_batched_on_the_bytecode_paths() {
    let mut c = people();
    // The literal bound keeps the same batched path — spelled in the same
    // loop, never a second hand-written copy of its body.
    let literal = "MATCH (n:Person) WHERE n.age > 30 RETURN n.name AS name LIMIT 99";
    for query in PERTURBATIONS
        .iter()
        .map(|(value_query, _)| *value_query)
        .chain(std::iter::once(literal))
    {
        let result = run(&mut c, &format!("PROFILE {query}"));
        let tree = plan(&result);
        assert!(
            served(tree).is_none(),
            "{query}: the predicate must not decline to the walker: {tree:?}"
        );
        let scan = find_node(tree, "NodeByLabelScan")
            .unwrap_or_else(|| panic!("{query}: the pattern label-scans: {tree:?}"));
        assert_eq!(
            common::plan::wire_arg(scan, plan_keys::BATCHED),
            Some(Value::Bool(true)),
            "{query}: the scan/filter chain stays batched"
        );
    }
}

/// The differential half of the grid: every `VALUE` spelling answers
/// exactly what its `$parameter` twin answers.
#[test]
fn the_value_spelling_answers_the_parameter_spelling() {
    let mut c = people();
    for (query, parameter_query) in PERTURBATIONS {
        let parameter_rows = common::rows::run_with_params(
            &mut c,
            parameter_query,
            common::values::params(&[("minAge", int(30))]),
        )
        .rows;
        assert_eq!(
            rows(&mut c, query),
            parameter_rows,
            "{query}: the VALUE spelling answers the parameter spelling"
        );
    }
}

/// The two-hop rung: a pattern with `VALUE`-constant predicates on both
/// ends runs the chain kernel rather than the walker.
#[test]
fn the_hop_kernel_serves_value_constants() {
    let mut c = people();
    for hop_query in [
        "VALUE minAge = 30 MATCH (a:Person)-[:KNOWS]->(b:Person) \
         WHERE a.age > minAge AND b.age > minAge \
         RETURN a.name AS a, b.name AS b LIMIT 99",
        "VALUE minAge = 30 MATCH (a:Person)-[:KNOWS]->(b:Person) \
         WHERE minAge < a.age AND b.age > minAge \
         RETURN a.name AS a, b.name AS b LIMIT 99",
    ] {
        let profiled = run(&mut c, &format!("PROFILE {hop_query}"));
        let tree = plan(&profiled);
        assert_eq!(
            common::plan::rung(served(tree).expect("a rung serves the hop")),
            Some(relate::KernelRung::Chain { hops: 1 }),
            "{hop_query}: the chain kernel serves the VALUE-constant hops, not the walker"
        );
    }
}

/// The inline property-qualifier spelling takes exactly the path its
/// literal twin takes — a `VALUE` operand adds no decline of its own.
#[test]
fn the_inline_value_qualifier_takes_the_literal_twins_path() {
    let mut c = people();
    let inline_valued =
        "VALUE target = 35 MATCH (n:Person {age: target}) RETURN n.name AS name LIMIT 99";
    let inline_literal = "MATCH (n:Person {age: 35}) RETURN n.name AS name LIMIT 99";
    assert_eq!(
        rows(&mut c, inline_valued),
        rows(&mut c, inline_literal),
        "the inline VALUE operand answers the literal twin"
    );
    let scan_facts = |tree: &relate::PlanNode| {
        find_node(tree, "NodeByLabelScan").map(|scan| {
            (
                scan.details.clone(),
                common::plan::wire_arg(scan, plan_keys::BATCHED),
                scan.metrics.as_ref().and_then(|metrics| metrics.kernel),
            )
        })
    };
    let valued_profiled = run(&mut c, &format!("PROFILE {inline_valued}"));
    let valued_tree = plan(&valued_profiled);
    let twin_profiled = run(&mut c, &format!("PROFILE {inline_literal}"));
    let twin_tree = plan(&twin_profiled);
    assert_eq!(
        scan_facts(valued_tree),
        scan_facts(twin_tree),
        "the inline VALUE operand adds no decline beyond the literal twin's path"
    );
    assert_eq!(
        rows(
            &mut c,
            "VALUE target = 35 MATCH (n:Person {age: target}) RETURN n.name AS name"
        ),
        vec![vec![string("Carol")]]
    );
}

/// The plan tree carries the definitions: an `EXPLAIN` (and a `PROFILE`)
/// stamps one `Value` operator per definition block — the binding names
/// as its identifiers, one `name = expr` detail per binding, and no
/// metrics of its own — once for a stage-level definition and once per
/// brace-isolated arm.
#[test]
fn explain_and_profile_carry_the_value_plan_node() {
    let mut c = gated();
    let result = run(&mut c, "EXPLAIN VALUE x = 1, y = 2 RETURN x + y AS z");
    let node = find_node(plan(&result), "Value").expect("the definition block has a node");
    assert_eq!(node.details, "x = 1, y = 2");
    assert_eq!(node.identifiers, vec!["x".to_string(), "y".to_string()]);
    assert!(node.metrics.is_none());

    let profiled = run(&mut c, "PROFILE VALUE x = 1, y = 2 RETURN x + y AS z");
    let node = find_node(plan(&profiled), "Value").expect("the profiled tree keeps the node");
    assert!(
        node.metrics.is_none(),
        "a definition executes no operator work"
    );

    let stage_level = run(&mut c, "EXPLAIN VALUE x = 1 RETURN x UNION RETURN x");
    assert_eq!(
        find_nodes(plan(&stage_level), "Value").len(),
        1,
        "a stage-level definition stamps one node"
    );
    let arms = run(
        &mut c,
        "EXPLAIN { VALUE x = 1 RETURN x } UNION { VALUE x = 2 RETURN x }",
    );
    assert_eq!(
        find_nodes(plan(&arms), "Value").len(),
        2,
        "each brace-isolated arm stamps its own node"
    );
}
