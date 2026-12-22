//! Stack-safety pins for the walk machine (ADR-0758): the machine's
//! invariant is that a MATCH clause's native stack usage does not grow
//! with traversal depth — the recursive engine it replaced needed
//! roughly 35 KB of stack per hop of a var-length walk (measured on the
//! wasm32 build), so a 450-hop chain overflowed even the 16 MiB
//! WebAssembly stack and the 64 MiB native query worker could not run
//! the depths below. Every test here builds its chain graph outside the
//! small-stack window and walks it inside — through every spelling the
//! machine serves: the bracket var-length (the quantified repetition
//! arm), the postfix quantifier (the rel arm), the quantified group,
//! REPEATABLE ELEMENTS, the path variable, and the shortest route's
//! predicate-filtered trail walk (the same defect class, fixed with the
//! machine).

use relate_test_support::run_with_stack;

use crate::exec::test_support::{count_of, exec_autocommit, exec_cypher, exec_lowered};
use crate::graph::Graph;

/// The stack every test below runs its walk on: 1 MiB, a sixteenth of
/// the wasm32 build's configured stack — any per-hop recursion overflows
/// it within thirty hops, while the machine walks thousands flat. The
/// graph builds outside the window: only the walk runs inside it, so a
/// stack regression anywhere in the statement pipeline cannot hide
/// behind the fixture's own stack use.
const SMALL_STACK_BYTES: usize = 1024 * 1024;

/// A chain of `n` `NEXT_TO` hops: nodes `C {id: i}` for `0..=n`, one rel
/// between consecutive ids.
fn chain(n: i64) -> Graph {
    let g = Graph::default();
    exec_autocommit(
        &g,
        &format!("UNWIND range(0, {n}) AS i CREATE (:C {{id: i}})"),
    )
    .unwrap();
    exec_autocommit(
        &g,
        &format!(
            "UNWIND range(0, {}) AS i \
             MATCH (a:C {{id: i}}), (b:C {{id: i + 1}}) CREATE (a)-[:NEXT_TO]->(b)",
            n - 1
        ),
    )
    .unwrap();
    g
}

/// `q`'s single count cell, walked on the small stack. The graph and the
/// query move into the window's closure (`run_with_stack` runs its body
/// on a spawned thread); only the walk runs inside it — the fixture
/// built outside stays outside.
fn walked(g: Graph, q: &str) -> i64 {
    let q = q.to_string();
    run_with_stack(SMALL_STACK_BYTES, move || count_of(&exec_cypher(&g, &q)))
}

/// The deep-walk form of [`walked`]: the same small-stack run, under the
/// raised traversal-depth admission. A bounded group's declared depth
/// counts every body rel, so a two-rel body at `{0,450}` declares 900
/// hops — past the default 500 (ADR-0466), which refuses the statement
/// before any walk runs. The raised limit is the one a user gets from
/// `--max-traversal-depth`, taken at the ceiling the option allows, so
/// the depth-independence proof also covers the admission's escape
/// hatch.
fn walked_deep(g: Graph, q: &str) -> i64 {
    let lowered = relate_front::parse_and_lower_statement_with_limits(
        q,
        relate_core::PreviewFeatures::none(),
        relate_core::MAX_TRAVERSAL_DEPTH_CEILING,
    )
    .unwrap();
    let query = lowered.query;
    let q = q.to_string();
    run_with_stack(SMALL_STACK_BYTES, move || {
        count_of(&exec_lowered(&g, query, &q))
    })
}

/// The reported defect's own shape: an unbounded var-length walk to a
/// filtered endpoint, counted — the answer shape the frontier declines
/// (path-count), so the walk machine serves it. 3000 hops on a 1 MiB
/// stack: the recursive engine needed ~105 MB of stack for this.
#[test]
fn an_unbounded_var_length_to_a_filtered_end_counts_on_a_small_stack() {
    let count = walked(
        chain(3000),
        "MATCH (s:C {id: 0})-[:NEXT_TO*]->(e:C {id: 3000}) RETURN count(*)",
    );
    assert_eq!(count, 1, "exactly one trail reaches the filtered end");
}

/// The bound-endpoint spelling of the same defect (the original report's
/// shape): the end variable already bound mid-pattern.
#[test]
fn an_unbounded_var_length_to_a_bound_end_counts_on_a_small_stack() {
    let count = walked(
        chain(3000),
        "MATCH (a:C {id: 0}), (b:C {id: 3000}) \
         MATCH (a)-[:NEXT_TO*]->(b) RETURN count(*)",
    );
    assert_eq!(count, 1);
}

/// The path-variable consumer (the frontier's path-consumer decline): the
/// walk reconstructs the whole trail, 3001 nodes deep.
#[test]
fn a_bound_path_variable_materializes_on_a_small_stack() {
    let size = walked(
        chain(3000),
        "MATCH p = (s:C {id: 0})-[:NEXT_TO*]->(e:C {id: 3000}) \
         RETURN size(nodes(p))",
    );
    assert_eq!(size, 3001);
}

/// The postfix quantifier spelling — the rel arm's per-hop expansion, the
/// second trap in the report.
#[test]
fn a_postfix_quantifier_walk_counts_on_a_small_stack() {
    let count = walked(
        chain(3000),
        "MATCH (s:C {id: 0})-[:NEXT_TO]->*(e:C {id: 3000}) RETURN count(*)",
    );
    assert_eq!(count, 1);
}

/// The quantified group spelling over a two-relationship body — the
/// report's Advent-of-Code shape (900 hops as 450 iterations of a
/// two-rel round), the repetition arm at its deepest, under the raised
/// admission (the declared 900 is past the default 500 the plain
/// [`walked`] runs under).
#[test]
fn a_two_rel_qpp_group_walks_900_hops_on_a_small_stack() {
    let count = walked_deep(
        chain(900),
        "MATCH (s:C {id: 0}) (()-[:NEXT_TO]->()-[:NEXT_TO]->()){0,450} \
         (e:C {id: 900}) RETURN count(*)",
    );
    assert_eq!(count, 1);
}

/// An unbounded quantified group — the repetition arm under its
/// rel-count ceiling, 3000 iterations.
#[test]
fn an_unbounded_qpp_group_walks_its_iterations_on_a_small_stack() {
    let count = walked(
        chain(3000),
        "MATCH (s:C {id: 0}) (()-[:NEXT_TO]->()){1,} (e:C {id: 3000}) \
         RETURN count(*)",
    );
    assert_eq!(count, 1);
}

/// REPEATABLE ELEMENTS rides the same machine (the bounded spelling; the
/// unbounded one is capped at the classic walk's 32-hop ceiling).
#[test]
fn a_bounded_repeatable_elements_walk_counts_on_a_small_stack() {
    let count = walked(
        chain(450),
        "MATCH REPEATABLE ELEMENTS (s:C {id: 0})-[:NEXT_TO*1..450]->(e:C {id: 450}) \
         RETURN count(*)",
    );
    assert_eq!(count, 1);
}

/// The shortest route's predicate-filtered trail walk (the same defect
/// class, `trail_walk.rs`): a `WHERE` that reads the path filters the
/// search, so the trail walk enumerates lengths ascending — 3000 hops
/// deep here, flat now.
#[test]
fn a_predicate_filtered_shortest_route_walks_on_a_small_stack() {
    let length = walked(
        chain(3000),
        "MATCH p = ANY SHORTEST (a:C {id: 0})-[:NEXT_TO*]->(b:C {id: 3000}) \
         WHERE none(r IN relationships(p) WHERE r:NOPE) \
         RETURN length(p)",
    );
    assert_eq!(length, 3000);
}

/// ADR-0843: a trail-mode `ANY SHORTEST` query with an explicit bound above
/// the default 500-hop DFS limit is admitted without raising
/// `max_traversal_depth` and runs on a 1 MiB stack.
#[test]
fn any_shortest_above_default_limit_runs_on_a_small_stack() {
    let len = walked(
        chain(600),
        "MATCH p = ANY SHORTEST (:C {id: 0}) ((a:C)-[:NEXT_TO]->(b:C)){1,600} (:C {id: 600}) \
         RETURN length(p)",
    );
    assert_eq!(len, 600);
}

/// ADR-0843: with every walker running on an explicit heap stack, a 3,000-hop
/// explicit bound (above the retired 2,000 ceiling and the historical ~2,700
/// debug-WASM abort threshold) completes on a 1 MiB stack.
#[test]
fn a_deep_bounded_walk_past_retired_ceiling_runs_on_a_small_stack() {
    let count = walked_deep(
        chain(3000),
        "MATCH (s:C {id: 0})-[:NEXT_TO*1..3000]->(e:C {id: 3000}) RETURN count(*)",
    );
    assert_eq!(count, 1);
}

/// The ceiling `walked_deep` raises the admission limit to, as a chain length.
fn ceiling_hops() -> i64 {
    i64::from(relate_core::MAX_TRAVERSAL_DEPTH_CEILING)
}

/// Every explicit-bound spelling that reaches `pattern_walk::walk_var_length`,
/// over a `hops`-long chain: the eval-side pattern predicate (`PatternPred`
/// via `eval_walk::pattern`), the eval-side pattern comprehension, and the
/// classic var-length expander (`exec::expand::walk`). Each answers 1.
fn explicit_bound_walks(hops: i64) -> [(&'static str, String); 3] {
    [
        (
            "pattern predicate",
            format!(
                "MATCH (a:C {{id: 0}}), (b:C {{id: {hops}}}) \
                 WHERE (a)-[:NEXT_TO*1..{hops}]->(b) RETURN count(*)"
            ),
        ),
        (
            "pattern comprehension",
            format!(
                "MATCH (a:C {{id: 0}}) \
                 RETURN size([(a)-[:NEXT_TO*1..{hops}]->(b:C {{id: {hops}}}) | b.id])"
            ),
        ),
        (
            "classic var-length",
            format!(
                "MATCH (a:C {{id: 0}})-[:NEXT_TO*1..{hops}]->(b:C {{id: {hops}}}) \
                 RETURN count(*)"
            ),
        ),
    ]
}

/// Each `walk_var_length` spelling walks `hops` hops on a 1 MiB stack.
fn assert_explicit_bound_walks_stay_flat(hops: i64) {
    for (label, query) in explicit_bound_walks(hops) {
        assert_eq!(
            walked_deep(chain(hops), &query),
            1,
            "{label} at {hops} hops"
        );
    }
}

/// A mid-depth bound, past the default 500 but under the retired 2,000 ceiling.
#[test]
fn explicit_bound_walks_run_deep_on_a_small_stack() {
    assert_explicit_bound_walks_stay_flat(1800);
}

/// ADR-0843: the admission ceiling itself. Every `walk_var_length` spelling
/// serves a 10,000-hop explicit bound on a 1 MiB stack, so the
/// depth-independence proof reaches the largest bound an open accepts.
#[test]
fn explicit_bound_walks_run_at_the_ceiling_on_a_small_stack() {
    assert_explicit_bound_walks_stay_flat(ceiling_hops());
}

/// The GPM walk machine over a ceiling-length chain: an unbounded walk,
/// which the admission limit does not apply to, so the plain `walked` helper.
#[test]
fn the_gpm_walk_runs_a_ceiling_length_chain_on_a_small_stack() {
    let hops = ceiling_hops();
    let count = walked(
        chain(hops),
        &format!("MATCH (s:C {{id: 0}})-[:NEXT_TO*]->(e:C {{id: {hops}}}) RETURN count(*)"),
    );
    assert_eq!(count, 1);
}
