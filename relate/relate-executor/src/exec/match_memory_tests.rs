//! Memory independent of path count: a `MATCH` feeding an aggregation folds
//! its rows as they are produced, so the workspace peak does not grow with
//! the number of path rows. Each statement runs at N and 4N path rows and
//! the peak workspace charge at 4N must stay within 1.25x of the peak at N.
//! A `MATCH` feeding `UNWIND`/`FOR` streams through the generator the same
//! way, into the follower's fold, bounded sink or page.

use std::cell::Cell;
use std::collections::BTreeMap;

use relate_core::Value;
use relate_front::parse_and_lower;
use relate_ir::Clause;

use super::classification::ClassSlots;
use super::ladder_facts::MatchClauseInputs;
use super::match_chain::open_match_consumer;
use super::match_clause::{charge_and_fold, run_match_operator_ladder};
use super::pattern_policies::RowFold;
use super::scope::Scope;
use super::test_support::{
    build, exec_cypher, profiled, profiled_metered, record_for, refusal, ring, ring_labelled,
    run_metered, try_exec_cypher, Built, HELD,
};
use crate::ctx::ExecCtx;
use crate::graph::Graph;
use crate::overlay::ExecGraph;
use crate::row::{Row, RowNames};

const PATHS: usize = 4_000;
const MIB: u64 = 1024 * 1024;

/// A hub (node 0) over `fan` followers, each with one follower of its own:
/// `*1..2` from the hub yields `2 * fan` path rows.
fn hub(fan: usize) -> Built {
    let labels = vec![&["N"][..]; 1 + 2 * fan];
    let mut rels = Vec::new();
    for c in 0..fan {
        rels.push((0, 1 + c, "E"));
        rels.push((1 + c, 1 + fan + c, "E"));
    }
    build(&labels, &rels)
}

/// The byte-peak comparison the flat-peak tests share — their 1.25x bound
/// and print live here. `scale` names the larger run (`"4N"`, `"10N"`). The
/// per-key ratio and the deliberately slackened unwind bound keep their own,
/// with their stated reasons.
fn assert_peak_flat(cypher: &str, label: &str, scale: &str, at_small: u64, at_large: u64) {
    eprintln!("{label}: peak at N = {at_small}, at {scale} = {at_large}");
    assert!(
        at_large as f64 <= at_small as f64 * 1.25,
        "{cypher}: peak {at_large} at {scale} vs {at_small} at N"
    );
}

fn assert_flat(aggregation: &str) {
    let cypher = format!("MATCH (h:N {{id: 0}})-[:E*1..2]->(e) RETURN {aggregation}");
    let small = hub(PATHS / 2);
    let large = hub(PATHS * 2);
    let (small_rows, at_n) = run_metered(&small.graph, &cypher);
    let (large_rows, at_4n) = run_metered(&large.graph, &cypher);
    assert!(!small_rows.is_empty() && !large_rows.is_empty(), "{cypher}");
    assert_peak_flat(&cypher, aggregation, "4N", at_n, at_4n);
}

#[test]
fn count_star_peak_is_independent_of_path_count() {
    assert_flat("count(*) AS c");
}

#[test]
fn count_distinct_peak_is_independent_of_path_count() {
    // The distinct endpoints grow with N, so the seen-set cannot be flat:
    // group every row onto one of a few endpoints instead.
    assert_flat("count(DISTINCT e.id % 7) AS c");
}

#[test]
fn sum_peak_is_independent_of_path_count() {
    assert_flat("sum(e.id) AS s");
}

#[test]
fn group_by_peak_is_independent_of_path_count() {
    assert_flat("e.id % 7 AS k, count(*) AS c");
}

/// The q15 shape: `count(DISTINCT end)` over 100,000 path rows under a
/// 16 MiB per-value expression limit answers exactly. The fold owns each
/// row it is offered, so the distinct operands it keeps are charged in full
/// (a caller-held clone used to share their payload and hide ~300 B/row).
#[test]
fn count_distinct_end_over_many_paths_fits_the_expression_limit() {
    let fan = 50_000;
    let mut built = hub(fan);
    built
        .graph
        .configure_expression_memory_limit(Some(16 * MIB));
    let rows = exec_cypher(
        &built.graph,
        "MATCH (h:N {id: 0})-[:E*1..2]->(e) RETURN count(DISTINCT e) AS c",
    )
    .rows;
    assert_eq!(rows[0][0], Value::Int(2 * fan as i64));
}

/// `UNWIND` feeding `count(*)` keeps no per-row state: 2,000,001 rows under
/// the same limit, with a peak that does not depend on the range size.
#[test]
fn unwind_count_star_is_independent_of_range_size() {
    let mut g = Graph::default();
    g.configure_expression_memory_limit(Some(16 * MIB));
    let (rows, small) = run_metered(&g, "UNWIND range(0, 20000) AS i RETURN count(*) AS c");
    assert_eq!(rows[0][0], Value::Int(20_001));
    let (rows, large) = run_metered(&g, "UNWIND range(0, 2000000) AS i RETURN count(*) AS c");
    assert_eq!(rows[0][0], Value::Int(2_000_001));
    eprintln!("unwind: peak at 20001 rows = {small}, at 2000001 = {large}");
    assert!(large as f64 <= small as f64 * 1.25 + 4096.0);
}

/// `count(DISTINCT s)` over N and 4N distinct strings: the retained charge
/// grows only by the seen-set's key bytes (the per-key cost at 4N stays
/// within 1.25x of the per-key cost at N); no operand is kept per key.
#[test]
fn count_distinct_retained_charge_is_the_seen_set_keys_only() {
    let g = Graph::default();
    let per_key = |n: u64| {
        let cypher = format!("UNWIND range(1, {n}) AS i RETURN count(DISTINCT toString(i)) AS c");
        let (rows, peak) = run_metered(&g, &cypher);
        assert_eq!(rows[0][0], Value::Int(n as i64));
        peak as f64 / n as f64
    };
    let (at_n, at_4n) = (per_key(5_000), per_key(20_000));
    eprintln!("count(DISTINCT): per key at N = {at_n}, at 4N = {at_4n}");
    assert!(at_4n <= at_n * 1.25, "per-key {at_4n} at 4N vs {at_n} at N");
}

/// PROFILE streams the stage run after a `MATCH` too: the peak workspace
/// charge under PROFILE stays independent of path count, as it is without
/// it, and the profiled answers are the plain answers. The held path
/// PROFILE used to run instead retained the clause's whole output — the
/// shape behind the observed 256 MB single-value refusal on a
/// 1.66M-row cross product (the stage run is the same stream, observed).
#[test]
fn profiled_stage_run_peak_is_independent_of_path_count() {
    let cypher = "MATCH (h:N {id: 0})-[:E*1..2]->(e) WITH * RETURN count(*) AS c";
    let small = hub(PATHS / 2);
    let large = hub(PATHS * 2);
    let (_, at_n) = profiled_metered(&small.graph, cypher);
    let (profiled_rows, at_4n) = profiled_metered(&large.graph, cypher);
    let plain_rows = exec_cypher(&large.graph, cypher).rows;
    assert_eq!(profiled_rows, plain_rows, "PROFILE changes no answers");
    assert_peak_flat(cypher, "profiled stage run", "4N", at_n, at_4n);
}

/// The complete DAG over `n` `:Person` nodes (`a -[:KNOWS]-> b` for every
/// `a < b`): `-[:KNOWS]-*` under `ALL` walks every trail of the
/// undirected clique — 14,425 path rows at five nodes.
fn clique(n: usize) -> Built {
    let labels = vec![&["Person"][..]; n];
    let rels: Vec<_> = (0..n)
        .flat_map(|a| (a + 1..n).map(move |b| (a, b, "KNOWS")))
        .collect();
    build(&labels, &rels)
}

const TRAILS: &str = "MATCH p3 = ALL (n1:Person)-[:KNOWS]-*(n2:Person)";

/// A `MATCH` feeding `UNWIND`/`FOR` streams its rows through the generator
/// into the follower instead of handing the generator a held vector: under
/// a 1 MiB per-value limit (a projecting `WITH` stage charges its bounded
/// batch of long paths, ~0.5 MiB here) the held form (a `SKIP 0` breaker between
/// the clauses) refuses, while every follower shape answers what the
/// unlimited held run answers — the aggregation fold, a second generator,
/// a `FILTER`, a `WITH` before the fold, an un-ordered page, a top-k
/// window, and a first-seen `DISTINCT`.
#[test]
fn a_match_streams_through_unwind_into_its_follower() {
    let mut built = clique(5);
    let held = |tail: &str| format!("{TRAILS} {HELD} {tail}");
    let cases = [
        ("FOR u4 IN [1] RETURN count(*) AS c", Some(14_425)),
        ("UNWIND [1] AS u RETURN count(*) AS c", Some(14_425)),
        ("FOR u4 IN [1, 2] RETURN count(*) AS c", Some(28_850)),
        (
            "UNWIND [1, 2] AS u UNWIND [3] AS v RETURN count(*) AS c",
            Some(28_850),
        ),
        ("FOR u IN [1] FILTER n1.id > 2 RETURN count(*) AS c", None),
        (
            "FOR u IN [1] WITH p3 RETURN sum(length(p3)) AS s, max(length(p3)) AS m",
            None,
        ),
        ("FOR u IN [1] RETURN n1.id AS x LIMIT 5", None),
        ("FOR u IN [1] RETURN n1.id AS x SKIP 3 LIMIT 4", None),
        (
            "FOR u IN [1] RETURN length(p3) AS l, n1.id AS x ORDER BY l DESC, x LIMIT 2",
            None,
        ),
        ("FOR u IN [1] RETURN DISTINCT n1.id AS x", None),
    ];
    let expected: Vec<_> = cases
        .iter()
        .map(|(tail, _)| exec_cypher(&built.graph, &held(tail)))
        .collect();
    built.graph.configure_expression_memory_limit(Some(MIB));
    assert!(
        refusal(try_exec_cypher(
            &built.graph,
            &held("FOR u4 IN [1] RETURN count(*) AS c")
        )),
        "the held form crosses the limit"
    );
    for ((tail, count), expected) in cases.iter().zip(expected) {
        let written = format!("{TRAILS} {tail}");
        let got = try_exec_cypher(&built.graph, &written)
            .unwrap_or_else(|err| panic!("{written}: the streamed form fits: {err}"));
        assert!(!expected.rows.is_empty(), "{written}: the fixture matches");
        assert_eq!(got.columns, expected.columns, "{written}");
        assert_eq!(got.rows, expected.rows, "{written}: rows and their order");
        if let Some(count) = count {
            assert_eq!(got.rows, vec![vec![Value::Int(*count)]], "{written}");
        }
    }
}

/// The `UNWIND` stage under PROFILE: the head `MATCH` reports the trails
/// it fed the run, the stage the rows it generated, and neither retains
/// anything — the generator's rows fold into the aggregation as they are
/// produced.
#[test]
fn profiled_unwind_stage_reports_its_rows_and_retains_nothing() {
    let built = clique(5);
    let cypher = format!("{TRAILS} UNWIND [1, 2] AS u RETURN count(*) AS c");
    let records = profiled(&built.graph, &cypher);
    let (head, stage) = (record_for(&records, 0), record_for(&records, 1));
    assert_eq!(head.rows, Some(14_425), "{cypher}: the head's trails");
    assert_eq!(stage.rows, Some(28_850), "{cypher}: the generated rows");
    assert_eq!(
        (head.memory_bytes, stage.memory_bytes),
        (0, 0),
        "{cypher}: nothing is held between the clauses"
    );
    assert_eq!(
        exec_cypher(&built.graph, &cypher).rows,
        vec![vec![Value::Int(28_850)]]
    );
}

/// `MATCH` → `UNWIND` → aggregation, and `MATCH` → `FOR` → an un-ordered
/// page, keep a workspace peak independent of the path count: the
/// generator's input is never collected.
#[test]
fn match_through_unwind_peak_is_independent_of_path_count() {
    for tail in [
        "UNWIND [1, 2] AS u RETURN count(*) AS c",
        "FOR u IN [1] WITH e, u RETURN sum(e.id + u) AS s",
        "FOR u IN [1] RETURN e.id AS id LIMIT 5",
    ] {
        let cypher = format!("MATCH (h:N {{id: 0}})-[:E*1..2]->(e) {tail}");
        let (small_rows, at_n) = run_metered(&hub(PATHS / 2).graph, &cypher);
        let (large_rows, at_4n) = run_metered(&hub(PATHS * 2).graph, &cypher);
        assert!(!small_rows.is_empty() && !large_rows.is_empty(), "{cypher}");
        assert_peak_flat(&cypher, tail, "4N", at_n, at_4n);
    }
}

/// The reported statement at its reported size: 3,653,196 trails of the
/// six-node clique through `FOR` into `count(*)`, under a 1 MiB per-value
/// limit the held form crosses by orders of magnitude. ~18 s in a debug
/// build, so it runs on request (`--ignored`); the five-node cases above
/// carry the same shapes in the default suite.
#[test]
#[ignore = "debug-build runtime ~18 s; run with --ignored"]
fn six_node_trails_through_for_count_exactly() {
    let mut built = clique(6);
    built.graph.configure_expression_memory_limit(Some(MIB));
    for cypher in [
        "MATCH ALL (n1:Person)-[:KNOWS]-*(n2:Person) FOR u4 IN [1] RETURN count(*) AS c",
        "MATCH p3 = ALL (n1:Person)-[:KNOWS]-*(n2:Person) FOR u4 IN [1] RETURN count(*) AS c",
    ] {
        let got = try_exec_cypher(&built.graph, cypher).expect("the streamed form fits");
        assert_eq!(got.rows, vec![vec![Value::Int(3_653_196)]], "{cypher}");
    }
}

/// The statement the ticket measured, in miniature: a cross product feeding
/// a per-pair `shortestPath`. A limit far below the cross product's retained
/// footprint refuses the held form and passes the chained one, with the
/// answer the unlimited run gives.
#[test]
fn the_cross_product_is_not_retained_against_the_limit() {
    let gate = "MATCH (p:P), (n) WHERE n <> p \
                MATCH path = shortestPath((p)-[*1..3]-(n)) \
                RETURN count(*) AS pairs, sum(length(path)) AS hops";
    let mut built = ring(200);
    let expected = exec_cypher(&built.graph, gate);
    let held = gate.replace("MATCH path", &format!("{HELD} MATCH path"));
    // 40 prompts x 199 nodes = 7,960 cross-product rows, ~1.2 MiB retained.
    built
        .graph
        .configure_expression_memory_limit(Some(512 * 1024));
    assert!(
        refusal(try_exec_cypher(&built.graph, &held)),
        "the held form crosses the limit"
    );
    let got = try_exec_cypher(&built.graph, gate).expect("the chained form fits");
    assert_eq!(got.rows, expected.rows);
    assert!(matches!(got.rows[0][0], Value::Int(pairs) if pairs > 0));
}

/// The `WITH` form of the same ticket measurement: a cross product, a
/// projection-only `WITH`, then the aggregate.
#[test]
fn a_with_after_the_cross_product_does_not_retain_it_either() {
    let mut built = ring(200);
    built
        .graph
        .configure_expression_memory_limit(Some(512 * 1024));
    let q = |barrier: &str| {
        format!("MATCH (p:P), (n) WHERE n <> p {barrier} WITH p, n RETURN count(*) AS c")
    };
    assert!(refusal(try_exec_cypher(&built.graph, &q(HELD))));
    let got = try_exec_cypher(&built.graph, &q("")).expect("the streamed form fits");
    assert_eq!(got.rows, vec![vec![Value::Int(40 * 199)]]);
}

/// What the second clause emits is still retained (and charged), as it is
/// without the chain: an emitting second clause refuses at the limit too.
#[test]
fn the_second_clauses_own_output_is_still_charged() {
    let mut built = ring(200);
    built
        .graph
        .configure_expression_memory_limit(Some(512 * 1024));
    let q = "MATCH (p:P), (n:N) MATCH (p)-[:E*1..2]->(m) RETURN p.id AS p, n.id AS n, m.id AS m";
    assert!(refusal(try_exec_cypher(&built.graph, q)));
}

/// `prompts` `:P` nodes then `others` `:N` nodes on one ring with a chord:
/// `MATCH (p:P), (n:N)` yields `prompts * others` rows while the first
/// pattern's own output (the prompts) stays the same size.
fn prompts_and_others(prompts: usize, others: usize) -> Built {
    ring_labelled(prompts + others, |i| i < prompts)
}

/// The workspace peak of the streamed run does not grow with the
/// intermediate row count (N and 10x N rows within 1.25x), while the held
/// run's peak does — so the check can tell the two apart.
#[test]
fn peak_workspace_is_independent_of_the_intermediate_row_count() {
    let query = |held: bool, with: bool| {
        format!(
            "MATCH (p:P), (n:N) {} {}MATCH (p)-[:E*1..2]->(m) \
             RETURN count(*) AS c, sum(m.id) AS s",
            if held { HELD } else { "" },
            if with { "WITH p, n " } else { "" },
        )
    };
    // 20 prompts x 150 others = 3,000 rows; x 1,500 others = 30,000 (10x).
    let (small, large) = (prompts_and_others(20, 150), prompts_and_others(20, 1_500));
    for with in [false, true] {
        let chained = query(false, with);
        let (small_rows, chained_n) = run_metered(&small.graph, &chained);
        let (large_rows, chained_10n) = run_metered(&large.graph, &chained);
        assert_eq!(small_rows[0][0], Value::Int(20 * 150 * 6));
        assert_eq!(large_rows[0][0], Value::Int(20 * 1_500 * 6));
        let (_, held_n) = run_metered(&small.graph, &query(true, with));
        let (_, held_10n) = run_metered(&large.graph, &query(true, with));
        eprintln!(
            "with={with}: chained peak {chained_n} -> {chained_10n}; held {held_n} -> {held_10n}"
        );
        assert_peak_flat(
            &chained,
            &format!("with={with} chained"),
            "10N",
            chained_n,
            chained_10n,
        );
        assert!(
            held_10n as f64 > held_n as f64 * 4.0,
            "the held peak grows with the rows: {held_10n} vs {held_n}"
        );
    }
}

/// A rung's finished container headed to a fold that buffers it onward is
/// charged against the limit before it is offered (the chain bounds it as
/// the held path did); the aggregation fold keeps its historical no-charge.
#[test]
fn a_finished_container_is_charged_only_when_the_fold_asks() {
    struct Count(Cell<u64>);
    impl RowFold for Count {
        fn offer(&self, _: &ExecGraph<'_>, _: Row) -> relate_core::Result<()> {
            self.0.set(self.0.get() + 1);
            Ok(())
        }
    }
    struct Charging(Count);
    impl RowFold for Charging {
        fn offer(&self, graph: &ExecGraph<'_>, row: Row) -> relate_core::Result<()> {
            self.0.offer(graph, row)
        }
        fn offer_container(
            &self,
            graph: &ExecGraph<'_>,
            rows: Vec<Row>,
        ) -> relate_core::Result<()> {
            charge_and_fold(self, graph, rows)
        }
    }

    let mut built = ring(400);
    built
        .graph
        .configure_expression_memory_limit(Some(8 * 1024));
    let query = parse_and_lower("MATCH (n:N) WHERE n.id > 3 RETURN count(*) AS c").unwrap();
    let plan = relate_planner::plan(query, &mut |_| false).unwrap();
    let clauses = &plan.parts[0].clauses;
    let Clause::Match {
        match_mode,
        patterns,
        where_clause,
        ..
    } = &clauses[0]
    else {
        panic!("first clause is a MATCH");
    };
    let view = ExecGraph::read(&built.graph);
    let params = BTreeMap::new();
    let run = |fold: &dyn RowFold| {
        run_match_operator_ladder(
            ExecCtx::new(&view, &params),
            vec![Row::new()],
            MatchClauseInputs {
                optional: false,
                match_mode: *match_mode,
                patterns,
                where_clause: where_clause.as_ref(),
            },
            None,
            None,
            &clauses[1..],
            Some(fold),
            None,
            None,
        )
        .map(|_| ())
    };
    let free = Count(Cell::new(0));
    run(&free).expect("an aggregation-style fold is not charged");
    // 320 `:N` nodes, minus ids 1..=3 which the filter drops.
    assert_eq!(free.0.get(), 317);
    let charging = Charging(Count(Cell::new(0)));
    assert!(refusal(run(&charging)));
    assert_eq!(charging.0 .0.get(), 0, "refused before any row landed");
}

/// A bounded sink's classification claim must not starve a later `MATCH`'s
/// aggregation fold: per-clause `ClassSlots` keep a preceding `DISTINCT` page
/// from claiming the later `MATCH`'s classification slot, so the later `MATCH`
/// still folds directly into its aggregation and the small cap answers here.
#[test]
fn a_bounded_sink_leaves_a_later_match_its_aggregation_fold() {
    for query in [
        // the fold directly after the later `MATCH`
        "MATCH (a:P) WITH DISTINCT a.id AS k \
         MATCH (b:N)-[:E*1..2]->(c) RETURN count(*) AS c",
        // the fold at the end of the later `MATCH`'s stage run (a mapping
        // `WITH` between them)
        "MATCH (a:P) WITH DISTINCT a.id AS k \
         MATCH (b:N)-[:E*1..2]->(c) WITH c.id AS x RETURN count(*) AS c",
    ] {
        let mut g = ring(400);
        g.graph.configure_expression_memory_limit(Some(32 * 1024));
        let folded = exec_cypher(&g.graph, query);
        let uncapped = exec_cypher(&ring(400).graph, query);
        assert_eq!(folded.rows, uncapped.rows, "{query}");
    }
}

/// Whether offering a rung's finished container (300 rows of a 1 KiB
/// string) to the sink `query`'s follower opens is refused under a 64 KiB
/// cap — the container is held whole while the sink folds it, so the cap
/// must see it.
fn rung_container_refused(query: &str) -> bool {
    let mut built = ring(40);
    built
        .graph
        .configure_expression_memory_limit(Some(64 * 1024));
    let query = parse_and_lower(query).unwrap();
    let plan = relate_planner::plan(query, &mut |_| false).unwrap();
    let clauses = &plan.parts[0].clauses;
    let view = ExecGraph::read(&built.graph);
    let params = BTreeMap::new();
    let slots = ClassSlots::for_part(clauses.len());
    let consumer = open_match_consumer(
        ExecCtx::new(&view, &params),
        clauses,
        &slots,
        0,
        Scope::None,
        super::aggregate::EmptyKeylessAgg::Identity,
        None,
    )
    .unwrap()
    .expect("the follower opens a sink");
    let names = RowNames::new(&["n".to_string()]);
    let pad = "p".repeat(1024);
    let rows: Vec<Row> = (0..300)
        .map(|i| Row::from_names(&names, vec![Value::String(format!("{i}{pad}").into())]))
        .collect();
    refusal(consumer.as_fold().offer_container(&view, rows))
}

/// A rung's finished container headed to the bounded sink is charged before
/// it is folded, as a stage's is: the container is retained whole while the
/// sink consumes it, so a cap that fits the sink's own bounded state but not
/// the container refuses before a row lands. Without the sink's own
/// `offer_container` the default folds the container row by row uncharged —
/// the exact shape these bounded forms exist to refuse. (The projection keys
/// the rows by `n.id` — small integers; `size(n)` no longer plans, live and
/// the engine both refusing a node argument to `size()` at compile time —
/// so the seen-set fits while the incoming container does not.)
#[test]
fn a_rung_container_headed_to_the_bounded_sink_is_charged() {
    assert!(rung_container_refused(
        "MATCH (n:N) RETURN DISTINCT n.id AS k"
    ));
}

/// The count-only sink of a provably empty page still holds whatever a rung
/// hands it while it counts: the container is charged first, so `LIMIT 0`
/// cannot absorb a whole rung container uncharged.
#[test]
fn the_count_only_sink_charges_a_rung_container() {
    assert!(rung_container_refused(
        "MATCH (n:N) RETURN DISTINCT n AS k LIMIT 0"
    ));
}

/// A directed complete graph of `n` `:Person` nodes connected by `:KNOWS`
/// edges: `n = 8` has millions of simple trails, so any query that tries to
/// materialize `ALL (n1:Person)-[:KNOWS]-*(n2:Person)` blows the expression
/// memory cap and hangs; streaming early-halt answers in milliseconds.
fn complete_knows_graph(n: usize) -> Built {
    let labels = vec![&["Person"][..]; n];
    let mut rels = Vec::with_capacity(n * (n - 1));
    for i in 0..n {
        for j in 0..n {
            if i != j {
                rels.push((i, j, "KNOWS"));
            }
        }
    }
    build(&labels, &rels)
}

#[test]
fn renaming_with_limit_keeps_peak_memory_flat_across_4n() {
    let small = hub(PATHS / 2);
    let large = hub(PATHS * 2);
    for (label, query) in [
        (
            "with-rename-limit",
            "MATCH (h:N {id: 0})-[:E*1..2]->(e) WITH e AS x RETURN x.id LIMIT 5",
        ),
        (
            "with-expr-skip-limit",
            "MATCH (h:N {id: 0})-[:E*1..2]->(e) WITH e.id + 10 AS y RETURN y SKIP 2 LIMIT 5",
        ),
        (
            "chained-with-limit",
            "MATCH (h:N {id: 0})-[:E*1..2]->(e) WITH e AS x WITH x.id AS y RETURN y LIMIT 5",
        ),
        (
            "with-where-limit",
            "MATCH (h:N {id: 0})-[:E*1..2]->(e) WITH e.id AS k WHERE k > 10 RETURN k LIMIT 5",
        ),
    ] {
        let (small_rows, at_n) = run_metered(&small.graph, query);
        let (large_rows, at_4n) = run_metered(&large.graph, query);
        assert_eq!(small_rows.len(), 5, "{query}");
        assert_eq!(large_rows.len(), 5, "{query}");
        assert_peak_flat(query, label, "4N", at_n, at_4n);
    }
}

#[test]
fn cyclic_all_selector_with_rename_and_limit_streams_under_tight_cap() {
    let mut built = complete_knows_graph(8);
    built
        .graph
        .configure_expression_memory_limit(Some(256 * 1024));

    for query in [
        "MATCH p = ALL (n1:Person)-[:KNOWS]-*(n2:Person) WITH n1 AS x RETURN x.id LIMIT 5",
        "MATCH p = ALL (n1:Person)-[:KNOWS]-*(n2:Person) WITH n1 AS x RETURN x.id SKIP 2 LIMIT 5",
        "MATCH p = ALL (n1:Person)-[:KNOWS]-*(n2:Person) WITH n1.id + 10 AS y RETURN y LIMIT 5",
        "MATCH p = ALL (n1:Person)-[:KNOWS]-*(n2:Person) WITH n1 AS x WITH x.id AS y RETURN y LIMIT 5",
        "MATCH p = ALL (n1:Person)-[:KNOWS]-*(n2:Person) WITH n2 AS x WHERE x.id >= 2 RETURN x.id LIMIT 5",
        "MATCH (n1:Person)-[:KNOWS]-*(n2:Person) WITH n1 AS x RETURN x.id LIMIT 5",
        "MATCH (n1:Person) MATCH (n1)-[:KNOWS]-*(n2:Person) RETURN n2.id LIMIT 5",
        "OPTIONAL MATCH (n1:Person)-[:KNOWS]-*(n2:Person) WITH n1 AS x RETURN x.id LIMIT 5",
    ] {
        let res = try_exec_cypher(&built.graph, query)
            .unwrap_or_else(|e| panic!("{query}: expected streaming halt under 256 KiB cap, got {e}"));
        assert_eq!(res.rows.len(), 5, "{query}");
    }
    let zero = try_exec_cypher(
        &built.graph,
        "MATCH p = ALL (n1:Person)-[:KNOWS]-*(n2:Person) WITH n1 AS x RETURN x.id LIMIT 0",
    )
    .expect("LIMIT 0 short-circuits under tight cap");
    assert!(zero.rows.is_empty());
}
