//! The VALUE scope a predicate compiler reads (ADR-0811): the one value
//! that carries a clause's scope-constant bindings to every compile site
//! that admits bounds against them.

use relate_ir::{single_var_of_besides, Expr};
use relate_names::SmallName;

use crate::eval::bound_ready;
use crate::row::Row;

/// The VALUE scope a predicate compiler reads: the scope-constant
/// bindings a clause runs under, and the questions every compiler asks
/// of them — whether a bound is invariant over the scope and the
/// conjunct's own variable is not a VALUE binding
/// ([`Self::admits_bound`], the one constant-admission proof), whether a
/// name is a VALUE binding rather than a store node ([`Self::binds`]),
/// and the sole pattern variable an expression still reads
/// ([`Self::sole_pattern_var`]). One value threads the kernel and
/// bytecode compile paths in place of the scope-consts parameter each
/// signature would otherwise carry; every site that holds the clause's
/// [`ExecCtx`](crate::ctx::ExecCtx) derives it through the one
/// conversion [`ExecCtx::value_scope`](crate::ctx::ExecCtx::value_scope).
#[derive(Clone, Copy)]
pub(crate) struct ValueScope<'a> {
    consts: Option<&'a Row>,
}

impl<'a> ValueScope<'a> {
    /// No VALUE constants: the scope every scope-free compile site
    /// names explicitly — the one absent spelling ([`Self::of_consts`]
    /// takes the row itself, so absence is never a `None` argument a
    /// caller could pair with a `Some`).
    pub(crate) fn none() -> Self {
        Self { consts: None }
    }

    /// The scope a clause's VALUE constants carry — the scope-constant
    /// row itself. An empty row answers every question the same way
    /// [`Self::none`] does, so a caller holding one row-typed fact
    /// never has to distinguish the two.
    pub(crate) fn of_consts(consts: &'a Row) -> Self {
        Self {
            consts: Some(consts),
        }
    }

    /// The scope-constant row itself — the seed the candidate funnels
    /// read ([`seed_is_scope_only`](crate::exec::scope::seed_is_scope_only)'s
    /// proof consults it too).
    pub(crate) fn consts(&self) -> Option<&'a Row> {
        self.consts
    }

    /// The one constant-admission proof every predicate compiler reads:
    /// the bound is scope-invariant and the conjunct's own variable is
    /// not a VALUE binding — a scope constant is a value, not a store
    /// node, so no kernel can read its property. Composed from this
    /// scope's own two questions ([`Self::bound_invariant`],
    /// [`Self::binds`]), never a second spelling; the scan-filter chain
    /// (`exec/batch.rs`), the bytecode operand (`eval/bytecode.rs`) and
    /// the conjunct decode (`exec/kernels/program.rs`) all ask here.
    pub(crate) fn admits_bound(&self, bound: &Expr, var: &SmallName) -> bool {
        self.bound_invariant(bound) && !self.binds(var)
    }

    /// The scope-invariance proof alone, for the bounds with no conjunct
    /// variable of their own (a property map's entries): `bound` may
    /// evaluate once per clause instead of per row — no variable the
    /// scope constants do not already bind (an absent or empty scope
    /// behaves the same — the constants are extra row bindings), and
    /// [`row_stable`](crate::eval::row_stable) (no nondeterministic call
    /// or scope-bearing form).
    pub(crate) fn bound_invariant(&self, bound: &Expr) -> bool {
        bound_ready(bound, self.consts.unwrap_or(&Row::new()))
    }

    /// Whether `name` is a VALUE binding in this scope — a value, not a
    /// store node.
    pub(crate) fn binds(&self, name: &SmallName) -> bool {
        name.with_str(|v| self.consts.is_some_and(|s| s.contains_key(v)))
    }

    /// The sole variable `expr` reads besides this scope's bound names
    /// — [`single_var_of_besides`] over the scope's membership,
    /// zero-alloc, `None` when zero or two or more distinct variables
    /// remain. An empty scope excludes nothing (the plain
    /// `single_var_of`).
    pub(crate) fn sole_pattern_var(&self, expr: &Expr) -> Option<SmallName> {
        single_var_of_besides(expr, |name| self.binds(name))
    }
}
