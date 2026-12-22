//! The REL8-2951 leg harness: the one budgeted big-stack runner every
//! leg of the unbounded-`EXISTS` regression matrix runs on —
//! `relate-test-support`'s `budgeted_leg`, the canonical home both this
//! crate and the integration tests' PROFILE legs consume. The walker
//! does not return on the hanging shapes, so an in-thread elapsed
//! assert (the LABS-246 template) could never fire — each leg's body
//! runs on a worker with the engine's per-query worker stack shape
//! while the test thread bounds it with `recv_timeout`, the graph
//! suite's deadline precedent. A regression therefore fails as a named
//! timeout within the budget, never a hung test process; a body error
//! or panic fails as the leg's own message; and the verdict assert back
//! on the test thread makes the same leg prove correctness once
//! promptness holds.

use std::time::Duration;

use relate_core::Value;
use relate_test_support::{budgeted_leg, LEG_BUDGET};

use super::{binary_tree_31, cycle_chords_31, run_metered, try_exec_cypher};
use crate::exec::frontier::with_frontier_disabled;
use crate::graph::Graph;

/// The one leg runner: `body` on a fresh big-stack worker, bounded by
/// [`LEG_BUDGET`] on the test thread — the shared budgeted worker
/// (`relate_test_support::budgeted_leg`) behind this crate's leg
/// spelling, whose three named failures every leg helper below
/// inherits.
pub(crate) fn on_leg_worker<T: Send + 'static>(
    leg: &'static str,
    body: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> T {
    budgeted_leg(LEG_BUDGET, leg, body)
}

/// The routing a leg pins — the row fact every leg helper reads, never
/// a positional boolean spelled at the call site.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Routing {
    /// The frontier family engaged: the serving arm's own verdict.
    Engaged,
    /// The frontier family stood down ([`with_frontier_disabled`],
    /// inside the worker: the hook is thread-local): the per-row DFS's
    /// verdict — the A/B parity twin.
    StoodDown,
}

/// The correlated top-level `WHERE EXISTS` self-target legs (REL8-2951's
/// round-5 HIGH): the one table both consumers iterate, each with its
/// own assertion — the MS-BFS batch test's engagement parity and the
/// regression matrix's both-routings verdict. The `Same` pair the batch
/// receives: the attach form and the flat spelling both compile to it,
/// directed and undirected; the acyclic tree answers zero in every
/// spelling (no closed walk exists at all, and the undirected
/// out-and-back reuses its rel), the strongly-connected store 31
/// everywhere (the undirected legs through the batch's undirected-cycle
/// proof, the same rule the seed's own re-arrival keeps).
pub(crate) struct SelfTargetLeg {
    pub(crate) fixture: fn() -> Graph,
    pub(crate) cypher: &'static str,
    pub(crate) leg: &'static str,
    pub(crate) want: i64,
}

pub(crate) const CORRELATED_SELF_TARGET_LEGS: [SelfTargetLeg; 6] = [
    SelfTargetLeg {
        fixture: binary_tree_31,
        cypher: "MATCH (a:N) WHERE EXISTS { (a)((x)-[:R]->(y)){1,}(a) } \
                 RETURN count(a)",
        leg: "correlated attach-form self-target over the tree",
        want: 0,
    },
    SelfTargetLeg {
        fixture: binary_tree_31,
        cypher: "MATCH (a:N) WHERE EXISTS { (a)-[:R*1..]->(a) } \
                 RETURN count(a)",
        leg: "correlated flat self-target over the tree",
        want: 0,
    },
    SelfTargetLeg {
        fixture: binary_tree_31,
        cypher: "MATCH (a:N) WHERE EXISTS { (a)-[:R*1..]-(a) } \
                 RETURN count(a)",
        leg: "correlated undirected self-target over the tree",
        want: 0,
    },
    SelfTargetLeg {
        fixture: cycle_chords_31,
        cypher: "MATCH (a:N) WHERE EXISTS { (a)((x)-[:R]->(y)){1,}(a) } \
                 RETURN count(a)",
        leg: "correlated attach-form self-target over the cyclic store",
        want: 31,
    },
    SelfTargetLeg {
        fixture: cycle_chords_31,
        cypher: "MATCH (a:N) WHERE EXISTS { (a)-[:R*1..]->(a) } \
                 RETURN count(a)",
        leg: "correlated flat self-target over the cyclic store",
        want: 31,
    },
    SelfTargetLeg {
        fixture: cycle_chords_31,
        cypher: "MATCH (a:N) WHERE EXISTS { (a)-[:R*1..]-(a) } \
                 RETURN count(a)",
        leg: "correlated undirected self-target over the cyclic store",
        want: 31,
    },
];

/// REL8-2951's one leg: `cypher` runs on a fresh big-stack worker over a
/// store from `fixture`, bounded by [`LEG_BUDGET`], then its single-row
/// answer must equal `want` — one leg proving promptness and the
/// verdict alike. `routing` picks the frontier family engaged or stood
/// down — the A/B parity legs' form, asserting the stood-down DFS
/// answers the identical verdict.
pub(crate) fn assert_leg_routed(
    fixture: fn() -> Graph,
    cypher: &'static str,
    leg: &'static str,
    want: Value,
    routing: Routing,
) {
    let rows = on_leg_worker(leg, move || {
        let g = fixture();
        let run = || try_exec_cypher(&g, cypher);
        let result = match routing {
            Routing::Engaged => run(),
            Routing::StoodDown => with_frontier_disabled(run),
        };
        result
            .map(|result| result.rows)
            .map_err(|error| error.to_string())
    });
    assert_eq!(rows, vec![vec![want]], "REL8-2951 leg `{leg}` verdict");
}

/// [`assert_leg_routed`] with the frontier family engaged — the leg's
/// own form.
pub(crate) fn assert_leg(
    fixture: fn() -> Graph,
    cypher: &'static str,
    leg: &'static str,
    want: Value,
) {
    assert_leg_routed(fixture, cypher, leg, want, Routing::Engaged);
}

/// One matrix row: the leg under both routings — the frontier family
/// engaged and stood down — so the row that pins the engaged verdict
/// proves A/B parity with the walker in the same breath.
pub(crate) fn assert_leg_both_routings(
    fixture: fn() -> Graph,
    cypher: &'static str,
    leg: &'static str,
    want: Value,
) {
    for routing in [Routing::Engaged, Routing::StoodDown] {
        assert_leg_routed(fixture, cypher, leg, want.clone(), routing);
    }
}

/// The leg that pins the serving arm itself (d-4: PROFILE cannot
/// observe a nested `EXISTS` body's arm — the nested-boundary gap — so
/// the cfg(test) kernel-engagement counter is the observable): the same
/// budgeted worker with the frontier family engaged, the engagement
/// tick and the frontier run's level count read inside the worker (the
/// counters are thread-local) and asserted beside the answer. A
/// regression that declines the arm to the seek still fails as the
/// leg's named timeout, and a served leg proves the verdict and the arm
/// together.
pub(crate) fn assert_leg_rides_frontier(
    fixture: fn() -> Graph,
    cypher: &'static str,
    leg: &'static str,
    want: Value,
) {
    let (rows, engagements, levels) = on_leg_worker(leg, move || {
        let g = fixture();
        try_exec_cypher(&g, cypher)
            .map(|result| {
                (
                    result.rows,
                    crate::exec::kernels::take_kernel_engagements(),
                    crate::exec::take_frontier_counters().levels,
                )
            })
            .map_err(|error| error.to_string())
    });
    assert_eq!(rows, vec![vec![want]], "REL8-2951 leg `{leg}` verdict");
    assert!(
        engagements > 0,
        "REL8-2951 leg `{leg}`: the frontier exists arm served the verdict"
    );
    assert!(levels > 0, "REL8-2951 leg `{leg}`: the frontier ran a BFS");
}

/// The metered leg: the same budgeted worker with the workspace ledger
/// installed inside it (the ledger is thread-local), sending the
/// verdict row out beside the run's peak charge and its wall time — the
/// memory/time independence leg's meter.
pub(crate) fn assert_leg_metered(
    fixture: fn() -> Graph,
    cypher: &'static str,
    leg: &'static str,
    want: Value,
) -> (u64, Duration) {
    let (rows, peak, elapsed) = on_leg_worker(leg, move || {
        let g = fixture();
        let started = std::time::Instant::now();
        let (rows, peak) = run_metered(&g, cypher);
        Ok((rows, peak, started.elapsed()))
    });
    assert_eq!(
        rows,
        vec![vec![want]],
        "REL8-2951 metered leg `{leg}` verdict"
    );
    (peak, elapsed)
}
