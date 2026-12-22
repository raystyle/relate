//! Flat stack-based bytecode evaluator for single-node predicates (ADR-0720).
//!
//! Compiles arbitrary boolean combinations (`AND`, `OR`, `NOT`), comparisons
//! (`relate_ir::is_pred_op`, including mirrored comparisons and two-property
//! comparisons on the same node), null checks (`IS [NOT] NULL`), and
//! multi-entry property maps over a single node variable into a flat
//! `Vec<Op>` program. Row-invariant bounds are evaluated lazily once per stage,
//! when the first `LoadConst` that reads one is reached (a left operand that
//! decides every row never evaluates, and so never raises, the bound behind
//! it), and a stage-owned
//! `Vec<Value>` stack is reused across candidates (zero per-candidate stack
//! allocation). Every binary and unary operation delegates to the canonical
//! `eval::binary_pure` and `eval::unary` implementations.

use std::borrow::Cow;

use relate_core::{CancelToken, NodeId, Result, Value};
use relate_ir::{is_pred_op, var_prop_named, BinaryOp, Expr, UnaryOp};
use relate_names::{NamedToken, PropKeyId, SmallName};

use crate::ctx::ExecCtx;
use crate::eval::case_fold::{cmp_case_folded, CaseFold, CaseFoldCmpOp, FoldedSides};
use crate::eval::function::unwrap_case_fold_expr;
use crate::eval::ValueScope;
use crate::eval::{binary_pure, eval, flip_cmp, left_decides};
use crate::eval::{predicate_value_holds, unary};
use crate::graph::ViewScratch;
use crate::store::{Gathered, StrConst};
use string_cmp::string_compare;

/// Maximum instruction count admitted by a single compiled node predicate.
/// Expressions exceeding this budget decline cleanly to the general walker.
const MAX_BYTECODE_OPS: usize = 512;

/// Maximum AST recursion depth admitted during bytecode compilation.
/// Deeply nested expressions decline cleanly to the general walker.
const MAX_BYTECODE_DEPTH: usize = 32;

/// One instruction of a single-node predicate program.
#[derive(Clone, Copy, Debug)]
enum Op {
    /// Push `graph.node_prop_resolved(node, &keys[idx]).unwrap_or(Value::Null)`.
    LoadProp(u16),
    /// Push `consts[idx]`, evaluating that row-invariant bound on first use.
    LoadConst(u16),
    /// Pop `(lhs, rhs)` and push `binary_pure(op, lhs, rhs)?`.
    Binary(BinaryOp),
    /// Pop `v` and push `unary(op, v)?`.
    Unary(UnaryOp),
    /// Validate that the top-of-stack value is `Value::String` or `Value::Null`
    /// without modifying the stack (preserves left-to-right `toLower`/`toUpper`
    /// type-error precedence before evaluating a right-hand `LoadConst`).
    CheckString,
    /// Pop `v` and push `fold.eval_value(ctx.graph, v)?`.
    CaseFold(CaseFold),
    /// Pop `(lhs, rhs)` and push `cmp_case_folded(ctx.graph, op, sides, lhs, rhs)?`.
    CaseFoldCmp {
        op: CaseFoldCmpOp,
        sides: FoldedSides,
    },
    /// `AND`/`OR` short-circuit: when the left operand on top of the stack
    /// decides the result (false for `AND`, true for `OR` — never null),
    /// replace it with that boolean and jump to the instruction at the
    /// target index (at most `ops.len()`, the compiler's invariant),
    /// skipping the right operand and the combining `Binary`; otherwise
    /// leave it for the right operand to combine with.
    JumpIfDecided { decisive: bool, target: u16 },
}

/// A compiled single-node predicate program over one variable. The
/// empty program every constructor starts from is [`Self::default`], the
/// one spelling of the zeroed program.
#[derive(Clone, Debug, Default)]
pub(crate) struct NodeBytecode {
    ops: Vec<Op>,
    keys: Vec<NamedToken<PropKeyId>>,
    consts: Vec<Expr>,
}

/// Stage-prepared state for [`NodeBytecode`]: structurally paired with its
/// bytecode program, holding once-evaluated row-invariant constants plus a
/// reusable evaluation stack.
pub(crate) struct PreparedBytecode<'a> {
    code: Cow<'a, NodeBytecode>,
    consts: Vec<Option<Value>>,
    stack: Vec<Value>,
    prop_buffers: Vec<Vec<Option<Value>>>,
    /// Record views one batch's property reads share; empty between batches.
    views: Box<ViewScratch>,
    /// The string constant a single-comparison program last tested, encoded
    /// once into record form beside its constant index.
    encoded: Option<Box<(u16, StrConst)>>,
}

enum Operand<'e> {
    Prop {
        key: NamedToken<PropKeyId>,
        fold: Option<CaseFold>,
    },
    Bound(&'e Expr),
}

impl Operand<'_> {
    fn fold(&self) -> Option<CaseFold> {
        match self {
            Self::Prop { fold, .. } => *fold,
            Self::Bound(_) => None,
        }
    }
}

/// One comparison operand: the node's own property (optionally wrapped in
/// `toLower`/`toUpper`), or a bound the scope admits ([`ValueScope::admits_bound`]
/// — invariant, and not a VALUE binding of the node's own variable).
fn operand<'e>(var: &SmallName, expr: &'e Expr, scope: ValueScope<'_>) -> Option<Operand<'e>> {
    if let Some((v, key)) = var_prop_named(expr) {
        return (v == var).then_some(Operand::Prop { key, fold: None });
    }
    if let Some((fold, inner)) = unwrap_case_fold_expr(expr) {
        if let Some((v, key)) = var_prop_named(inner) {
            if v == var {
                return Some(Operand::Prop {
                    key,
                    fold: Some(fold),
                });
            }
        }
    }
    scope
        .admits_bound(expr, var)
        .then_some(Operand::Bound(expr))
}

/// The once-evaluated stage parts [`PreparedBytecode`] is assembled
/// from, as one named record: the lazily-filled row-invariant constants,
/// the reused evaluation stack, and the per-key scratch buffers.
struct PreparedParts {
    consts: Vec<Option<Value>>,
    stack: Vec<Value>,
    prop_buffers: Vec<Vec<Option<Value>>>,
    views: Box<ViewScratch>,
}

/// The value of row-invariant bound `idx`, evaluated on the first read and
/// cached for the rest of the stage. A raising bound surfaces here, at the
/// `LoadConst` a row reaches, not when the stage is prepared.
fn load_const<'c>(
    ctx: ExecCtx<'_>,
    exprs: &[Expr],
    cache: &'c mut [Option<Value>],
    idx: u16,
) -> Result<&'c Value> {
    let slot = &mut cache[usize::from(idx)];
    if slot.is_none() {
        *slot = Some(eval(
            ctx.graph,
            ctx.scope_seed(),
            &exprs[usize::from(idx)],
            ctx.params,
        )?);
    }
    Ok(slot.as_ref().expect("the slot was filled just above"))
}

impl NodeBytecode {
    /// Compile a list of `(key, value)` property-map equality entries plus
    /// optional additional conjuncts (all over `var`) into one
    /// [`NodeBytecode`], against the VALUE `scope` the clause runs under.
    ///
    /// `var` may be `None` when the node pattern is anonymous and only
    /// property-map entries are present; if any `conjuncts` are supplied
    /// without a variable name, compilation declines (`None`).
    pub(crate) fn compile_entries_and_exprs_in_scope<'a>(
        var: Option<&SmallName>,
        entries: impl IntoIterator<Item = (NamedToken<PropKeyId>, &'a Expr)>,
        conjuncts: impl IntoIterator<Item = &'a Expr>,
        scope: ValueScope<'_>,
    ) -> Option<Self> {
        let mut code = Self::default();
        for (key, value) in entries {
            // The entry protocol's one admission: a map entry's bound has
            // no conjunct variable of its own, so scope-invariance is the
            // whole proof — stated here, at the protocol's entry, never
            // re-proven deeper in the compiler.
            if !scope.bound_invariant(value) {
                return None;
            }
            code.emit_conjunct(|c| c.emit_prop_cmp(key, BinaryOp::Eq, value))?;
        }
        for expr in conjuncts {
            let var = var?;
            code.emit_conjunct(|c| c.emit_bool(var, expr, 0, scope))?;
        }
        (!code.ops.is_empty()).then_some(code)
    }

    /// Compile a single comparison predicate into bytecode. The bound
    /// arrives admission-proven — the kernel's entry collection
    /// (`exec/kernels/program.rs`) proves
    /// [`ValueScope::bound_invariant`] once beside the `Prog::Cmp` form
    /// it compiles to the same bound.
    pub(crate) fn from_cmp(key: NamedToken<PropKeyId>, op: BinaryOp, bound: &Expr) -> Option<Self> {
        let mut code = Self::default();
        code.emit_prop_cmp(key, op, bound)?;
        Some(code)
    }

    /// Compile a single null-check predicate into bytecode.
    pub(crate) fn from_null(key: NamedToken<PropKeyId>, is_null: bool) -> Option<Self> {
        let mut code = Self::default();
        let k = code.intern_key(key)?;
        code.push_op(Op::LoadProp(k))?;
        code.push_op(Op::Unary(if is_null {
            UnaryOp::IsNull
        } else {
            UnaryOp::IsNotNull
        }))?;
        Some(code)
    }

    fn prepare_parts(&self) -> PreparedParts {
        let consts = vec![None; self.consts.len()];
        let mut prop_buffers = Vec::with_capacity(self.keys.len());
        for _ in 0..self.keys.len() {
            prop_buffers.push(Vec::new());
        }
        PreparedParts {
            consts,
            stack: Vec::with_capacity(8),
            prop_buffers,
            views: Box::default(),
        }
    }

    /// Prepare stage state; each row-invariant bound is evaluated once, on
    /// first use, not here.
    pub(crate) fn prepare(&self, _ctx: ExecCtx<'_>) -> Result<PreparedBytecode<'_>> {
        Ok(Self::assemble(self.prepare_parts(), Cow::Borrowed(self)))
    }

    /// An estimate of the heap and inline memory bytes retained by this bytecode.
    pub(crate) fn estimated_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + self.ops.capacity() * std::mem::size_of::<Op>()
            + self.keys.capacity() * std::mem::size_of::<NamedToken<PropKeyId>>()
            + self.consts.capacity() * std::mem::size_of::<Expr>()
    }

    /// Prepare a stage-owned [`PreparedBytecode`] directly from an owned [`NodeBytecode`].
    pub(crate) fn prepare_owned(self, _ctx: ExecCtx<'_>) -> Result<PreparedBytecode<'static>> {
        Ok(Self::assemble(self.prepare_parts(), Cow::Owned(self)))
    }

    /// The one assembly of a prepared stage: the parts a stage's
    /// predicates prepare once ([`Self::prepare_parts`]) around the code
    /// they belong to, so the `PreparedParts` destructure and the
    /// `PreparedBytecode` field set are stated once.
    fn assemble(parts: PreparedParts, code: Cow<'_, NodeBytecode>) -> PreparedBytecode<'_> {
        let PreparedParts {
            consts,
            stack,
            prop_buffers,
            views,
        } = parts;
        PreparedBytecode {
            code,
            consts,
            stack,
            prop_buffers,
            views,
            encoded: None,
        }
    }

    fn push_op(&mut self, op: Op) -> Option<()> {
        if self.ops.len() >= MAX_BYTECODE_OPS {
            return None;
        }
        self.ops.push(op);
        Some(())
    }

    /// Emit one conjunct of a flattened `AND` chain: the first stands alone,
    /// each later one is guarded like the right operand of an explicit
    /// `AND` (ADR-0761), so the guarantee does not depend on whether the
    /// query spelled the conjuncts as one expression or as separate terms.
    fn emit_conjunct(&mut self, conjunct: impl FnOnce(&mut Self) -> Option<()>) -> Option<()> {
        if self.ops.is_empty() {
            conjunct(self)
        } else {
            self.emit_short_circuit(BinaryOp::And, conjunct)
        }
    }

    /// With the left operand on the stack, emit `right` and the combining
    /// `AND`/`OR`, behind a `JumpIfDecided` that skips both once the left
    /// decides; the jump is patched to land just past the combining `Binary`.
    fn emit_short_circuit(
        &mut self,
        op: BinaryOp,
        right: impl FnOnce(&mut Self) -> Option<()>,
    ) -> Option<()> {
        let decisive = op.decisive_value()?;
        let at = self.ops.len();
        self.push_op(Op::JumpIfDecided {
            decisive,
            target: 0,
        })?;
        right(self)?;
        self.push_op(Op::Binary(op))?;
        let target = u16::try_from(self.ops.len()).ok()?;
        self.ops[at] = Op::JumpIfDecided { decisive, target };
        Some(())
    }

    fn intern_key(&mut self, key: NamedToken<PropKeyId>) -> Option<u16> {
        if let Some(pos) = self.keys.iter().position(|(name, _)| *name == key.0) {
            return Some(u16::try_from(pos).expect("keys length is bounded by u16::MAX on push"));
        }
        let idx = u16::try_from(self.keys.len()).ok()?;
        self.keys.push(key);
        Some(idx)
    }

    fn push_const(&mut self, expr: Expr) -> Option<u16> {
        let idx = u16::try_from(self.consts.len()).ok()?;
        self.consts.push(expr);
        Some(idx)
    }

    /// Emit one property-vs-bound comparison. The bound arrives
    /// admission-proven by each protocol at its entry — the entry
    /// collection ([`Self::compile_entries_and_exprs_in_scope`]) and
    /// [`Self::from_cmp`] prove
    /// [`ValueScope::bound_invariant`] once, the comparison arms of
    /// [`Self::emit_bool`] through [`operand`]'s
    /// [`ValueScope::admits_bound`] — so the shared emitter states the
    /// proof's contract and never re-runs it.
    fn emit_prop_cmp(
        &mut self,
        key: NamedToken<PropKeyId>,
        op: BinaryOp,
        bound: &Expr,
    ) -> Option<()> {
        let k = self.intern_key(key)?;
        let c = self.push_const(bound.clone())?;
        self.push_op(Op::LoadProp(k))?;
        self.push_op(Op::LoadConst(c))?;
        self.push_op(Op::Binary(op))
    }

    fn emit_raw_operand(&mut self, opd: Operand<'_>) -> Option<()> {
        match opd {
            Operand::Prop { key, .. } => {
                let k = self.intern_key(key)?;
                self.push_op(Op::LoadProp(k))
            }
            Operand::Bound(expr) => {
                let c = self.push_const(expr.clone())?;
                self.push_op(Op::LoadConst(c))
            }
        }
    }

    fn emit_operand(&mut self, opd: Operand<'_>) -> Option<()> {
        let fold = opd.fold();
        self.emit_raw_operand(opd)?;
        if let Some(fold) = fold {
            self.push_op(Op::CaseFold(fold))?;
        }
        Some(())
    }

    fn emit_folded_cmp(
        &mut self,
        op: CaseFoldCmpOp,
        sides: FoldedSides,
        lhs: Operand<'_>,
        rhs: Operand<'_>,
    ) -> Option<()> {
        self.emit_raw_operand(lhs)?;
        if sides.left.is_some() {
            self.push_op(Op::CheckString)?;
        }
        self.emit_raw_operand(rhs)?;
        self.push_op(Op::CaseFoldCmp { op, sides })
    }

    fn emit_cmp(&mut self, op: BinaryOp, lhs: Operand<'_>, rhs: Operand<'_>) -> Option<()> {
        if matches!((&lhs, &rhs), (Operand::Bound(_), Operand::Bound(_))) {
            return None;
        }
        if let Some(cmp_op) = CaseFoldCmpOp::from_binary(op) {
            if let Some(sides) = FoldedSides::from_folds(lhs.fold(), rhs.fold()) {
                return self.emit_folded_cmp(cmp_op, sides, lhs, rhs);
            }
        }
        match (lhs, rhs) {
            (Operand::Bound(b), Operand::Prop { key: k, fold: None }) => {
                let oriented_op = flip_cmp(op)?;
                self.emit_prop_cmp(k, oriented_op, b)
            }
            (lhs, rhs) => {
                self.emit_operand(lhs)?;
                self.emit_operand(rhs)?;
                self.push_op(Op::Binary(op))
            }
        }
    }

    fn emit_bool(
        &mut self,
        var: &SmallName,
        expr: &Expr,
        depth: usize,
        scope: ValueScope<'_>,
    ) -> Option<()> {
        if depth >= MAX_BYTECODE_DEPTH {
            return None;
        }
        match expr {
            Expr::Binary {
                op: op @ (BinaryOp::And | BinaryOp::Or),
                left,
                right,
            } => {
                self.emit_bool(var, left, depth + 1, scope)?;
                self.emit_short_circuit(*op, |c| c.emit_bool(var, right, depth + 1, scope))
            }
            Expr::Unary {
                op: UnaryOp::Not,
                expr: inner,
            } => {
                self.emit_bool(var, inner, depth + 1, scope)?;
                self.push_op(Op::Unary(UnaryOp::Not))
            }
            Expr::Unary {
                op: op @ (UnaryOp::IsNull | UnaryOp::IsNotNull),
                expr: inner,
            } => match operand(var, inner, scope)? {
                Operand::Prop { key, fold } => {
                    let k = self.intern_key(key)?;
                    self.push_op(Op::LoadProp(k))?;
                    if fold.is_some() {
                        self.push_op(Op::CheckString)?;
                    }
                    self.push_op(Op::Unary(*op))
                }
                Operand::Bound(_) => None,
            },
            Expr::Binary { op, left, right } if is_pred_op(*op) => {
                let lhs = operand(var, left, scope)?;
                let rhs = operand(var, right, scope)?;
                self.emit_cmp(*op, lhs, rhs)
            }
            _ => None,
        }
    }
}

impl PreparedBytecode<'_> {
    fn eval_program(
        ctx: ExecCtx<'_>,
        code: &NodeBytecode,
        consts: &mut [Option<Value>],
        stack: &mut Vec<Value>,
        cancel: Option<&CancelToken>,
        mut load_prop: impl FnMut(u16) -> Value,
    ) -> Result<bool> {
        stack.clear();
        let mut pc = 0;
        while let Some(&op) = code.ops.get(pc) {
            pc += 1;
            match op {
                Op::LoadProp(idx) => {
                    stack.push(load_prop(idx));
                }
                Op::LoadConst(idx) => {
                    stack.push(load_const(ctx, &code.consts, consts, idx)?.clone());
                }
                Op::Binary(bin_op) => {
                    let rhs = stack.pop().expect("bytecode stack underflow (rhs)");
                    let lhs = stack.pop().expect("bytecode stack underflow (lhs)");
                    stack.push(binary_pure(cancel, bin_op, lhs, rhs)?);
                }
                Op::Unary(un_op) => {
                    let v = stack.pop().expect("bytecode stack underflow (unary)");
                    stack.push(unary(un_op, v)?);
                }
                Op::CheckString => {
                    let v = stack.last().expect("bytecode stack underflow (check)");
                    CaseFold::admit_arg(v)?;
                }
                Op::CaseFold(fold) => {
                    let v = stack.pop().expect("bytecode stack underflow (case fold)");
                    stack.push(fold.eval_value(ctx.graph, v)?);
                }
                Op::CaseFoldCmp { op: bin_op, sides } => {
                    let rhs = stack.pop().expect("bytecode stack underflow (rhs)");
                    let lhs = stack.pop().expect("bytecode stack underflow (lhs)");
                    stack.push(cmp_case_folded(ctx.graph, bin_op, sides, lhs, rhs)?);
                }
                Op::JumpIfDecided { decisive, target } => {
                    let left = stack.last_mut().expect("bytecode stack underflow (jump)");
                    if left_decides(decisive, left)? {
                        *left = Value::Bool(decisive);
                        pc = usize::from(target);
                    }
                }
            }
        }
        let top = stack
            .pop()
            .expect("compiled bytecode program must leave a result on the stack");
        predicate_value_holds(&top)
    }

    /// Evaluate the compiled predicate against `node`, returning `true` iff
    /// the three-valued result holds under [`predicate_value_holds`].
    pub(crate) fn admits(&mut self, ctx: ExecCtx<'_>, node: NodeId) -> Result<bool> {
        let keys = &self.code.keys;
        let cancel = ctx.graph.cancel_token();
        Self::eval_program(
            ctx,
            &self.code,
            &mut self.consts,
            &mut self.stack,
            cancel,
            |idx| {
                let key = &keys[idx as usize];
                ctx.graph
                    .node_prop_resolved(node, key)
                    .unwrap_or(Value::Null)
            },
        )
    }

    /// Evaluate the compiled predicate across candidate `ids` using `mask` to track active rows.
    ///
    /// Bit `i` in `mask` corresponds to `ids[i]`. Only rows with their bit set are evaluated.
    /// Any row that does not satisfy the predicate (or evaluates to null/false under Cypher 3VL)
    /// has its bit cleared in `mask`.
    ///
    /// If eligible, simple single-property comparisons are fast-pathed via
    /// `ctx.graph.node_filter_range` (`PropStore::filter_range`). Otherwise, referenced properties
    /// are fetched in batch via `ctx.graph.node_prop_batch` into reusable scratch buffers, and the
    /// bytecode is evaluated over surviving candidates.
    pub(crate) fn eval_batch(
        &mut self,
        ctx: ExecCtx<'_>,
        ids: &[NodeId],
        mask: &mut SelectionMask,
    ) -> Result<()> {
        let active = mask.count_ones(ids.len());
        if active == 0 || ids.is_empty() {
            return Ok(());
        }

        // Fast path: single-property comparison via filter_range
        if let [Op::LoadProp(k), Op::LoadConst(c), Op::Binary(bin_op)] = self.code.ops.as_slice() {
            if is_pred_op(*bin_op) {
                let key = &self.code.keys[*k as usize];
                let lit = load_const(ctx, &self.code.consts, &mut self.consts, *c)?;
                if ctx
                    .graph
                    .node_filter_range(ids, key, *bin_op, lit, mask.as_mut_slice())
                    .is_some()
                {
                    return Ok(());
                }
                let lit = lit.clone();
                if let Value::String(text) = &lit {
                    if self.encoded.as_ref().map(|e| e.0) != Some(*c) {
                        self.encoded = Some(Box::new((*c, StrConst::new(text))));
                    }
                }
                let encoded = self.encoded.as_deref().map(|e| &e.1);
                if let Some(misses) = gather_compare(ctx, ids, key, *bin_op, &lit, encoded, mask) {
                    for idx in misses {
                        let passed = Self::eval_program(
                            ctx,
                            &self.code,
                            &mut self.consts,
                            &mut self.stack,
                            ctx.graph.cancel_token(),
                            |_| {
                                ctx.graph
                                    .node_prop_resolved(ids[idx], key)
                                    .unwrap_or(Value::Null)
                            },
                        )?;
                        if !passed {
                            mask.clear(idx);
                        }
                    }
                    return Ok(());
                }
            }
        }

        // Single-property null test: read off the record's tag, loading and
        // evaluating no value.
        if let [Op::LoadProp(k), Op::Unary(op @ (UnaryOp::IsNull | UnaryOp::IsNotNull))] =
            self.code.ops.as_slice()
        {
            let want_null = matches!(op, UnaryOp::IsNull);
            let key = &self.code.keys[*k as usize];
            let served = ctx.graph.node_prop_visit(ids, key, |idx, slot| {
                if mask.is_set(idx) && slot.is_null() != want_null {
                    mask.clear(idx);
                }
            });
            if served.is_some() {
                return Ok(());
            }
        }

        // Batch load referenced properties
        for buf in &mut self.prop_buffers {
            buf.resize(ids.len(), None);
        }
        ctx.graph.node_prop_batches(
            ids,
            &self.code.keys,
            &mut self.prop_buffers,
            &mut self.views,
        );

        // Evaluate bytecode program per candidate row
        let cancel = ctx.graph.cancel_token();
        let snapshot = *mask;
        for idx in snapshot.iter_set(ids.len()) {
            let passed = Self::eval_program(
                ctx,
                &self.code,
                &mut self.consts,
                &mut self.stack,
                cancel,
                |k_idx| {
                    self.prop_buffers[k_idx as usize][idx]
                        .clone()
                        .unwrap_or(Value::Null)
                },
            )?;
            if !passed {
                mask.clear(idx);
            }
        }
        Ok(())
    }
}

/// The six plain comparison operators, parsed once from a [`BinaryOp`] at
/// the gate so the compare itself is exhaustive.
#[derive(Clone, Copy)]
enum ColumnCmp {
    Eq,
    Neq,
    Lt,
    Lte,
    Gt,
    Gte,
}

impl ColumnCmp {
    /// The comparison `op` names, or `None` for any other operator.
    fn of(op: BinaryOp) -> Option<Self> {
        Some(match op {
            BinaryOp::Eq => Self::Eq,
            BinaryOp::Neq => Self::Neq,
            BinaryOp::Lt => Self::Lt,
            BinaryOp::Lte => Self::Lte,
            BinaryOp::Gt => Self::Gt,
            BinaryOp::Gte => Self::Gte,
            _ => return None,
        })
    }

    /// `a op b`.
    fn apply<T: PartialOrd>(self, a: T, b: T) -> bool {
        match self {
            Self::Eq => a == b,
            Self::Neq => a != b,
            Self::Lt => a < b,
            Self::Lte => a <= b,
            Self::Gt => a > b,
            Self::Gte => a >= b,
        }
    }

    /// Whether a gathered column of `lit`'s type decides this comparison
    /// exactly: all six for integers, all but `<>` for floats
    /// (`NaN <> x` is the evaluator's call), equality only for booleans.
    fn admits(self, lit: &Value) -> bool {
        match lit {
            Value::Int(_) => true,
            Value::Float(_) => !matches!(self, Self::Neq),
            Value::Bool(_) => matches!(self, Self::Eq | Self::Neq),
            _ => false,
        }
    }
}

/// Clear the bits of `mask` whose gathered value fails `value op lit`,
/// and return the active rows the column could not decide (no value, or
/// another type) for the general evaluator.
fn clear_failing<T: Copy + PartialOrd>(
    column: &Gathered<T>,
    op: ColumnCmp,
    lit: T,
    mask: &mut SelectionMask,
    len: usize,
) -> Vec<usize> {
    for idx in (*mask).iter_set(len) {
        if column.is_valid(idx) && !op.apply(column.values[idx], lit) {
            mask.clear(idx);
        }
    }
    column
        .misses
        .iter()
        .copied()
        .filter(|&idx| mask.is_set(idx))
        .collect()
}

/// `property op lit` over `ids` through a typed column gather: `Some` with
/// the undecided active rows, or `None` when the shape is not served (the
/// caller batch-loads values instead).
fn gather_compare(
    ctx: ExecCtx<'_>,
    ids: &[NodeId],
    key: &NamedToken<PropKeyId>,
    op: BinaryOp,
    lit: &Value,
    encoded: Option<&StrConst>,
    mask: &mut SelectionMask,
) -> Option<Vec<usize>> {
    if let (Value::String(lit), Some(encoded)) = (lit, encoded) {
        return string_compare(ctx, ids, key, op, lit, encoded, mask);
    }
    let op = ColumnCmp::of(op).filter(|cmp| cmp.admits(lit))?;
    let len = ids.len();
    match *lit {
        Value::Int(l) => Some(clear_failing(
            &ctx.graph.node_prop_gather::<i64>(ids, key)?,
            op,
            l,
            mask,
            len,
        )),
        Value::Float(l) => Some(clear_failing(
            &ctx.graph.node_prop_gather::<f64>(ids, key)?,
            op,
            l,
            mask,
            len,
        )),
        Value::Bool(l) => Some(clear_failing(
            &ctx.graph.node_prop_gather::<bool>(ids, key)?,
            op,
            l,
            mask,
            len,
        )),
        _ => None,
    }
}

pub(crate) use crate::consumer::BATCH_ROWS;

/// Number of 64-bit words required to represent [`BATCH_ROWS`].
pub(crate) const MASK_WORDS: usize = BATCH_ROWS / 64;

/// Fixed-capacity selection bitmask for up to [`BATCH_ROWS`] rows.
///
/// Backed by a fixed stack array of `[u64; MASK_WORDS]`, paying zero heap allocation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SelectionMask {
    words: [u64; MASK_WORDS],
}

impl SelectionMask {
    /// Create a mask with all bits set up to `len` (where `len <= BATCH_ROWS`).
    /// Bits at indices `>= len` are 0.
    #[allow(dead_code)]
    pub(crate) fn all_set(len: usize) -> Self {
        assert!(
            len <= BATCH_ROWS,
            "len ({len}) exceeds BATCH_ROWS ({BATCH_ROWS})"
        );
        let mut words = [0u64; MASK_WORDS];
        let full_words = len / 64;
        for item in words.iter_mut().take(full_words) {
            *item = u64::MAX;
        }
        let rem = len % 64;
        if rem > 0 {
            words[full_words] = (1u64 << rem) - 1;
        }
        Self { words }
    }

    /// Create an empty mask with no bits set.
    pub(crate) fn empty() -> Self {
        Self {
            words: [0u64; MASK_WORDS],
        }
    }

    /// Whether bit `i` is set.
    #[inline]
    pub(crate) fn is_set(&self, i: usize) -> bool {
        assert!(
            i < BATCH_ROWS,
            "index {i} exceeds BATCH_ROWS ({BATCH_ROWS})"
        );
        (self.words[i / 64] & (1u64 << (i % 64))) != 0
    }

    /// Set bit `i`.
    #[inline]
    pub(crate) fn set(&mut self, i: usize) {
        assert!(
            i < BATCH_ROWS,
            "index {i} exceeds BATCH_ROWS ({BATCH_ROWS})"
        );
        self.words[i / 64] |= 1u64 << (i % 64);
    }

    /// Clear bit `i`.
    #[inline]
    pub(crate) fn clear(&mut self, i: usize) {
        assert!(
            i < BATCH_ROWS,
            "index {i} exceeds BATCH_ROWS ({BATCH_ROWS})"
        );
        self.words[i / 64] &= !(1u64 << (i % 64));
    }

    /// As mutable slice of words for passing to store primitives.
    #[inline]
    pub(crate) fn as_mut_slice(&mut self) -> &mut [u64] {
        &mut self.words
    }

    /// As slice of words.
    #[allow(dead_code)]
    #[inline]
    pub(crate) fn as_slice(&self) -> &[u64] {
        &self.words
    }

    /// Count set bits up to `len`.
    pub(crate) fn count_ones(&self, len: usize) -> usize {
        let bound = len.min(BATCH_ROWS);
        let full_words = bound / 64;
        let mut count = 0usize;
        for item in self.words.iter().take(full_words) {
            count += item.count_ones() as usize;
        }
        let rem = bound % 64;
        if rem > 0 {
            let rem_mask = (1u64 << rem) - 1;
            count += (self.words[full_words] & rem_mask).count_ones() as usize;
        }
        count
    }

    /// Iterate indices of all set bits up to `len`.
    pub(crate) fn iter_set(&self, len: usize) -> SelectionMaskIter {
        let bound = len.min(BATCH_ROWS);
        SelectionMaskIter {
            mask: *self,
            len: bound,
            word_idx: 0,
            current_word: if bound > 0 { self.words[0] } else { 0 },
        }
    }
}

/// Iterator over set bit indices in a [`SelectionMask`].
pub(crate) struct SelectionMaskIter {
    mask: SelectionMask,
    len: usize,
    word_idx: usize,
    current_word: u64,
}

impl Iterator for SelectionMaskIter {
    type Item = usize;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        while self.current_word == 0 {
            self.word_idx += 1;
            if self.word_idx >= MASK_WORDS || self.word_idx * 64 >= self.len {
                return None;
            }
            self.current_word = self.mask.words[self.word_idx];
        }
        let bit = self.current_word.trailing_zeros() as usize;
        let idx = self.word_idx * 64 + bit;
        if idx >= self.len {
            self.current_word = 0;
            return None;
        }
        self.current_word &= self.current_word - 1;
        Some(idx)
    }
}

mod string_cmp;
#[cfg(test)]
mod string_tests;
#[cfg(test)]
mod tests;
