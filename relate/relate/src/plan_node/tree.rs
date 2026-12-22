//! The plan tree's stage and part assembly (REL8-2047's split from
//! `mod.rs`, the plan-node hub): the [`StageView`] both stage sources
//! implement — the statement's `LogicalPlan` and a `CALL { … } IN
//! TRANSACTIONS` body's `Query` — the one [`stage_tree`] assembler both
//! trees' stages go through, and the [`part_tree`] pipeline every stage's
//! parts build as, so the mutually recursive build and the pre-order id
//! contract it shares live in one file. Neither source's tree can drift
//! from the other's.

use relate_ir::{Clause, Query, ValueClause};
use relate_planner::{LogicalPlan, PlanPart};

use super::clause::{clause_node, ClauseOperator};
use super::{fused, notifications, warning, BuildCursor, ClauseMetricsMap, PlanNode};
use crate::stats::PlanStats;

/// One stage part as the tree walks it: the part's clauses beside its own
/// VALUE definitions, the stage's VALUE definitions the part runs under
/// (empty for a UNION arm — the union node stamps the stage layer above
/// its parts), and the planner's per-clause strategy table for the
/// stage — the per-part view the shape hands over whole, so no consumer
/// re-resolves a part through an index-keyed accessor or a source-typed
/// lookup, and no source parameter rides beside it. `strategies` is
/// `None` for a source that carries no per-clause records by
/// construction (a batched `CALL { … } IN TRANSACTIONS` body's own
/// `Query`) — the same explicit optional shape the stage's metrics
/// take, never a defaulted trait lookup that quietly ignores its
/// arguments.
#[derive(Clone, Copy)]
pub(super) struct PartView<'a> {
    pub(super) clauses: &'a [Clause],
    pub(super) value_defs: &'a [ValueClause],
    pub(super) stage_value_defs: &'a [ValueClause],
    pub(super) plan: Option<&'a PlanPart>,
}

/// The per-part vocabulary both stage sources carry — the planner's
/// `PlanPart` and the IR's `SingleQuery` both hold a clause list and
/// their own VALUE definitions — stated once, so
/// [`stage_shape_from`] builds the whole per-part record through one
/// [`part_view`] for every source.
trait PartSource {
    fn clauses(&self) -> &[Clause];
    fn value_defs(&self) -> &[ValueClause];
    fn part_plan(&self) -> Option<&PlanPart>;
}

impl PartSource for relate_planner::PlanPart {
    fn clauses(&self) -> &[Clause] {
        &self.clauses
    }
    fn value_defs(&self) -> &[ValueClause] {
        &self.value_defs
    }
    fn part_plan(&self) -> Option<&PlanPart> {
        Some(self)
    }
}

impl PartSource for relate_ir::SingleQuery {
    fn clauses(&self) -> &[Clause] {
        &self.clauses
    }
    fn value_defs(&self) -> &[ValueClause] {
        &self.value_defs
    }
    fn part_plan(&self) -> Option<&PlanPart> {
        None
    }
}

/// One part's view: its clauses, its own VALUE definitions, the stage's
/// layer the arm it feeds carries, and its optional planned part.
fn part_view<'a>(part: &'a impl PartSource, stage_value_defs: &'a [ValueClause]) -> PartView<'a> {
    PartView {
        clauses: part.clauses(),
        value_defs: part.value_defs(),
        stage_value_defs,
        plan: part.part_plan(),
    }
}

/// The stage sources the plan tree builds from: the statement's
/// [`LogicalPlan`] and a `CALL { … } IN TRANSACTIONS` body's
/// [`Query`](relate_ir::Query) (REL8-2047) — one view over the parts /
/// joiner / `next` shape both carry, so the one [`stage_tree`] assembler
/// serves both trees and neither can drift from the other.
pub(super) trait StageView {
    fn stage_shape(&self) -> StageShape<'_>;
    fn next_stage(&self) -> Option<&Self>;
    fn value_defs(&self) -> &[ValueClause];
}

/// One stage's shape, read once per stage: a single part's clause
/// pipeline, or N parts joined by one uniform joiner. Each part arrives
/// as one [`PartView`] — its clauses and its own VALUE definitions
/// together, the shape being built from the parts that own them.
pub(super) enum StageShape<'a> {
    /// The stage's one part.
    Single(PartView<'a>),
    /// The stage's parts in statement order, joined by `all` (`UNION
    /// ALL`) or deduplicating `UNION`.
    Union {
        /// The uniform `UNION ALL` joiner flag.
        all: bool,
        parts: Vec<PartView<'a>>,
    },
}

/// Where a stage sits in the PROFILE metrics key: the NEXT-chain stage
/// and the part index inside it — one value, so the two same-typed indices
/// cannot be transposed at the key site, which would silently drop a
/// multi-stage or multi-part tree's records.
#[derive(Clone, Copy)]
pub(super) struct StagePos {
    /// The NEXT-chain stage (1-based), the tree's stage numbering.
    pub(super) stage: usize,
    /// The part index within the stage.
    pub(super) part_index: usize,
}

impl StagePos {
    /// The stage's first part — the entry position for a stage, and the
    /// position a batched `CALL { … } IN TRANSACTIONS` body's own stage
    /// carries (its records are `None`, but the walk needs a position).
    pub(super) fn stage(stage: usize) -> Self {
        Self {
            stage,
            part_index: 0,
        }
    }
}

/// The one stage-shape build every source shares: both stage sources
/// carry the identical `parts` / `union_all` / `next` vocabulary, so a
/// source differs only in whether it lends the planner's strategy table
/// — the whole per-part record (clauses, VALUE definitions, the stage's
/// layer, strategies) is built once, here, through [`part_view`], and
/// each [`StageView::stage_shape`] impl is a single delegating line.
/// A single part carries the stage's VALUE definitions; a multi-part
/// stage's arms carry none (the union node stamps the stage layer above
/// them).
fn stage_shape_from<'a, P>(
    parts: &'a [P],
    union_all: &[bool],
    stage_value_defs: &'a [ValueClause],
) -> StageShape<'a>
where
    P: PartSource,
{
    match parts {
        // The parser and planner both build at least one part; naming the
        // empty case here keeps the union arm's "two or more parts"
        // invariant at the seam where the shape is built.
        [] => unreachable!("a stage carries at least one part"),
        [part] => StageShape::Single(part_view(part, stage_value_defs)),
        _ => {
            // The one joiner fact: a multi-part stage carries one flag per
            // boundary, so the two lists pair — the check lives where both
            // are in hand, and the first flag (uniform, because mixing
            // `UNION` and `UNION ALL` is a parse error) carries the joiner
            // for all of them.
            assert_eq!(
                union_all.len() + 1,
                parts.len(),
                "a multi-part stage carries a joiner flag per boundary"
            );
            StageShape::Union {
                all: union_all[0],
                parts: parts.iter().map(|part| part_view(part, &[])).collect(),
            }
        }
    }
}

impl StageView for LogicalPlan {
    fn stage_shape(&self) -> StageShape<'_> {
        stage_shape_from(&self.parts, &self.union_all, &self.value_defs)
    }
    fn next_stage(&self) -> Option<&Self> {
        self.next.as_deref()
    }
    fn value_defs(&self) -> &[ValueClause] {
        &self.value_defs
    }
}

impl StageView for Query {
    fn stage_shape(&self) -> StageShape<'_> {
        stage_shape_from(&self.parts, &self.union_all, &self.value_defs)
    }
    fn next_stage(&self) -> Option<&Self> {
        self.next.as_deref()
    }
    fn value_defs(&self) -> &[ValueClause] {
        &self.value_defs
    }
}

fn value_defs_node(value_defs: &[ValueClause], id: usize, child: Option<PlanNode>) -> PlanNode {
    let mut identifiers = Vec::new();
    let mut details = Vec::new();
    for clause in value_defs {
        for binding in &clause.bindings {
            identifiers.push(binding.name.to_string());
            details.push(format!(
                "{} = {}",
                binding.name,
                relate_planner::expr_text(&binding.expr)
            ));
        }
    }
    let mut node = PlanNode::new(
        "Value",
        details.join(", "),
        identifiers,
        child.into_iter().collect(),
    );
    node.id = id;
    node
}

/// The recursive stage builder: `stage` is this stage's number in the
/// `NEXT` chain — the root of the chain is stage 1 and every `Next` child
/// introduces the stage one later, named in its details. One assembler
/// for every stage source ([`StageView`]): the statement's stages carry
/// their PROFILE records keyed `(stage, part, clause)`, a batched body's
/// pass `None` — the body runs inside the `CallSubquery` operator's
/// batch, so its work is that operator's record, never a
/// per-body-operator one (REL8-2047).
pub(super) fn stage_tree<S: StageView>(
    source: &S,
    pos: StagePos,
    metrics: Option<&ClauseMetricsMap>,
    stats: &dyn PlanStats,
    cursor: &mut BuildCursor,
) -> PlanNode {
    let mut node = match source.stage_shape() {
        StageShape::Single(part) => part_tree(part, pos, metrics, stats, cursor),
        StageShape::Union { all, parts } => {
            let mut node = PlanNode::new(
                if all { "UnionAll" } else { "Union" },
                format!("{} parts", parts.len()),
                Vec::new(),
                Vec::new(),
            );
            node.id = cursor.take_id();
            // The stage's own definitions stamp one node above the arms —
            // through the same layers value the part pipeline builds from
            // (the one "no definitions, no node, no id" rule,
            // [`ValueLayers::chain`]'s, ids reserved the same way), never
            // a second emptiness guard at the call site; each arm carries
            // its own layer alone (the union node holds the stage layer,
            // so the arms' stage slice is empty by shape).
            let stage_layer = ValueLayers {
                stage: source.value_defs(),
                part: &[],
            };
            let base = cursor.reserve(stage_layer.count());
            if let Some(defs_node) = stage_layer.chain(base, 0) {
                node.children.push(defs_node);
            }
            for (index, part) in parts.iter().enumerate() {
                node.children.push(part_tree(
                    *part,
                    StagePos {
                        part_index: index,
                        ..pos
                    },
                    metrics,
                    stats,
                    cursor,
                ));
            }
            node
        }
    };
    if let Some(next) = source.next_stage() {
        let mut next_node = PlanNode::new(
            "Next",
            format!("stage {}", pos.stage + 1),
            Vec::new(),
            Vec::new(),
        );
        next_node.id = cursor.take_id();
        next_node.children.push(stage_tree(
            next,
            StagePos::stage(pos.stage + 1),
            metrics,
            stats,
            cursor,
        ));
        node.children.push(next_node);
    }
    node
}

/// A part's two VALUE layers — the stage's definitions over the part's
/// own — as one ordered value: the id block the part reserves for them
/// and the node chain they build, so the pipeline allocates its ids once
/// and every id and node decision walks the same layer list.
struct ValueLayers<'a> {
    stage: &'a [ValueClause],
    part: &'a [ValueClause],
}

impl ValueLayers<'_> {
    /// The layers that stamp a node, outermost (the part's) first — the
    /// one emptiness walk every id and node decision below reads, so the
    /// block [`Self::count`] charges and the chain [`Self::chain`] builds
    /// cannot disagree about which layers take a slot.
    fn present(&self) -> Vec<&[ValueClause]> {
        [self.part, self.stage]
            .into_iter()
            .filter(|layer| !layer.is_empty())
            .collect()
    }

    /// How many id slots the layers reserve beside the part's clauses.
    fn count(&self) -> usize {
        self.present().len()
    }

    /// The layers as one chain: the part's definitions outermost, the
    /// stage's innermost — the run's two definition blocks in data-flow
    /// order, each node taking its id from its position in the same
    /// reserved block [`Self::count`] charged (the outermost layer takes
    /// the block's first slot, each inner layer the next), built
    /// innermost-first because a parent wraps its child.
    fn chain(&self, base: usize, clause_count: usize) -> Option<PlanNode> {
        let present = self.present();
        let mut chain = None;
        for (position, layer) in present.iter().enumerate().rev() {
            chain = Some(value_defs_node(
                layer,
                base + clause_count + position,
                chain,
            ));
        }
        chain
    }
}

/// Whether the clause immediately preceding `clause_index` carries an
/// output-row estimate (an initial node-only `MATCH` or an upstream `WITH`).
fn input_is_output(clauses: &[Clause], clause_index: usize) -> bool {
    let Some(prev_index) = clause_index.checked_sub(1) else {
        return false;
    };
    match &clauses[prev_index] {
        Clause::Match { patterns, .. } => {
            prev_index == 0 && patterns.iter().all(|path| path.rels.is_empty())
        }
        Clause::With { .. } => true,
        _ => false,
    }
}

/// Projection estimate for `clauses[clause_index]` when its immediate
/// upstream clause carries an output-sized estimate.
fn projection_estimate_for(
    clauses: &[Clause],
    clause_index: usize,
    chain: Option<&PlanNode>,
    var_labels: &relate_planner::VarLabelScope,
    stats: &dyn PlanStats,
) -> Option<super::estimate::PlanEstimate> {
    if !input_is_output(clauses, clause_index) {
        return None;
    }
    let input = chain.and_then(|child| child.estimate)?;
    super::estimate::projection_estimate(&clauses[clause_index], input, var_labels, stats)
}

/// The pipeline of one plan part: one node per clause, the projection
/// outermost, each earlier clause as the child of the one after it. The
/// part's clause ids are claimed as one block up front
/// (`reserve(part.len())`) and dealt backwards — the part's last clause
/// is its root, so clause `i` takes `base + (len - 1 - i)` — because the
/// chain is built child-first; the fused steps (virtual plan operators: a
/// seek-started MATCH's seek and per-hop `Expand` steps) and a batched
/// body's subtree take theirs as the build reaches them. The VALUE
/// definition layers ride after the chain child, so the pipeline's
/// data-flow child stays first (the wire's `input_rows` reads it). The
/// clause's operator-scoped notifications are staged under the node's id
/// in the same pass — never through a positional list zipped by a later
/// walk. The part's own [`PartView`] carries everything the pipeline
/// reads — clauses, both VALUE layers (its own and the stage's it runs
/// under), and the planner's strategy table for its `(part, clause)`
/// lookups — so no source parameter rides along.
pub(super) fn part_tree(
    part: PartView<'_>,
    pos: StagePos,
    metrics: Option<&ClauseMetricsMap>,
    stats: &dyn PlanStats,
    cursor: &mut BuildCursor,
) -> PlanNode {
    let layers = ValueLayers {
        stage: part.stage_value_defs,
        part: part.value_defs,
    };
    let base = cursor.reserve(part.clauses.len() + layers.count());
    let mut chain: Option<PlanNode> = layers.chain(base, part.clauses.len());
    let mut var_labels = relate_planner::VarLabelScope::default();
    for (clause_index, clause) in part.clauses.iter().enumerate() {
        let facts = clause_node(
            clause,
            part.plan.and_then(|plan| plan.match_strategy(clause_index)),
            stats,
        );
        let estimate = facts.estimate.or_else(|| {
            projection_estimate_for(
                part.clauses,
                clause_index,
                chain.as_ref(),
                &var_labels,
                stats,
            )
        });
        let mut node = PlanNode::new(
            facts.operator.name(),
            facts.details,
            facts.identifiers,
            Vec::new(),
        )
        .with_estimate_of(estimate)
        .with_warnings(facts.warnings)
        .with_metrics(
            metrics
                .and_then(|m| m.get(&(pos.stage, pos.part_index, clause_index)))
                .cloned(),
        );
        var_labels.advance(clause);
        node.id = base + (part.clauses.len() - 1 - clause_index);
        // LABS-1117: the store's static pattern-engine rung, stamped on a
        // MATCH operator so every EXPLAIN/PROFILE tree carries it.
        node.pattern_engine = facts.pattern_engine;
        // `EstimationMiss` (typed node warnings): derived beside the
        // metrics through the one derivation helper — the same 10x
        // policy the ratio cell's warning marker reads.
        if let Some(miss) = warning::estimation_miss_warning(
            node.estimated_rows(),
            node.metrics.as_ref().and_then(|m| m.rows),
        ) {
            node.warnings.push(miss);
        }
        // The input child's estimate, held while it is still the value it
        // means: the data-flow child is the `chain` node, and reading it
        // by name here keeps the eager-buffer notification independent of
        // the children vector's position.
        let input_rows = chain.as_ref().and_then(|child| child.estimated_rows());
        // The facts bundle is consumed field by field — nothing is taken
        // through a `&mut` escape: the notifications move out here and
        // are staged at the loop's end.
        let mut notifications = facts.notifications;
        attach_clause_children(&mut node, facts.fused, clause, chain.take(), stats, cursor);
        // The typed aggregation fact and the input child's estimate are
        // both in hand here, so the eager-buffer notification is staged
        // with the node instead of being re-derived by a tree walk.
        if matches!(facts.operator, ClauseOperator::EagerAggregation) {
            if let Some(notification) =
                notifications::eager_aggregation_notification(input_rows, node.id)
            {
                notifications.push(notification);
            }
        }
        cursor.stage(node.id, notifications);
        chain = Some(node);
    }
    chain.expect("part has a clause")
}

/// Attach a clause node's children in the one order the pipeline and the
/// wire contract require: the data-flow child first (the previous clause's
/// subtree — the wire's input-rows fact reads it), then the fused MATCH's
/// virtual steps, then the clause's body queries (a `CALL { … }` body, a
/// conditional's branches). The position rule lives here once, so `part_tree`'s loop stays
/// the per-clause assembly and the eager-buffer notification can read the
/// input child's estimate by name rather than through the children
/// vector.
fn attach_clause_children(
    node: &mut PlanNode,
    fused: Option<super::fused::FusedBreakdown>,
    clause: &Clause,
    chain: Option<PlanNode>,
    stats: &dyn PlanStats,
    cursor: &mut BuildCursor,
) {
    // Each earlier clause becomes the child of its successor, so data
    // flows bottom-up like Neo4j's plan (scans deepest, `ProduceResults`
    // on top).
    if let Some(child) = chain {
        node.children.push(child);
    }
    // Virtual plan operators: the fused MATCH's breakdown steps, behind
    // the chain child, fused into this node.
    if let Some(breakdown) = fused {
        node.children.extend(fused::build_children(
            breakdown,
            cursor,
            node.id,
            node.metrics.clone(),
        ));
    }
    // ADR-0681 and ADR-0901: a `CALL { … }` body's operators and a
    // conditional's branch queries ride as the node's plan children,
    // behind the pipeline's data-flow child — each body's own stages
    // through the same [`stage_tree`] assembler, with no records of its
    // own, so EXPLAIN and PROFILE both show what the clause runs.
    for body in clause.plan_body_queries() {
        let body_node =
            stage_tree(body, StagePos::stage(1), None, stats, cursor).with_body(node.id);
        node.children.push(body_node);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{stage_tree, StagePos};
    use crate::plan_node::fixtures::seeking;
    use crate::plan_node::BuildCursor;

    /// The fixture tree a planned statement builds: `stage_tree` over the
    /// planned query, no `Database` — the engine-level EXPLAIN/PROFILE
    /// renderings of these shapes are the integration suite's subject
    /// (`tests/integration/gql_value.rs` and `gql_value_plan_shape.rs`).
    fn tree_of(cypher: &str) -> super::PlanNode {
        let query = relate_front::parse_and_lower(cypher).unwrap();
        let plan = relate_planner::plan(query, &mut |_| false).unwrap();
        let stats = seeking(&[("Person", 2)], &[], &[], BTreeMap::new());
        let mut cursor = BuildCursor::default();
        stage_tree(&plan, StagePos::stage(1), None, &stats, &mut cursor)
    }

    /// The id contract: a tree whose ids already are the pre-order
    /// numbering `assign_ids` would stamp — the one invariant every
    /// fixture below asserts beside its shape.
    fn assert_preorder_ids(root: &super::PlanNode) {
        let mut renumbered = root.clone();
        renumbered.assign_ids();
        assert_eq!(*root, renumbered);
    }

    /// The single-part pipeline: the definitions stamp one `Value` node
    /// as the scan's data-flow child, its binding names the identifiers
    /// and one `name = expr` detail per binding.
    #[test]
    fn a_single_part_stamps_its_value_layer_under_the_pipeline() {
        let root = tree_of("VALUE minAge = 30 MATCH (n:Person) WHERE n.age > minAge RETURN n.name");
        assert_preorder_ids(&root);
        assert_eq!(root.operator, "ProduceResults");
        let scan = &root.children[0];
        assert_eq!(scan.operator, "NodeByLabelScan");
        let val = &scan.children[0];
        assert_eq!(val.operator, "Value");
        assert_eq!(val.identifiers, vec!["minAge"]);
        assert_eq!(val.details, "minAge = 30");
    }

    /// The UNION shapes: a stage-level definition stamps one node above
    /// the arms; a brace-isolated arm carries its own alone, and the
    /// nested-brace form layers the part's over the stage's.
    #[test]
    fn union_stages_stamp_stage_level_and_per_arm_value_nodes() {
        let stage_level = tree_of("VALUE x = 1 RETURN x UNION RETURN x");
        assert_preorder_ids(&stage_level);
        assert_eq!(stage_level.operator, "Union");
        assert_eq!(stage_level.children[0].operator, "Value");
        assert_eq!(stage_level.children[0].identifiers, vec!["x"]);
        assert_eq!(stage_level.children.len(), 3);

        let arms = tree_of("{ VALUE x = 1 RETURN x } UNION { VALUE x = 2 RETURN x }");
        assert_preorder_ids(&arms);
        assert_eq!(arms.operator, "Union");
        assert_eq!(arms.children.len(), 2);
        assert_eq!(arms.children[0].children[0].operator, "Value");
        assert_eq!(arms.children[0].children[0].details, "x = 1");
        assert_eq!(arms.children[1].children[0].operator, "Value");
        assert_eq!(arms.children[1].children[0].details, "x = 2");

        let nested = tree_of("VALUE x = 1 { VALUE y = 2 RETURN x, y }");
        assert_preorder_ids(&nested);
        assert_eq!(nested.operator, "ProduceResults");
        assert_eq!(nested.children[0].operator, "Value");
        assert_eq!(nested.children[0].identifiers, vec!["y"]);
        assert_eq!(nested.children[0].children[0].operator, "Value");
        assert_eq!(nested.children[0].children[0].identifiers, vec!["x"]);
    }
}
