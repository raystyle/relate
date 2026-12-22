//! The structured query plan wire form (ADR-0344/0345): the typed plan
//! node accessor and the plan contract the presentation and the engine's
//! warning construction read (ADR-0400 — the table layout itself lives
//! with its one consumer in the formatter) — one spelling so no surface
//! can drift from the wire form it reads. The key vocabulary lives in its
//! own module (`plan_keys.rs`), and the typed warning vocabulary beside it
//! (LABS-461: `plan_warning.rs`), parsed here by the node accessor.

use super::plan_args::{
    metric_group_ints, metric_group_required, metric_i64, metric_u64, optional_bool,
    optional_fraction, optional_int, vocabulary_name,
};
use super::plan_keys;
use super::plan_metrics_wire::{
    KernelRungWire, PlanExpandIntoWire, PlanFrontierWire, PlanFulltextScanWire, PlanHashJoinWire,
    PlanInTxWire, PlanMetricsWire, PlanPhasesWire, PlanProfiledFacts, PlanReadsWire, PlanStartWire,
    PlanVectorScanWire,
};
use super::plan_warning::PlanWarning;
use crate::CypherValue;

// ---------------------------------------------------------------------------
// Structured query plan wire form (ADR-0344/0345)
// ---------------------------------------------------------------------------

/// The one spelling of a plan column's unavailable value, shared by every
/// presentation of the plan table (the engine renderer and the surfaces'
/// table layout) so "column not produced" renders identically everywhere.
pub const PLAN_UNAVAILABLE: &str = "-";

// The PROFILE metric-wire family — the rung enum, the metric set, the
// read-kind/phase/start/frontier/IN-TRANSACTIONS shapes it composes, and
// the profiled-facts presentation bundle — lives in its own module
// beside this one (`plan_metrics_wire.rs`, REL8-2047's split), like the
// fused-child, memo and warning shapes; the node wire form below reads
// it here.

/// A node's row estimate and the planner ladder level behind it (ADR-0708).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowEstimate {
    pub rows: i64,
    pub provenance: crate::wire::EstimateProvenance,
}

/// Mutually exclusive execution role of a plan wire node.
#[derive(Clone, Debug, PartialEq)]
pub enum PlanNodeRole {
    /// An executed pipeline operator, carrying PROFILE metrics when profiled.
    Executed {
        metrics: Option<Box<PlanMetricsWire>>,
    },
    /// A display-only fused virtual breakdown child of its parent operator.
    FusedChild(super::plan_fused::FusedChildWire),
    /// The root of a batched `CALL { … } IN TRANSACTIONS` body subtree.
    BatchedBody { parent: i64 },
}

/// The typed view of one structured-plan wire node (ADR-0344/0345): the
/// producer (`relate`'s `PlanNode::to_value`) emits exactly this
/// shape, so this accessor states the invariants instead of tolerating
/// misses — a malformed plan fails loudly rather than silently dropping
/// a row or shifting cells into the wrong column.
pub struct PlanNodeWire<'a> {
    pub operator_type: &'a str,
    pub id: i64,
    pub details: &'a str,
    /// The planner estimate and its provenance (ADR-0708), present together or absent.
    pub estimate: Option<RowEstimate>,
    /// The node's execution role (executed operator, fused child, or batched body).
    pub role: PlanNodeRole,
    /// The node's args map, validated by the accessor (a map, present): a
    /// consumer reshaping the node (the HTTP Query API v2 plan) reads its
    /// display and identity entries from here rather than re-matching the
    /// raw map, so the invariant is stated once.
    pub args: &'a crate::IndexMap<String, CypherValue>,
    /// The identifier names the operator introduces, validated as strings
    /// at the accessor: the producer always emits the key as a list of
    /// strings, so a miss, a non-list or a non-string element is a
    /// wire-contract break that fails loudly here — the one place the
    /// invariant lives, never a per-consumer element check.
    pub identifiers: Vec<&'a str>,
    /// The child nodes' raw wire values — the consumer recurses through
    /// [`plan_node_wire`] itself, so the typed view stays shallow.
    pub children: &'a [CypherValue],
    /// The typed warnings the node carries (typed node warnings): parsed
    /// into the one [`PlanWarning`] vocabulary — an entry outside it (or
    /// a payload shape its variant does not carry) is a wire-contract
    /// break that fails loudly at the accessor, never a silently
    /// dropped warning.
    pub warnings: Vec<PlanWarning>,
    /// Statement-wide peak working-set logical bytes across all operators
    /// (ADR-0871): present on the root PROFILE node when nonzero.
    pub statement_peak_working_set_bytes: Option<i64>,
}

impl PlanNodeWire<'_> {
    /// The operator's id as the width the notification side stamps
    /// (`Notification::operator_id`): the wire carries the engine's `usize`
    /// `PlanNode.id` as an `i64` (narrowed by the saturating `metric_i64`
    /// on serialize), so this is the one place the join key is widened
    /// back. A negative id is a wire-contract break and fails loudly, like
    /// the accessor's other non-negative integer fields — never a silent
    /// wrap that drops the operator's warnings.
    pub(crate) fn operator_id(&self) -> usize {
        usize::try_from(self.id).expect("plan wire Id is non-negative (ADR-0345)")
    }
}

/// The `planner-impl` value every surface sends (ADR-0357): this engine's
/// own planner, named honestly — never Neo4j's `IDP`/`COST`, which would
/// claim a planner this engine does not run.
pub const NEO4J_PLANNER_IMPL: &str = "relate";

/// The Cypher language version the plan's `version` arg and the
/// representation header report (ADR-0882): the language the statement ran
/// under. The engine runs one — Cypher 25 (ADR-0002) — and refuses a
/// `CYPHER 5` preamble, so the one constant is the whole truth; the
/// language version, not a product version.
pub const CYPHER_VERSION: &str = "25";

fn reject_profile_only_keys(args: &crate::IndexMap<String, CypherValue>, extra: &[&str]) {
    for key in extra.iter().copied().chain(
        plan_keys::PROFILE_ONLY_GROUPS
            .iter()
            .flat_map(|g| g.iter().copied()),
    ) {
        if args.contains_key(key) {
            panic!("plan wire {key} rides only on a PROFILE node");
        }
    }
}

fn decode_metric_group<const N: usize, T: Default>(
    args: &crate::IndexMap<String, CypherValue>,
    keys: [&'static str; N],
    build: impl FnOnce([i64; N]) -> T,
) -> T {
    metric_group_ints(args, keys).map(build).unwrap_or_default()
}

fn decode_start(args: &crate::IndexMap<String, CypherValue>) -> Option<PlanStartWire> {
    let element = optional_int(args, plan_keys::START_ELEMENT);
    let backward = optional_bool(args, plan_keys::START_BACKWARD);
    let reason = vocabulary_name(
        args,
        plan_keys::START_REASON,
        &plan_keys::REASONS,
        "LABS-369",
    );
    match (element, backward, reason) {
        (None, None, None) => None,
        (Some(element), Some(backward), Some(reason)) => Some(PlanStartWire {
            element,
            backward,
            reason,
        }),
        (element, backward, reason) => panic!(
            "plan wire {}, {} and {} are emitted together (LABS-369), got \
             element={element:?} backward={backward:?} reason={reason:?}",
            plan_keys::START_ELEMENT,
            plan_keys::START_BACKWARD,
            plan_keys::START_REASON
        ),
    }
}

fn decode_kernel(args: &crate::IndexMap<String, CypherValue>) -> Option<KernelRungWire> {
    let hops = optional_int(args, plan_keys::KERNEL_HOPS);
    match (args.get(plan_keys::KERNEL_RUNG), hops) {
        (None, None) => None,
        (Some(CypherValue::Str(name)), Some(hops)) if name == KernelRungWire::CHAIN => {
            Some(KernelRungWire::Chain { hops })
        }
        (Some(CypherValue::Str(name)), None) if name == KernelRungWire::CHAIN => panic!(
            "plan wire {} is a non-negative integer when {} is {} (LABS-1117), got None",
            plan_keys::KERNEL_HOPS,
            plan_keys::KERNEL_RUNG,
            KernelRungWire::CHAIN
        ),
        (Some(CypherValue::Str(name)), None) => Some(
            KernelRungWire::payload_free_from_name(name).unwrap_or_else(|| {
                panic!(
                    "plan wire {} is one of {:?} (LABS-1117), got {name:?}",
                    plan_keys::KERNEL_RUNG,
                    plan_keys::KERNEL_RUNGS
                )
            }),
        ),
        (rung, Some(hops)) => panic!(
            "plan wire {} rides only the {} rung (LABS-1117), got rung={rung:?} hops={hops}",
            plan_keys::KERNEL_HOPS,
            KernelRungWire::CHAIN
        ),
        (other, None) => panic!(
            "plan wire {} is a string when present (LABS-1117), got value={other:?}",
            plan_keys::KERNEL_RUNG
        ),
    }
}

fn decode_batched(args: &crate::IndexMap<String, CypherValue>) -> bool {
    match args.get(plan_keys::BATCHED) {
        None => false,
        Some(CypherValue::Bool(true)) => true,
        other => panic!(
            "plan wire {} is true when present (ADR-0468, LABS-359), got value={other:?}",
            plan_keys::BATCHED
        ),
    }
}

fn decode_frontier(args: &crate::IndexMap<String, CypherValue>) -> PlanFrontierWire {
    let ints = metric_group_ints(args, plan_keys::FRONTIER_GROUP_KEYS);
    let fraction = optional_fraction(args, plan_keys::FRONTIER_BUDGET_FRACTION);
    match (ints, fraction) {
        (None, None) => PlanFrontierWire::default(),
        (
            Some(
                [edge_visits, levels, endpoints, cells, memo_hits, memo_misses, representative_proofs, search_proven, search_disproven, declined_exhausted],
            ),
            Some(budget_fraction),
        ) => PlanFrontierWire {
            edge_visits,
            levels,
            endpoints,
            cells,
            memo_hits,
            memo_misses,
            representative_proofs,
            search_proven,
            search_disproven,
            declined_exhausted,
            budget_fraction,
        },
        (ints, fraction) => panic!(
            "plan wire {}..{} are non-negative integers emitted together with {} \
             (ADR-0478, ADR-0516), got ints={ints:?} fraction={fraction:?}",
            plan_keys::FRONTIER_EDGES,
            plan_keys::FRONTIER_DECLINED_EXHAUSTED,
            plan_keys::FRONTIER_BUDGET_FRACTION
        ),
    }
}

fn decode_executed_metrics(
    args: &crate::IndexMap<String, CypherValue>,
) -> Option<Box<PlanMetricsWire>> {
    let Some([time_ns, db_hits, memory_bytes, expression_built_bytes]) =
        metric_group_ints(args, plan_keys::METRIC_BLOCK_REQUIRED)
    else {
        assert!(
            optional_int(args, plan_keys::ROWS).is_none(),
            "plan wire {} rides the PROFILE metric block, got it without the block (ADR-0866)",
            plan_keys::ROWS
        );
        reject_profile_only_keys(args, &plan_keys::PHASES_AND_READS_KEYS);
        return None;
    };
    let rows = optional_int(args, plan_keys::ROWS);
    let [seek_ns, walk_ns] = metric_group_required(args, plan_keys::PHASE_KEYS);
    let [hops, neighbor_walks, node_reads] = metric_group_required(args, plan_keys::READ_KIND_KEYS);
    Some(Box::new(PlanMetricsWire {
        rows,
        time_ns,
        db_hits,
        memory_bytes,
        expression_built_bytes,
        peak_working_set_bytes: optional_int(args, plan_keys::PEAK_WORKING_SET_BYTES).unwrap_or(0),
        reads: PlanReadsWire {
            hops,
            neighbor_walks,
            node_reads,
        },
        phases: PlanPhasesWire { seek_ns, walk_ns },
        start: decode_start(args),
        kernel: decode_kernel(args),
        batched: decode_batched(args),
        zone_skips: optional_int(args, plan_keys::ZONE_SKIPS).unwrap_or(0),
        frontier: decode_frontier(args),
        frontier_decline: vocabulary_name(
            args,
            plan_keys::FRONTIER_DECLINE_REASON,
            &plan_keys::DECLINE_REASONS,
            "ADR-0516",
        ),
        memo: super::plan_memo::memo_group(args),
        intx: decode_metric_group(args, plan_keys::IN_TX_GROUP_KEYS, PlanInTxWire::from_group),
        expand_into: decode_metric_group(
            args,
            plan_keys::EXPAND_INTO_GROUP_KEYS,
            PlanExpandIntoWire::from_group,
        ),
        hash_join: decode_metric_group(
            args,
            plan_keys::HASH_JOIN_GROUP_KEYS,
            PlanHashJoinWire::from_group,
        ),
        vector_scan: decode_metric_group(
            args,
            plan_keys::VECTOR_SCAN_GROUP_KEYS,
            PlanVectorScanWire::from_group,
        ),
        fulltext_scan: decode_metric_group(
            args,
            plan_keys::FULLTEXT_SCAN_GROUP_KEYS,
            PlanFulltextScanWire::from_group,
        ),
        combine: super::plan_combine::combine_group(args),
    }))
}

fn decode_role(args: &crate::IndexMap<String, CypherValue>) -> PlanNodeRole {
    let fused = super::plan_fused::fused_child(args);
    let body_of = optional_int(args, plan_keys::BODY_OF);
    match (fused, body_of) {
        (Some(_), Some(_)) => panic!(
            "plan wire node carries both {} and {}: a node has one role",
            plan_keys::FUSED_INTO,
            plan_keys::BODY_OF
        ),
        (Some(fused), None) => {
            reject_profile_only_keys(args, &[]);
            PlanNodeRole::FusedChild(fused)
        }
        (None, Some(parent)) => {
            for key in plan_keys::METRIC_BLOCK_KEYS.iter() {
                if args.contains_key(*key) {
                    panic!(
                        "plan wire node carries {} beside {} (REL8-2047): a batched \
                         body operator's work is its CallSubquery parent's batch \
                         record, so it never carries the metric block",
                        key,
                        plan_keys::BODY_OF
                    );
                }
            }
            reject_profile_only_keys(args, &plan_keys::PHASES_AND_READS_KEYS);
            PlanNodeRole::BatchedBody { parent }
        }
        (None, None) => PlanNodeRole::Executed {
            metrics: decode_executed_metrics(args),
        },
    }
}

/// Read one plan wire node (ADR-0344/0345). Panics on a malformed node —
/// the wire form is engine-produced and invariant-bound, so a deviation
/// is an engine contract break, kept loud like every other boundary here.
pub fn plan_node_wire(value: &CypherValue) -> PlanNodeWire<'_> {
    let CypherValue::Map(node) = value else {
        panic!("plan wire node is a map, got {value:?}")
    };
    let operator_type = match node.get(plan_keys::OPERATOR_TYPE) {
        Some(CypherValue::Str(op)) => op.as_str(),
        other => panic!(
            "plan wire node carries a string {} (ADR-0345), got {other:?}",
            plan_keys::OPERATOR_TYPE
        ),
    };
    let args = match node.get(plan_keys::ARGS) {
        Some(CypherValue::Map(args)) => args,
        other => panic!(
            "plan wire node carries a map {} (ADR-0345), got {other:?}",
            plan_keys::ARGS
        ),
    };
    let id = match args.get(plan_keys::ID) {
        Some(CypherValue::Int(id)) => *id,
        other => panic!(
            "plan wire node carries an integer {} (ADR-0345), got {other:?}",
            plan_keys::ID
        ),
    };
    let details = match args.get(plan_keys::DETAILS) {
        Some(CypherValue::Str(details)) => details.as_str(),
        other => panic!(
            "plan wire node carries a string {} (ADR-0345), got {other:?}",
            plan_keys::DETAILS
        ),
    };
    let estimate = match (
        optional_int(args, plan_keys::ESTIMATED_ROWS),
        args.get(plan_keys::ESTIMATE_PROVENANCE),
    ) {
        (None, None) => None,
        (Some(rows), None) => panic!(
            "plan wire node carries {} only with {} (ADR-0708), got {rows} alone",
            plan_keys::ESTIMATED_ROWS,
            plan_keys::ESTIMATE_PROVENANCE
        ),
        (Some(rows), Some(CypherValue::Str(name))) => Some(RowEstimate {
            rows,
            provenance: crate::wire::EstimateProvenance::from_name(name.as_str()).unwrap_or_else(
                || {
                    panic!(
                        "plan wire node carries a known {} (ADR-0708), got {name:?}",
                        plan_keys::ESTIMATE_PROVENANCE
                    )
                },
            ),
        }),
        (estimate, other) => panic!(
            "plan wire node carries {} only with {} as a string (ADR-0708), got {other:?} beside {estimate:?}",
            plan_keys::ESTIMATE_PROVENANCE,
            plan_keys::ESTIMATED_ROWS
        ),
    };
    let role = decode_role(args);
    let statement_peak_working_set_bytes =
        optional_int(args, plan_keys::STATEMENT_PEAK_WORKING_SET_BYTES);
    let children = match node.get(plan_keys::CHILDREN) {
        None => &[],
        Some(CypherValue::List(children)) => children.as_slice(),
        other => panic!(
            "plan wire {} is a list when present (ADR-0345), got {other:?}",
            plan_keys::CHILDREN
        ),
    };
    let warnings = match node.get(plan_keys::WARNINGS) {
        None => Vec::new(),
        Some(CypherValue::List(items)) => items
            .iter()
            .map(|item| {
                let CypherValue::Map(warning) = item else {
                    panic!(
                        "plan wire {} entries are warning maps, got {item:?}",
                        plan_keys::WARNINGS
                    )
                };
                let name = match warning.get(plan_keys::WARNING_NAME) {
                    Some(CypherValue::Str(name)) => name.as_str(),
                    other => panic!(
                        "plan wire warning {} is a string, got {other:?}",
                        plan_keys::WARNING_NAME
                    ),
                };
                let index = match warning.get(plan_keys::WARNING_INDEX) {
                    None => None,
                    Some(CypherValue::Str(index)) => Some(index.as_str()),
                    other => panic!(
                        "plan wire warning {} is a string when present, got {other:?}",
                        plan_keys::WARNING_INDEX
                    ),
                };
                PlanWarning::from_wire_parts(name, index).unwrap_or_else(|| {
                    panic!(
                        "plan wire warnings come from the typed vocabulary \
                         (ADR-0344 typed node warnings) with the payload shape \
                         their variant carries, got {name:?}"
                    )
                })
            })
            .collect(),
        other => panic!(
            "plan wire {} is a list of warning maps when present, got {other:?}",
            plan_keys::WARNINGS
        ),
    };
    let identifiers: Vec<&str> = match node.get(plan_keys::IDENTIFIERS) {
        Some(CypherValue::List(identifiers)) => identifiers
            .iter()
            .map(|identifier| match identifier {
                CypherValue::Str(name) => name.as_str(),
                other => panic!(
                    "a plan wire node's {} element is a string (ADR-0345), got {other:?}",
                    plan_keys::IDENTIFIERS
                ),
            })
            .collect(),
        other => panic!(
            "plan wire node carries a list {} (ADR-0345), got {other:?}",
            plan_keys::IDENTIFIERS
        ),
    };
    PlanNodeWire {
        operator_type,
        id,
        details,
        estimate,
        role,
        args,
        identifiers,
        children,
        warnings,
        statement_peak_working_set_bytes,
    }
}

/// The one subtree-total pass (cumulative vs self): every node's own
/// elapsed time plus every descendant's, saturated through the metric
/// width policy — ONE walk over the tree, keyed by the node's pre-order
/// id, so the table's walk and the agent document's walk read the same
/// map instead of each re-folding its subtree (one policy, one spelling).
/// Reads the typed accessor (the same validation every other consumer
/// takes), so a malformed tree fails loudly here rather than silently
/// summing partial subtrees.
pub fn plan_subtree_totals(plan: &CypherValue) -> crate::IndexMap<i64, i64> {
    let mut totals = crate::IndexMap::new();
    subtree_total_into(plan, &mut totals);
    totals
}

/// The pass's recursion: a node's own time plus its children's totals,
/// inserted under the node's id and returned as the parent's summand —
/// the saturation lands once per node (`metric_i64` into the map), never
/// an i64→u64→u128 round-trip on the way up.
fn subtree_total_into(plan: &CypherValue, totals: &mut crate::IndexMap<i64, i64>) -> u128 {
    let node = plan_node_wire(plan);
    let own = node
        .metrics()
        .map_or(0u128, |m| metric_u64(m.time_ns) as u128);
    let children = node
        .children
        .iter()
        .map(|child| subtree_total_into(child, totals))
        .fold(0u128, u128::saturating_add);
    let sum = own.saturating_add(children);
    totals.insert(node.id, metric_i64(sum));
    sum
}

/// A metrics-carrying node's presentation bundle, read from the totals
/// map — the ONE spelling of the pairing's contract ("the map covers
/// every walked node"), so the table's walk and the agent document's
/// walk cannot each re-state the lookup, and a third consumer inherits
/// it instead of cloning the panic.
pub fn profiled_facts(
    metrics: PlanMetricsWire,
    totals: &crate::IndexMap<i64, i64>,
    id: i64,
) -> PlanProfiledFacts {
    PlanProfiledFacts {
        metrics,
        total_time_ns: *totals
            .get(&id)
            .unwrap_or_else(|| panic!("the totals map covers every walked node, id {id}")),
    }
}

impl<'a> PlanNodeWire<'a> {
    /// The operator's PROFILE metrics, present only on profiled executed nodes.
    pub fn metrics(&self) -> Option<&PlanMetricsWire> {
        match &self.role {
            PlanNodeRole::Executed { metrics } => metrics.as_deref(),
            PlanNodeRole::FusedChild(_) | PlanNodeRole::BatchedBody { .. } => None,
        }
    }

    /// The node's input-row count (LABS-343's structural fact): the first
    /// child's produced rows — the bottom-up nesting puts each earlier
    /// clause under the one it feeds. `None` for both absent cases: the
    /// node has no input child (the statement's one seed row), or the
    /// input child's rows were not counted (ADR-0866: absent means
    /// unmeasured; an unexecuted `EXPLAIN` child included). The one
    /// spelling, read by the plan walk and the flag fold alike.
    pub fn input_rows(&self) -> Option<u64> {
        self.executed_children()
            .next()
            .and_then(|child| child.metrics().and_then(|m| m.rows.map(metric_u64)))
    }

    /// Whether this node is an executed child of its parent — the one
    /// child-role rule both walks read. Two child roles are skipped: a
    /// display-only fused breakdown step (ADR-0622), whose measured pair
    /// is a phase of the fused parent's clause totals, and a batched
    /// `CALL { … } IN TRANSACTIONS` body's operator root (REL8-2047),
    /// whose work is the `CallSubquery` operator's batch record.
    pub fn is_executed_child(&self) -> bool {
        matches!(self.role, PlanNodeRole::Executed { .. })
    }

    /// The node's executed children: every child
    /// [`Self::is_executed_child`] admits — the one skip policy, so a
    /// walk reading executed operators or their PROFILE metrics never
    /// counts a display-only fused step or a batched body's operators a
    /// second time.
    pub fn executed_children(&self) -> impl Iterator<Item = PlanNodeWire<'a>> + 'a {
        self.children
            .iter()
            .map(plan_node_wire)
            .filter(|child| child.is_executed_child())
    }
}

#[cfg(test)]
#[path = "plan_wire/tests.rs"]
mod tests;
