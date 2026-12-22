//! The virtual plan operators of an index-seek-started `MATCH`: the fused
//! breakdown's seek and per-hop `Expand` steps in `EXPLAIN` and `PROFILE`
//! (split from `explain_profile.rs`, which stays under the file-size cap).

use crate::common;

use common::fixtures::connection;
use common::plan::plan;
use relate::Value;
use relate_model::wire::plan_keys;

const FUSED_STATEMENT: &str = "MATCH (p:Person)-[:ACTED_IN]->(m:Movie)<-[:ACTED_IN]-(co:Person) \
                                WHERE p.name = 'Alice' RETURN co.name";

/// Which statement form produced a tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Explain,
    Profile,
}

impl Mode {
    fn keyword(self) -> &'static str {
        match self {
            Mode::Explain => "EXPLAIN",
            Mode::Profile => "PROFILE",
        }
    }
}

/// The seek-started fixture's `EXPLAIN` and `PROFILE` trees, each with
/// its mode: the fused parent is `children[0]` of the root.
fn fused_breakdown_trees() -> Vec<(Mode, relate::PlanNode)> {
    let mut conn = connection();
    conn.query("CREATE RANGE INDEX person_name FOR (p:Person) ON (p.name)")
        .unwrap();
    conn.query(
        "CREATE (a:Person {name: 'Alice'})-[:ACTED_IN]->(m:Movie {title: 'Dune'})\
         <-[:ACTED_IN]-(b:Person {name: 'Bob'})",
    )
    .unwrap();
    [Mode::Explain, Mode::Profile]
        .into_iter()
        .map(|mode| {
            let keyword = mode.keyword();
            let result = conn.query(&format!("{keyword} {FUSED_STATEMENT}")).unwrap();
            (mode, plan(&result).clone())
        })
        .collect()
}

fn step_metrics(step: &relate::PlanNode) -> Option<relate::FusedChildMetrics> {
    step.fused().and_then(|fused| fused.metrics)
}

/// Virtual plan operators: an index-seek-started MATCH breaks down into
/// display-only fused children — the seek step and one `Expand` step per
/// hop of the logical pattern, each fused into the parent. EXPLAIN and
/// PROFILE build the same shape.
#[test]
fn fused_breakdown_has_a_seek_step_and_one_expand_step_per_hop() {
    for (mode, tree) in fused_breakdown_trees() {
        let parent = &tree.children[0];
        assert_eq!(parent.operator, "NodeIndexSeek", "{mode:?}: {tree:?}");
        assert!(
            parent.fused().is_none(),
            "{mode:?}: the parent is the fused operator"
        );
        assert_eq!(
            parent.children.len(),
            3,
            "{mode:?}: the seek step plus one Expand step per hop: {tree:?}"
        );
        let seek = &parent.children[0];
        assert_eq!(seek.operator, "NodeIndexSeek", "{mode:?}: {tree:?}");
        assert_eq!(
            seek.details, "RANGE INDEX p:Person(name) WHERE name = 'Alice'",
            "{mode:?}: {tree:?}"
        );
        let hop0 = &parent.children[1];
        assert_eq!(hop0.operator, "Expand", "{mode:?}: {tree:?}");
        assert_eq!(
            hop0.details, "(p:Person)-[:ACTED_IN]->(m:Movie)",
            "{mode:?}: {tree:?}"
        );
        let hop1 = &parent.children[2];
        assert_eq!(
            hop1.details, "(m:Movie)<-[:ACTED_IN]-(co:Person)",
            "{mode:?}: {tree:?}"
        );
        for step in &parent.children {
            assert_eq!(
                step.fused().map(|fused| fused.parent),
                Some(parent.id),
                "{mode:?}: {tree:?}"
            );
        }
    }
}

/// The steps carry estimates off the ADR-0218 ladder, and the ids stay
/// pre-order and dense: the steps ride right behind their parent.
#[test]
fn fused_breakdown_steps_carry_estimates_and_dense_pre_order_ids() {
    for (mode, tree) in fused_breakdown_trees() {
        let parent = &tree.children[0];
        let (seek, hop0, hop1) = (
            &parent.children[0],
            &parent.children[1],
            &parent.children[2],
        );
        assert_eq!(seek.estimated_rows(), Some(1), "{mode:?}: {tree:?}");
        assert!(hop0.estimated_rows().is_some(), "{mode:?}: {tree:?}");
        assert!(hop1.estimated_rows().is_some(), "{mode:?}: {tree:?}");
        assert_eq!(parent.id, 1, "{mode:?}: {tree:?}");
        assert_eq!((seek.id, hop0.id, hop1.id), (2, 3, 4), "{mode:?}: {tree:?}");
    }
}

/// On PROFILE the parent keeps the clause's totals and a child carries a
/// metric only where a real counter measured the step (the seek's phase
/// time and node reads) — never a copy of the parent's rows, time or
/// memory. EXPLAIN measures nothing.
#[test]
fn fused_breakdown_children_carry_only_measured_metrics() {
    for (mode, tree) in fused_breakdown_trees() {
        let parent = &tree.children[0];
        let (seek, hop0, hop1) = (
            &parent.children[0],
            &parent.children[1],
            &parent.children[2],
        );
        if mode == Mode::Profile {
            let parent_metrics = parent.metrics.clone().expect("PROFILE stamps the clause");
            assert!(parent_metrics.rows.is_some_and(|rows| rows > 0), "{tree:?}");
            let seek_metrics = step_metrics(seek).expect("the seek step's pair");
            assert!(seek_metrics.node_reads >= 1, "{tree:?}");
            assert!(
                seek.metrics.is_none() && hop0.metrics.is_none() && hop1.metrics.is_none(),
                "a child never copies the parent's rows, time or memory: {tree:?}"
            );
            assert!(
                step_metrics(hop0).is_none() && step_metrics(hop1).is_none(),
                "no real per-hop counter exists: {tree:?}"
            );
        } else {
            assert!(step_metrics(seek).is_none(), "EXPLAIN measures nothing");
        }
    }
}

/// The wire form carries the fused fact beside the id and details — the
/// `FusedInto` key's presence IS "fused child", no separate flag — and
/// never the parent's metric block on a child.
#[test]
fn fused_breakdown_wire_form_links_each_child_to_its_parent() {
    for (mode, tree) in fused_breakdown_trees() {
        let parent = &tree.children[0];
        let (seek, hop0) = (&parent.children[0], &parent.children[1]);
        assert_eq!(
            common::plan::wire_arg(seek, "Fused"),
            None,
            "{mode:?}: no redundant flag beside the parent link"
        );
        assert_eq!(
            common::plan::wire_arg(seek, plan_keys::FUSED_INTO),
            Some(Value::Int(
                i64::try_from(parent.id).expect("a plan id fits i64")
            )),
            "{mode:?}"
        );
        assert_eq!(
            common::plan::wire_arg(seek, plan_keys::ROWS),
            None,
            "{mode:?}: a child never carries the parent's rows"
        );
        if mode == Mode::Profile {
            assert!(
                matches!(
                    common::plan::wire_arg(seek, plan_keys::SEEK_TIME_NS),
                    Some(Value::Int(_))
                ),
                "{mode:?}: the seek step's measured pair rides the wire"
            );
            assert_eq!(
                common::plan::wire_arg(hop0, plan_keys::SEEK_TIME_NS),
                None,
                "{mode:?}: a hop step carries no metrics"
            );
        }
    }
}
