//! The streamed clause run (`match_chain`): a `MATCH` pushes its rows into
//! the stages after it — plain `MATCH` clauses, projection-only `WITH`
//! clauses and `UNWIND` — in bounded batches instead of handing over a
//! retained vector. Every statement runs three ways — as written (chained),
//! with a `SKIP 0` projection between the first two clauses (a breaker the chain
//! never covers, so the first boundary takes the held path), and on the
//! walker only — and the answers must agree. The peak/charge/refusal tests
//! live in `match_memory_tests.rs`.

use std::collections::BTreeMap;

use relate_core::Value;
use relate_front::parse_and_lower;
use relate_ir::Clause;

use super::ladder_facts::MatchClauseInputs;
use super::match_chain::CHAIN_BATCH;
use super::match_clause::run_match_operator_ladder;
use super::scope::Scope;
use super::test_support::{
    assert_agrees_with_held, error_of, exec_cypher, profiled, record_for, refusal, ring, same_rows,
    try_exec_cypher, HELD,
};
use crate::ctx::ExecCtx;
use crate::overlay::ExecGraph;
use crate::row::{Row, RowNames};

/// The statement as written (chained) and with a barrier between its first
/// two clauses (held).
fn chained_and_held(first: &str, second: &str, rest: &str) -> (String, String) {
    (
        format!("{first} {second} {rest}"),
        format!("{first} {HELD} {second} {rest}"),
    )
}

/// `first` and `second` are the two `MATCH` clauses, `rest` what follows.
/// Chained as written, held with a barrier between them, and walked, with
/// the shared fixture-matches guard (the ring always matches).
fn assert_agrees(first: &str, second: &str, rest: &str) {
    let (chained, held) = chained_and_held(first, second, rest);
    assert_agrees_with_held(|| ring(40).graph, "chained", &chained, &held);
}

/// The same three-way agreement for a result whose row order is part of
/// what a consumer sees: the chain keeps the held path's order exactly.
fn assert_same_order(first: &str, second: &str, rest: &str) {
    let (chained, held) = chained_and_held(first, second, rest);
    let built = ring(40);
    let expected = exec_cypher(&built.graph, &held);
    assert!(!expected.rows.is_empty(), "{chained}: the fixture matches");
    let got = exec_cypher(&built.graph, &chained);
    assert_eq!(got.columns, expected.columns, "{chained}");
    assert_eq!(got.rows, expected.rows, "{chained}: row order");
}

const CROSS: &str = "MATCH (p:P), (n:N) WHERE n.id <> p.id";

#[test]
fn counts_over_a_cross_product_then_a_variable_length_match() {
    assert_agrees(
        CROSS,
        "MATCH (p)-[:E*1..2]->(m)",
        "RETURN count(*) AS c, count(DISTINCT m) AS d",
    );
}

#[test]
fn shortest_path_per_pair_after_a_cross_product() {
    assert_agrees(
        CROSS,
        "MATCH path = shortestPath((p)-[*1..3]-(n))",
        "RETURN count(*) AS pairs, sum(length(path)) AS hops",
    );
}

#[test]
fn group_keys_over_the_second_match() {
    assert_agrees(
        CROSS,
        "MATCH (p)-[:E*1..2]->(m)",
        "RETURN p.id AS p, count(*) AS c",
    );
}

#[test]
fn a_non_aggregating_projection_after_the_second_match() {
    assert_agrees(
        CROSS,
        "MATCH (p)-[:E*1..2]->(m)",
        "RETURN p.id AS p, n.id AS n, m.id AS m",
    );
}

#[test]
fn a_with_between_the_second_match_and_the_aggregate() {
    assert_agrees(
        CROSS,
        "MATCH (p)-[:E*1..2]->(m)",
        "WITH p, m RETURN count(*) AS c",
    );
}

#[test]
fn bindings_survive_for_later_clauses() {
    assert_agrees(
        "MATCH (a:P)",
        "MATCH (a)-[:E*1..2]->(b)",
        "MATCH (b)-[:E*1..2]->(c) RETURN count(*) AS c, count(DISTINCT c) AS d",
    );
}

#[test]
fn a_where_on_the_second_match() {
    assert_agrees(
        CROSS,
        "MATCH (p)-[:E*1..3]->(m) WHERE m.id > n.id",
        "RETURN count(*) AS c, sum(m.id) AS s",
    );
}

/// A projection-only `WITH` is a stage: it maps each row and streams.
#[test]
fn a_projection_only_with_streams_into_the_aggregate() {
    assert_agrees(CROSS, "WITH p, n", "RETURN count(*) AS c");
    assert_agrees(
        CROSS,
        "WITH p.id AS pid, n.id AS nid",
        "RETURN sum(pid * nid) AS s, count(DISTINCT nid) AS d",
    );
}

#[test]
fn a_with_filter_streams() {
    assert_agrees(
        CROSS,
        "WITH p, n WHERE p.id < n.id",
        "RETURN count(*) AS c, sum(n.id) AS s",
    );
}

#[test]
fn stages_alternate_between_matches_and_withs() {
    assert_agrees(
        CROSS,
        "WITH p, n WHERE p.id < n.id MATCH (p)-[:E*1..2]->(m) WITH p AS p, n AS n, m AS m",
        "MATCH (m)-[:E*1..2]->(z) RETURN count(*) AS c, sum(z.id) AS s",
    );
}

/// PROFILE observes a long run of stages — alternating `MATCH` and `WITH`
/// transforms, and three `MATCH` stages in a row — without the counter
/// arithmetic breaking: every clause of the statement carries a record,
/// the head `MATCH`'s from the dispatcher's tick and each consumed
/// stage's its own, and the immediate-downstream subtraction stays inside
/// the checked deltas. (A summed tail over-subtracts and panics in the
/// release build; a three-plus-stage PROFILEd run is its only witness.)
#[test]
fn profiled_long_runs_record_every_clause() {
    for (label, statement, expected_clauses) in [
        (
            "alternating",
            format!(
                "{CROSS} MATCH (p)-[:E*1..2]->(m) \
                 WITH p AS p, n AS n, m AS m MATCH (m)-[:E*1..2]->(z) \
                 RETURN count(*) AS c, sum(z.id) AS s"
            ),
            5,
        ),
        (
            "three matches",
            "MATCH (a:P) MATCH (a)-[:E*1..2]->(b) MATCH (b)-[:E*1..2]->(c) \
             RETURN count(*) AS c, count(DISTINCT c) AS d"
                .to_string(),
            4,
        ),
    ] {
        let records = profiled(&ring(40).graph, &statement);
        let mut covered: Vec<usize> = records.iter().map(|record| record.clause).collect();
        covered.sort_unstable();
        assert_eq!(
            covered,
            (0..expected_clauses).collect::<Vec<_>>(),
            "{label} ({statement}): every clause carries a record, {n} records",
            n = records.len()
        );
    }
}

/// A run ending in a collector reports the terminal stage's retention:
/// the rows it emitted and the bytes its collector holds until the
/// barrier consumes them — the one stage whose output is retained, so
/// the one consumed record with `memory_bytes > 0`. Every other stage
/// and the head clause report zero: their in-flight state is a bounded
/// batch.
#[test]
fn profiled_rows_terminal_reports_its_retained_bytes() {
    let records = profiled(
        &ring(40).graph,
        "MATCH (a:P) MATCH (a)-[:E*1..2]->(b) RETURN b.id AS id",
    );
    let terminal = record_for(&records, 1);
    assert!(
        terminal.rows.is_some_and(|rows| rows > 0) && terminal.memory_bytes > 0,
        "the terminal stage emits and retains: rows {:?}, bytes {}",
        terminal.rows,
        terminal.memory_bytes
    );
    assert_eq!(
        record_for(&records, 0).memory_bytes,
        0,
        "the head clause holds nothing"
    );
}

#[test]
fn three_matches_in_a_row() {
    assert_agrees(
        "MATCH (a:P)",
        "MATCH (a)-[:E*1..2]->(b) MATCH (b)-[:E*1..2]->(c)",
        "RETURN count(*) AS c, count(DISTINCT c) AS d",
    );
}

/// The breakers — `DISTINCT`, `ORDER BY`, `SKIP`/`LIMIT`, aggregation —
/// keep the barrier and their answers.
#[test]
fn breaking_withs_keep_their_answers() {
    for second in [
        "WITH DISTINCT p, n",
        "WITH p, n ORDER BY n.id, p.id SKIP 3 LIMIT 40",
        "WITH p, n ORDER BY n.id, p.id LIMIT 40",
        "WITH p, count(*) AS n",
    ] {
        assert_agrees(CROSS, second, "RETURN count(*) AS c, sum(p.id) AS s");
    }
}

/// A lone `WITH` ahead of a non-aggregating clause stays on the sink
/// projection, and the rows come out in the held path's order.
#[test]
fn a_trailing_with_keeps_the_sink_projection_and_the_order() {
    assert_same_order(CROSS, "WITH p, n", "RETURN p.id AS p, n.id AS n");
    assert_same_order(
        CROSS,
        "WITH p, n",
        "WITH p.id AS p, n.id AS n RETURN p + n AS s",
    );
}

/// Cypher scopes relationship uniqueness to one clause: the second `MATCH`
/// may walk the very relationships the first one bound.
#[test]
fn a_relationship_may_be_reused_across_the_two_clauses() {
    assert_agrees(
        "MATCH (a:P)-[r:E*1..2]->(b)",
        "MATCH (a)-[s:E*1..2]->(c)",
        "RETURN count(*) AS c",
    );
}

#[test]
fn row_order_matches_the_held_path() {
    assert_same_order(
        CROSS,
        "MATCH (p)-[:E*1..2]->(m)",
        "RETURN p.id AS p, n.id AS n, m.id AS m",
    );
}

/// More first-clause rows than one batch: the batches are consecutive
/// slices, so counts, groups and the row order are the held path's.
#[test]
fn more_rows_than_one_batch() {
    let built = ring(120);
    let first = "MATCH (a:P), (b:N)";
    let rows = exec_cypher(&built.graph, &format!("{first} RETURN count(*) AS c")).rows;
    let Value::Int(produced) = rows[0][0] else {
        panic!("count is an integer");
    };
    assert!(produced as usize > 3 * CHAIN_BATCH, "{produced} rows");
    let tail = "MATCH (a)-[:E*1..2]->(m) RETURN a.id AS a, b.id AS b, m.id AS m";
    let chained = exec_cypher(&built.graph, &format!("{first} {tail}"));
    let held = exec_cypher(&built.graph, &format!("{first} {HELD} {tail}"));
    assert_eq!(chained.rows, held.rows);
    let agg = "MATCH (a)-[:E*1..2]->(m) RETURN a.id % 3 AS k, count(*) AS c";
    let chained = exec_cypher(&built.graph, &format!("{first} {agg}"));
    let held = exec_cypher(&built.graph, &format!("{first} {HELD} {agg}"));
    assert!(same_rows(&chained, &held));
}

#[test]
fn an_empty_first_match_yields_nothing_and_the_keyless_group() {
    let built = ring(20);
    let r = exec_cypher(
        &built.graph,
        "MATCH (a:Nope) MATCH (a)-[:E*1..2]->(c) RETURN count(*) AS c",
    );
    assert_eq!(r.rows, vec![vec![Value::Int(0)]]);
    let r = exec_cypher(
        &built.graph,
        "MATCH (a:Nope) MATCH (a)-[:E*1..2]->(c) RETURN c.id AS c",
    );
    assert!(r.rows.is_empty());
}

/// The shapes the chain declines keep the held path and its answers.
#[test]
fn declined_second_clauses_keep_their_answers() {
    for (second, rest) in [
        // an OPTIONAL second clause keeps its null-bound rows
        (
            "OPTIONAL MATCH (p)-[:NOPE*1..2]->(m)",
            "RETURN count(*) AS c",
        ),
        // a one-hop aggregate fold answers the pair in one pass
        ("MATCH (p)-[:E]->(m)", "RETURN count(*) AS c"),
    ] {
        assert_agrees(CROSS, second, rest);
    }
}

/// A limit cap stops the second clause's walk: the pair keeps the held
/// path, and the capped answer has the held path's row count.
#[test]
fn a_limit_on_the_second_match_keeps_its_row_count() {
    let built = ring(40);
    let second = "MATCH (p)-[:E*1..2]->(m) RETURN m.id AS m LIMIT 5";
    let chained = exec_cypher(&built.graph, &format!("{CROSS} {second}"));
    let held = exec_cypher(&built.graph, &format!("{CROSS} {HELD} {second}"));
    assert_eq!(chained.rows.len(), 5);
    assert_eq!(chained.rows.len(), held.rows.len());
}

/// An error in the second clause surfaces exactly as it does when the first
/// clause's rows are held.
#[test]
fn an_error_in_the_second_match_surfaces() {
    let built = ring(20);
    let second = "MATCH (a)-[:E*1..2]->(c) WHERE 1 / (c.id - c.id) = 0 RETURN count(*) AS c";
    let chained = try_exec_cypher(&built.graph, &format!("MATCH (a:P) {second}"));
    let held = try_exec_cypher(&built.graph, &format!("MATCH (a:P) {HELD} {second}"));
    assert_eq!(error_of(chained), error_of(held));
}

/// An empty eager page after an `UNWIND` stage — `RETURN … LIMIT 0`, or
/// `WITH … LIMIT 0` before a downstream aggregation — lands the run in the
/// count-only sink: every generated row is still produced (the page never
/// reports full, so a row's error raises), none is retained, and the
/// barrier adopts the empty landing as its page, so the `WITH` still runs
/// and hands its downstream `count(*)` zero rows.
#[test]
fn an_empty_page_after_an_unwind_stage_counts_without_keeping() {
    use super::classification::ClassSlots;
    use super::match_chain::{open_match_consumer, LandingKind, MatchConsumer};
    use super::project::RowSource;

    let built = ring(10);
    for (query, rows) in [
        ("MATCH (n:N) UNWIND [1, 2] AS u RETURN u LIMIT 0", 0),
        (
            "MATCH (n:N) UNWIND [1, 2] AS u WITH u LIMIT 0 RETURN count(*) AS c",
            1,
        ),
    ] {
        let lowered = parse_and_lower(query).unwrap();
        let plan = relate_planner::plan(lowered, &mut |_| false).unwrap();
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
        .expect("the UNWIND stage streams");
        assert!(matches!(consumer, MatchConsumer::Chain(_)), "{query}");
        let names = RowNames::new(&["n".to_string()]);
        for i in 0..3 {
            let row = Row::from_names(&names, vec![Value::Int(i)]);
            consumer.as_fold().offer(&view, row).unwrap();
            assert!(!consumer.as_fold().page_full(), "{query}: never full");
        }
        let (_, landing) = consumer.finish(&view).unwrap();
        assert_eq!((landing.offered, landing.consumed), (3, 1), "{query}");
        assert!(
            matches!(
                landing.kind,
                LandingKind::Rows {
                    ref rows,
                    source: RowSource::SinkLanded(_),
                } if rows.is_empty()
            ),
            "{query}: the count-only landing"
        );
        assert_eq!(exec_cypher(&built.graph, query).rows.len(), rows, "{query}");
    }
}

/// A cancelled statement stops a stage at its next batch: the per-batch
/// check (beside the operator ladder's own per-row ticks) surfaces the
/// cancellation instead of running the batch.
#[test]
fn a_cancelled_statement_stops_at_the_next_batch() {
    use relate_core::CancelToken;

    use super::classification::ClassSlots;
    use super::match_chain::open_match_chain;
    use super::pattern_policies::RowFold;

    let built = ring(40);
    let query = parse_and_lower(
        "MATCH (a:P) MATCH (a)-[:E*1..2]->(m) RETURN count(*) AS c, sum(m.id) AS s",
    )
    .unwrap();
    let plan = relate_planner::plan(query, &mut |_| false).unwrap();
    let clauses = &plan.parts[0].clauses;
    let token = CancelToken::new();
    let view = ExecGraph::read(&built.graph).with_cancel(Some(&token));
    let params = BTreeMap::new();
    let slots = ClassSlots::for_part(clauses.len());
    let chain = open_match_chain(
        ExecCtx::new(&view, &params),
        clauses,
        &slots,
        0,
        Scope::None,
        super::aggregate::EmptyKeylessAgg::Identity,
        None,
    )
    .unwrap()
    .expect("the second MATCH streams");
    for _ in 0..CHAIN_BATCH - 1 {
        chain.offer(&view, Row::new()).unwrap();
    }
    token.cancel();
    let error = chain.offer(&view, Row::new()).unwrap_err();
    assert!(error.to_string().contains("query cancelled"), "{error}");
}

/// Streaming `OPTIONAL MATCH` into aggregation: differential parity (including
/// rows whose `OPTIONAL MATCH` matches are all rejected by `WHERE b.x > 0`
/// and rows with zero edges) and O(1) memory under a tight expression budget.
#[test]
fn optional_match_streams_into_aggregation_with_parity_and_bounded_memory() {
    use super::test_support::{walk_only, Builder};

    // Build a graph where 300 `:A` nodes fan out into 50 `:B` nodes each
    // (some with `b.x > 0`, some with `b.x <= 0`, plus 20 unmatched `:A` nodes
    // and 20 `:A` nodes whose only `:B` neighbors have `b.x <= 0`).
    let build_graph = || {
        let b = Builder::new();
        let b_pos: Vec<_> = (1..=50)
            .map(|i| b.prop_node(&format!("bp{i}"), &["B"], &[("x", Value::Int(i))]))
            .collect();
        let b_neg = b.prop_node("bn0", &["B"], &[("x", Value::Int(-5))]);
        for i in 0..300 {
            let a = b.prop_node(&format!("a{i}"), &["A"], &[("id", Value::Int(i))]);
            for &bn in &b_pos {
                b.rel(a, bn, "R", &[]);
            }
            b.rel(a, b_neg, "R", &[]);
        }
        // 20 :A nodes with only negative-x :B neighbors (WHERE filters all -> 1 null row each)
        for i in 300..320 {
            let a = b.prop_node(&format!("a{i}"), &["A"], &[("id", Value::Int(i))]);
            b.rel(a, b_neg, "R", &[]);
        }
        // 20 :A nodes with no :R edges at all (1 null row each)
        for i in 320..340 {
            b.prop_node(&format!("a{i}"), &["A"], &[("id", Value::Int(i))]);
        }
        b.done()
    };

    let q = "MATCH (a:A) OPTIONAL MATCH (a)-[:R]->(b:B) WHERE b.x > 0 RETURN count(*) AS c, sum(b.x) AS s";
    let held = "MATCH (a:A) OPTIONAL MATCH (a)-[:R]->(b:B) WHERE b.x > 0 WITH *, 0 AS held SKIP 0 RETURN count(*) AS c, sum(b.x) AS s";

    // 1. Differential parity against walker and exact expected values:
    //    300 * 50 matched rows + 20 filtered-out null rows + 20 edgeless null rows = 15,040 rows
    //    sum(b.x) = 300 * (50 * 51 / 2) = 382,500.
    let mut g = build_graph();
    let g_walk = walk_only(build_graph());
    let got = exec_cypher(&g, q);
    let walker = exec_cypher(&g_walk, q);
    assert!(
        same_rows(&got, &walker),
        "streamed OPTIONAL MATCH vs walker"
    );
    assert_eq!(
        got.rows,
        vec![vec![Value::Int(15_040), Value::Int(382_500)]]
    );

    // Also verify head OPTIONAL MATCH with no matches streams its null row.
    let head_opt = "OPTIONAL MATCH (z:NoSuchLabel) RETURN count(*) AS c, count(z) AS non_null";
    assert!(same_rows(
        &exec_cypher(&g, head_opt),
        &exec_cypher(&g_walk, head_opt)
    ));
    assert_eq!(
        exec_cypher(&g, head_opt).rows,
        vec![vec![Value::Int(1), Value::Int(0)]]
    );

    // 2. Tight expression memory budget: 15,040 retained rows easily exceed 512 KiB
    //    on the held path, while the streamed OPTIONAL MATCH folds in O(1) memory.
    g.configure_expression_memory_limit(Some(512 * 1024));
    assert!(
        refusal(try_exec_cypher(&g, held)),
        "the held OPTIONAL MATCH form must cross the 512 KiB expression cap"
    );
    let streamed = try_exec_cypher(&g, q).expect("streamed OPTIONAL MATCH must fit under 512 KiB");
    assert_eq!(streamed.rows, got.rows);
}

#[test]
fn multi_batch_match_chain_reuses_stage_cache_and_matches_held() {
    use super::match_stage_cache::MatchStageCache;
    use super::one_path::PathFilters;
    use super::test_support::Builder;

    let n_a = 3 * CHAIN_BATCH + 40;
    let b = Builder::new();
    let mut a_ids = Vec::with_capacity(n_a);
    let mut b_ids = Vec::with_capacity(2);
    for j in 0..2 {
        b_ids.push(b.prop_node(&format!("b{j}"), &["B"], &[("id", Value::Int(j as i64))]));
    }
    for i in 0..n_a {
        let a = b.prop_node(&format!("a{i}"), &["A"], &[("id", Value::Int(i as i64))]);
        a_ids.push(a);
        for &bn in &b_ids {
            b.rel(a, bn, "R", &[]);
        }
    }
    let g = b.done();

    // 1. End-to-end multi-batch streaming parity against held execution.
    let streamed_q = "MATCH (a:A) MATCH (a)-[:R]->(b:B) RETURN count(b) AS c";
    let held_q = "MATCH (a:A) WITH a ORDER BY id(a) MATCH (a)-[:R]->(b:B) RETURN count(b) AS c";
    let streamed = exec_cypher(&g, streamed_q);
    let held = exec_cypher(&g, held_q);
    assert_eq!(streamed.rows, held.rows);
    assert_eq!(streamed.rows, vec![vec![Value::Int((n_a * 2) as i64)]]);

    // 2. Direct MatchStageCache persistence across >3 streaming batches:
    //    WalkPlans inside ResolvedPatterns stays alive across batches, recording
    //    1 start-plan miss and (n_a - 1) hits across all batches.
    let query = parse_and_lower("MATCH (b:B)<-[:R]-(a:A) RETURN b").unwrap();
    let plan = relate_planner::plan(query, &mut |_| false).unwrap();
    let clauses = &plan.parts[0].clauses;
    let Clause::Match {
        match_mode,
        patterns,
        where_clause,
        ..
    } = &clauses[0]
    else {
        panic!("expected MATCH");
    };
    let view = ExecGraph::read(&g);
    let params = BTreeMap::new();
    let ctx = ExecCtx::new(&view, &params);
    let cache = MatchStageCache::new(&view, patterns, *match_mode, where_clause.as_ref());

    let mut all_entering: Vec<Row> = a_ids
        .iter()
        .map(|&id| {
            let mut r = Row::new();
            r.insert("a".to_string(), Value::from_node(view.node(id).unwrap()));
            r
        })
        .collect();
    Row::share_schemas(&mut all_entering);

    let mut total_matched = 0usize;
    for chunk in all_entering.chunks(CHAIN_BATCH) {
        let run = run_match_operator_ladder(
            ctx,
            chunk.to_vec(),
            MatchClauseInputs {
                optional: false,
                match_mode: *match_mode,
                patterns,
                where_clause: where_clause.as_ref(),
            },
            None,
            None,
            &clauses[1..],
            None,
            None,
            Some(&cache),
        )
        .unwrap();
        total_matched += run.rows.len();
    }
    assert_eq!(total_matched, n_a * 2);

    let (_, filters) = cache.resolved.iter().next().expect("one pattern");
    let PathFilters::Classic { plans, .. } = filters else {
        panic!("expected Classic PathFilters");
    };
    let (hits, misses) = plans.start_cache_stats();
    assert_eq!(
        misses, 1,
        "start plan should compute once across all batches"
    );
    assert_eq!(
        hits,
        (n_a - 1) as u64,
        "every subsequent row across all batches should hit the cached StartPlan"
    );
}

/// REL8-842: Two consecutive aggregating `MATCH` clauses in one query part
/// each get their own classification slot, so the second `MATCH` also streams
/// into `MatchFold` under a tight expression memory cap.
#[test]
fn consecutive_aggregating_matches_both_stream() {
    let query = "MATCH (a:P) WITH a.id % 3 AS k, count(*) AS c \
                 MATCH (b:P), (d:P) WHERE b.id % 3 = k \
                 RETURN k, sum(c) AS total ORDER BY k";
    let mut g = ring(400);
    g.graph.configure_expression_memory_limit(Some(64 * 1024));
    let folded = exec_cypher(&g.graph, query);
    let held = exec_cypher(&ring(400).graph, query);
    assert_eq!(folded.rows, held.rows);
    assert_eq!(folded.rows.len(), 3);
}

#[test]
fn renaming_with_before_limit_matches_held_across_barriers_and_filters() {
    let built = ring(20);
    let g = &built.graph;

    // 1. Order-sensitive barriers (ORDER BY / DISTINCT / aggregation) must never
    //    apply a premature raw MATCH cap.
    for (streamed, held) in [
        (
            "MATCH (a:N)-[:E]->(b:N) WITH a AS x RETURN x.id AS id, count(*) AS c ORDER BY id",
            "MATCH (a:N)-[:E]->(b:N) WITH a ORDER BY id(a) WITH a AS x RETURN x.id AS id, count(*) AS c ORDER BY id",
        ),
        (
            "MATCH (a:N)-[:E*1..2]->(b:N) WITH DISTINCT a.id % 4 AS k RETURN k ORDER BY k LIMIT 3",
            "MATCH (a:N)-[:E*1..2]->(b:N) WITH a ORDER BY id(a) WITH DISTINCT a.id % 4 AS k RETURN k ORDER BY k LIMIT 3",
        ),
        (
            "MATCH (a:N)-[:E]->(b:N) WITH a AS x ORDER BY x.id DESC RETURN x.id AS id LIMIT 5",
            "MATCH (a:N)-[:E]->(b:N) WITH a ORDER BY id(a) WITH a AS x ORDER BY x.id DESC RETURN x.id AS id LIMIT 5",
        ),
        (
            "MATCH (a:N)-[:E]->(b:N) WITH a.id + 10 AS y RETURN y ORDER BY y DESC LIMIT 5",
            "MATCH (a:N)-[:E]->(b:N) WITH a ORDER BY id(a) WITH a.id + 10 AS y RETURN y ORDER BY y DESC LIMIT 5",
        ),
        (
            "MATCH (a:N)-[:E]->(b:N) WITH a AS x WHERE x.id >= 15 RETURN x.id AS id ORDER BY id LIMIT 3",
            "MATCH (a:N)-[:E]->(b:N) WITH a ORDER BY id(a) WITH a AS x WHERE x.id >= 15 RETURN x.id AS id ORDER BY id LIMIT 3",
        ),
        (
            "OPTIONAL MATCH (z:NoSuchLabel) WITH z AS x RETURN x LIMIT 5",
            "OPTIONAL MATCH (z:NoSuchLabel) WITH z ORDER BY 1 WITH z AS x RETURN x LIMIT 5",
        ),
    ] {
        assert_eq!(
            exec_cypher(g, streamed).rows,
            exec_cypher(g, held).rows,
            "{streamed}"
        );
    }

    // 2. Selective `WITH ... WHERE` followed by un-ordered `SKIP`/`LIMIT` must
    //    return exact passing rows and never cut off early on rejected rows.
    let filtered = exec_cypher(
        g,
        "MATCH (a:N) WITH a.id AS k WHERE k >= 12 RETURN k SKIP 2 LIMIT 3",
    );
    assert_eq!(filtered.rows.len(), 3);
    assert!(filtered.rows.iter().all(|r| r[0].as_int().unwrap() >= 12));

    // 3. `LIMIT 0` after renaming `WITH` returns 0 rows (and `WITH ... LIMIT 0`
    //    hands downstream `count(*)` zero rows), while non-zero `LIMIT` still
    //    evaluates raising `WITH` expressions.
    let empty = exec_cypher(g, "MATCH (a:N) WITH a AS x RETURN x.id LIMIT 0");
    assert!(empty.rows.is_empty());
    let zero_count = exec_cypher(g, "MATCH (a:N) WITH a AS x LIMIT 0 RETURN count(*) AS c");
    assert_eq!(zero_count.rows, vec![vec![Value::Int(0)]]);
    let err = try_exec_cypher(
        g,
        "MATCH (a:N) WITH 1 / (a.id - a.id) AS x RETURN x LIMIT 5",
    );
    assert!(err.is_err(), "LIMIT 5 after WITH must still raise errors");

    // 4. Chained `MATCH` whose second `MATCH` is a quantified pattern before
    //    `RETURN ... LIMIT` must not double-emit when an earlier batch triggers
    //    `ShortCap` in frontier NFA.
    let chained = exec_cypher(
        g,
        "MATCH (a:P) MATCH (a)-[:E*1..2]->(b:N) RETURN b.id LIMIT 5",
    );
    assert_eq!(chained.rows.len(), 5);
    let exact_short = exec_cypher(
        g,
        "MATCH (a:P {id: 0}) MATCH (a)-[:E*1..2]->(b:N) RETURN b.id LIMIT 10",
    );
    let full_short = exec_cypher(
        g,
        "MATCH (a:P {id: 0}) MATCH (a)-[:E*1..2]->(b:N) RETURN b.id",
    );
    assert_eq!(
        exact_short.rows.len(),
        full_short.rows.len(),
        "short-cap decline must not double-emit rows into the fold"
    );
    let filtered_chained = exec_cypher(
        g,
        "MATCH (a:P) MATCH (a)-[:E*1..2]->(b:N) WHERE b.id >= 10 RETURN b.id LIMIT 5",
    );
    assert_eq!(filtered_chained.rows.len(), 5);
    assert!(filtered_chained
        .rows
        .iter()
        .all(|r| r[0].as_int().unwrap() >= 10));
}

#[test]
fn with_limit_stage_flushes_at_page_bound_and_ramps_for_selective_where() {
    use super::test_support::Builder;

    let b = Builder::new();
    for i in 0..(CHAIN_BATCH * 3) {
        b.prop_node(&format!("n{i}"), &["N"], &[("k", Value::Int(i as i64))]);
    }
    let g = b.done();

    // Small LIMIT 5 after renaming WITH: the head MATCH offers at most 5 rows
    // (1 flush at page_bound = 5, not CHAIN_BATCH = 256).
    let query = "MATCH (n:N) WITH n AS x RETURN x.k LIMIT 5";
    assert_eq!(exec_cypher(&g, query).rows.len(), 5);
    let records = super::test_support::profiled(&g, query);
    let scan_rows = super::test_support::record_for(&records, 0).rows;
    assert_eq!(
        scan_rows,
        Some(5),
        "head MATCH must halt after one page_bound flush, not buffer CHAIN_BATCH rows"
    );

    // Selective WITH ... WHERE whose matches sit beyond CHAIN_BATCH rows:
    // adaptive batching ramps up and returns all 5 matches without truncation.
    let threshold = (CHAIN_BATCH * 2) as i64;
    let selective = exec_cypher(
        &g,
        &format!("MATCH (n:N) WITH n.k AS k WHERE k >= {threshold} RETURN k LIMIT 5"),
    );
    assert_eq!(selective.rows.len(), 5);
    assert!(selective
        .rows
        .iter()
        .all(|r| r[0].as_int().unwrap() >= threshold));
}
