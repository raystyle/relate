//! Unified cross-slot scalar comparison predicate over `&[NodeId]` frames.
//!
//! One canonical representation, parser, and guarded/overlay evaluator shared
//! by WCOJ (`exec/join/intersect`), `MorselPipeline` (`exec/morsel_cross_filter`
//! + `exec/kernels/matcher`), and `ms_bfs::distinct_fold`.

use relate_core::{CancelToken, NodeId, Result, Value};
use relate_ir::{var_prop_named, BinaryOp, Expr, UnaryOp};
use relate_names::{NamedToken, PropKeyId, SmallName, Token};

use crate::eval::{binary_pure, unary_plain_call};
use crate::graph::NodeReadGuard;
use crate::overlay::ExecGraph;
use crate::store::ValueRef;

/// The 6 comparison operators supported by cross-slot node predicates.
/// Non-comparison operators (`IN`, `STARTS WITH`, `ENDS WITH`, `CONTAINS`,
/// `=~`) are declined at compile time to the general evaluator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SlotCmpOp {
    Eq,
    Neq,
    Lt,
    Lte,
    Gt,
    Gte,
}

impl SlotCmpOp {
    #[inline]
    pub(crate) const fn from_binary(op: BinaryOp) -> Option<Self> {
        match op {
            BinaryOp::Eq => Some(Self::Eq),
            BinaryOp::Neq => Some(Self::Neq),
            BinaryOp::Lt => Some(Self::Lt),
            BinaryOp::Lte => Some(Self::Lte),
            BinaryOp::Gt => Some(Self::Gt),
            BinaryOp::Gte => Some(Self::Gte),
            _ => None,
        }
    }

    #[inline]
    pub(crate) const fn flip(self) -> Self {
        match self {
            Self::Eq => Self::Eq,
            Self::Neq => Self::Neq,
            Self::Lt => Self::Gt,
            Self::Lte => Self::Gte,
            Self::Gt => Self::Lt,
            Self::Gte => Self::Lte,
        }
    }

    #[inline]
    pub(crate) const fn negate(self) -> Self {
        match self {
            Self::Eq => Self::Neq,
            Self::Neq => Self::Eq,
            Self::Lt => Self::Gte,
            Self::Lte => Self::Gt,
            Self::Gt => Self::Lte,
            Self::Gte => Self::Lt,
        }
    }

    #[inline]
    pub(crate) const fn as_binary(self) -> BinaryOp {
        match self {
            Self::Eq => BinaryOp::Eq,
            Self::Neq => BinaryOp::Neq,
            Self::Lt => BinaryOp::Lt,
            Self::Lte => BinaryOp::Lte,
            Self::Gt => BinaryOp::Gt,
            Self::Gte => BinaryOp::Gte,
        }
    }

    #[inline]
    pub(crate) const fn matches_ord(self, ord: std::cmp::Ordering) -> bool {
        use std::cmp::Ordering;
        match self {
            Self::Eq => matches!(ord, Ordering::Equal),
            Self::Neq => !matches!(ord, Ordering::Equal),
            Self::Lt => matches!(ord, Ordering::Less),
            Self::Lte => !matches!(ord, Ordering::Greater),
            Self::Gt => matches!(ord, Ordering::Greater),
            Self::Gte => !matches!(ord, Ordering::Less),
        }
    }

    #[inline]
    pub(crate) fn matches_id(self, a: NodeId, b: NodeId) -> bool {
        self.matches_ord(a.cmp(&b))
    }
}

/// One operand of a cross-slot comparison over bound node slots.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SlotOperand {
    /// `<var>.<prop>` — resolved property read.
    Prop(NamedToken<PropKeyId>),
    /// `id(<var>)` — internal node id (`Value::Int(node_id)`).
    Id,
    /// `<var>` — bare node identity (`=` / `<>` against another `Node` only).
    Node,
    /// `elementId(<var>)` — element-id identity (`=` / `<>` against another `ElementId` only).
    ElementId,
}

impl SlotOperand {
    #[inline]
    pub(crate) fn is_prop(&self) -> bool {
        matches!(self, Self::Prop(_))
    }

    #[inline]
    pub(crate) fn prop_guard_ready(&self) -> bool {
        match self {
            Self::Prop((_, Token::Unresolved)) => false,
            Self::Prop((_, Token::Id(_) | Token::Absent))
            | Self::Id
            | Self::Node
            | Self::ElementId => true,
        }
    }
}

/// Canonical two-slot scalar comparison predicate (`slot_a <= slot_b`) over
/// bound `NodeId` slots: `lhs(slot_a) <op> rhs(slot_b)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SlotPred {
    pub(crate) slot_a: usize,
    pub(crate) lhs: SlotOperand,
    pub(crate) op: SlotCmpOp,
    pub(crate) slot_b: usize,
    pub(crate) rhs: SlotOperand,
}

impl SlotPred {
    /// Parse a cross-slot binary comparison (including `NOT` wrappers over
    /// non-null identity forms) into a normalized `SlotPred` with
    /// `slot_a <= slot_b`.
    ///
    /// When `require_distinct_slots` is `true`, predicates comparing two
    /// operands of the same slot (`slot_a == slot_b`) return `None` (leaving
    /// single-node predicates to `NodeBytecode`).
    pub(crate) fn compile(
        expr: &Expr,
        require_distinct_slots: bool,
        resolve_slot: impl Fn(&SmallName) -> Option<usize>,
    ) -> Option<Self> {
        let mut inner = expr;
        let mut negated = false;
        while let Expr::Unary {
            op: UnaryOp::Not,
            expr: sub,
        } = inner
        {
            negated = !negated;
            inner = sub.as_ref();
        }

        let Expr::Binary { op, left, right } = inner else {
            return None;
        };
        let base_op = SlotCmpOp::from_binary(*op)?;
        let (l_slot, l_op) = parse_slot_operand(left, &resolve_slot)?;
        let (r_slot, r_op) = parse_slot_operand(right, &resolve_slot)?;

        if require_distinct_slots && l_slot == r_slot {
            return None;
        }

        // `NOT (a.prop < b.prop)` is NOT equivalent to `a.prop >= b.prop` under
        // Cypher 3-valued logic when either property is missing/null; only
        // non-null node-identity / `id()` forms can fold `NOT` into `negate()`.
        if negated && (l_op.is_prop() || r_op.is_prop()) {
            return None;
        }

        // Bare-node and `elementId()` identity each only support `=` / `<>`
        // against the exact same identity form (never `id(a) <> b`, `a = elementId(b)`,
        // or `a < b`).
        match (&l_op, &r_op) {
            (SlotOperand::Node, SlotOperand::Node)
            | (SlotOperand::ElementId, SlotOperand::ElementId) => {
                if !matches!(base_op, SlotCmpOp::Eq | SlotCmpOp::Neq) {
                    return None;
                }
            }
            (SlotOperand::Node | SlotOperand::ElementId, _)
            | (_, SlotOperand::Node | SlotOperand::ElementId) => return None,
            _ => {}
        }

        let cmp_op = if negated { base_op.negate() } else { base_op };
        if l_slot <= r_slot {
            Some(Self {
                slot_a: l_slot,
                lhs: l_op,
                op: cmp_op,
                slot_b: r_slot,
                rhs: r_op,
            })
        } else {
            Some(Self {
                slot_a: r_slot,
                lhs: r_op,
                op: cmp_op.flip(),
                slot_b: l_slot,
                rhs: l_op,
            })
        }
    }

    /// Whether both operands are pure node-id comparisons (`Node` or `Id`) with
    /// zero store reads or locks required.
    #[inline]
    pub(crate) fn is_id_only(&self) -> bool {
        !self.lhs.is_prop() && !self.rhs.is_prop()
    }

    /// Whether either operand reads a node property.
    #[inline]
    pub(crate) fn has_prop(&self) -> bool {
        self.lhs.is_prop() || self.rhs.is_prop()
    }

    /// Whether every property operand carries a resolved or absent token so it
    /// can be read lock-free under `NodeReadGuard`.
    #[inline]
    pub(crate) fn prop_guard_ready(&self) -> bool {
        self.lhs.prop_guard_ready() && self.rhs.prop_guard_ready()
    }

    /// Whether this predicate is an exact node-identity inequality (`a <> b` /
    /// `id(a) <> id(b)` / `elementId(a) <> elementId(b)`) between `x` and `y`.
    #[inline]
    pub(crate) fn is_node_neq_pair(&self, x: usize, y: usize) -> bool {
        let (lo, hi) = if x <= y { (x, y) } else { (y, x) };
        self.is_id_only() && self.op == SlotCmpOp::Neq && self.slot_a == lo && self.slot_b == hi
    }

    /// Shift both slot indices through `shift`, returning a new `SlotPred` with
    /// normalized `slot_a <= slot_b`.
    pub(crate) fn shift_slots(&self, shift: &impl Fn(usize) -> Result<usize>) -> Result<Self> {
        let a = shift(self.slot_a)?;
        let b = shift(self.slot_b)?;
        if a <= b {
            Ok(Self {
                slot_a: a,
                lhs: self.lhs.clone(),
                op: self.op,
                slot_b: b,
                rhs: self.rhs.clone(),
            })
        } else {
            Ok(Self {
                slot_a: b,
                lhs: self.rhs.clone(),
                op: self.op.flip(),
                slot_b: a,
                rhs: self.lhs.clone(),
            })
        }
    }

    /// Lock-free evaluation under a held `NodeReadGuard` (for clean read-only
    /// snapshots without a serving store).
    #[inline]
    pub(crate) fn admits_guarded(
        &self,
        cancel: Option<&CancelToken>,
        nodes: &NodeReadGuard<'_>,
        ts: u64,
        a: NodeId,
        b: NodeId,
    ) -> Result<bool> {
        if self.is_id_only() {
            return Ok(self.op.matches_id(a, b));
        }
        let Some(lhs) = read_operand_guarded(nodes, ts, a, &self.lhs) else {
            return Ok(false);
        };
        let Some(rhs) = read_operand_guarded(nodes, ts, b, &self.rhs) else {
            return Ok(false);
        };
        // Integers and strings compare on the borrowed record data; any
        // other pair decodes and takes the general comparison.
        match (&lhs, &rhs) {
            (ValueRef::Int(x), ValueRef::Int(y)) => Ok(self.op.matches_ord(x.cmp(y))),
            (ValueRef::Str(x), ValueRef::Str(y)) => Ok(self.op.matches_ord((**x).cmp(&**y))),
            _ => eval_value_cmp(cancel, self.op, &lhs.to_owned(), &rhs.to_owned()),
        }
    }

    /// Overlay-aware evaluation through `ExecGraph`.
    #[inline]
    pub(crate) fn admits_owned(&self, graph: &ExecGraph<'_>, a: NodeId, b: NodeId) -> Result<bool> {
        if self.is_id_only() {
            return Ok(self.op.matches_id(a, b));
        }
        let Some(lhs) = read_operand_owned(graph, a, &self.lhs) else {
            return Ok(false);
        };
        let Some(rhs) = read_operand_owned(graph, b, &self.rhs) else {
            return Ok(false);
        };
        eval_value_cmp(graph.cancel_token(), self.op, &lhs, &rhs)
    }
}

fn parse_slot_operand(
    expr: &Expr,
    resolve_slot: &impl Fn(&SmallName) -> Option<usize>,
) -> Option<(usize, SlotOperand)> {
    if let Some((var, key)) = var_prop_named(expr) {
        return resolve_slot(var).map(|slot| (slot, SlotOperand::Prop(key)));
    }
    if let Some((name, Expr::Variable(var))) = unary_plain_call(expr) {
        if *name == "id" {
            return resolve_slot(var).map(|slot| (slot, SlotOperand::Id));
        }
        if *name == "elementid" {
            return resolve_slot(var).map(|slot| (slot, SlotOperand::ElementId));
        }
    }
    if let Expr::Variable(var) = expr {
        return resolve_slot(var).map(|slot| (slot, SlotOperand::Node));
    }
    None
}

#[inline]
fn read_operand_guarded<'g>(
    nodes: &'g NodeReadGuard<'_>,
    ts: u64,
    id: NodeId,
    op: &SlotOperand,
) -> Option<ValueRef<'g>> {
    match op {
        SlotOperand::Prop((_, Token::Id(tid))) => nodes.value_at_hinted(id, *tid, ts, &mut 0),
        SlotOperand::Prop((_, Token::Absent | Token::Unresolved)) => None,
        SlotOperand::Id => Some(ValueRef::Int(id)),
        SlotOperand::Node | SlotOperand::ElementId => None,
    }
}

#[inline]
fn read_operand_owned(graph: &ExecGraph<'_>, id: NodeId, op: &SlotOperand) -> Option<Value> {
    match op {
        SlotOperand::Prop(key) => graph.node_prop_resolved(id, key),
        SlotOperand::Id => Some(Value::Int(id)),
        SlotOperand::Node | SlotOperand::ElementId => None,
    }
}

#[inline]
fn eval_value_cmp(
    cancel: Option<&CancelToken>,
    op: SlotCmpOp,
    lhs: &Value,
    rhs: &Value,
) -> Result<bool> {
    if lhs.is_null() || rhs.is_null() {
        return Ok(false);
    }
    match (lhs, rhs) {
        (Value::Int(a), Value::Int(b)) => Ok(op.matches_ord(a.cmp(b))),
        (Value::String(a), Value::String(b)) => Ok(op.matches_ord(a.cmp(b))),
        _ => Ok(
            binary_pure(cancel, op.as_binary(), lhs.clone(), rhs.clone())?.truthy() == Some(true),
        ),
    }
}

#[cfg(test)]
mod tests {
    use crate::exec::kernels::with_kernels_disabled;
    use crate::exec::test_support::{exec_autocommit, exec_cypher};
    use crate::graph::Graph;

    #[test]
    fn morsel_pipeline_cross_slot_property_predicates_parity_with_nulls() {
        let g = Graph::default();
        exec_autocommit(
            &g,
            "CREATE (a:P {id: 1, age: 40})-[:K]->(b:P {id: 2, age: 30})-[:K]->(c:P {id: 3, age: 20}),
                    (b)-[:K]->(d:P {id: 4})",
        )
        .unwrap();
        for q in [
            "MATCH (a:P)-[:K]->(b:P) WHERE a.age > b.age RETURN count(*)",
            "MATCH (a:P)-[:K]->(b:P)-[:K]->(c:P) WHERE a.age > c.age RETURN count(*)",
            "MATCH (a:P)-[:K]->(b:P)-[:K]->(c:P) WHERE NOT (a.age <= c.age) RETURN count(*)",
            "MATCH (a:P)-[:K]->(b:P) WHERE a = elementId(b) RETURN count(*)",
            "MATCH (a:P)-[:K]->(b:P) WHERE elementId(a) <> elementId(b) RETURN count(*)",
        ] {
            let fast = exec_cypher(&g, q);
            let walk = with_kernels_disabled(|| exec_cypher(&g, q));
            assert_eq!(fast.rows, walk.rows, "parity mismatch for: {q}");
        }
        // Plan-shape engagement assertion: cross-slot property comparisons must
        // stay off `KernelRung::Walker` in `PROFILE`.
        for q in [
            "MATCH (a:P)-[:K]->(b:P) WHERE a.age > b.age RETURN count(*)",
            "MATCH (a:P)-[:K]->(b:P)-[:K]->(c:P) WHERE a.age > c.age RETURN count(*)",
        ] {
            let records = crate::exec::test_support::profiled(&g, q);
            assert!(
                !records
                    .iter()
                    .any(|r| matches!(r.kernel, Some(crate::metrics::KernelRung::Walker))),
                "expected non-Walker PROFILE plan for: {q}"
            );
        }
    }

    /// Cross-slot comparisons read both sides in place from the records:
    /// strings of every storage form (plain, date and datetime packs,
    /// non-ASCII), integers, floats and values of different types answer as
    /// the walker does.
    #[test]
    fn cross_slot_comparisons_over_borrowed_values_agree_with_the_walker() {
        let g = Graph::default();
        exec_autocommit(
            &g,
            "CREATE (a:P {s: 'b', i: 2, f: 1.5, d: '2010-04-03 12:11:00'})-[:K]->(:P {s: 'a', i: 3, f: 1.5, d: '2010-04-03 12:11:01'}),
                    (a)-[:K]->(:P {s: 'ñ', i: 2, f: 2.5, d: '2010-04-03 12:11:00'}),
                    (a)-[:K]->(:P {s: 'b', i: 2.0, d: '2011-01-01'}),
                    (a)-[:K]->(:P {s: 7, i: 'x', f: 1.5})",
        )
        .unwrap();
        for op in ["<", "<=", "=", "<>", ">", ">="] {
            for key in ["s", "i", "f", "d"] {
                let q =
                    format!("MATCH (a:P)-[:K]->(b:P) WHERE a.{key} {op} b.{key} RETURN count(*)");
                let fast = exec_cypher(&g, &q);
                let walk = with_kernels_disabled(|| exec_cypher(&g, &q));
                assert_eq!(fast.rows, walk.rows, "parity mismatch for: {q}");
            }
        }
    }
}
