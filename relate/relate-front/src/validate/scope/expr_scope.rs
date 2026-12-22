//! The constraints walk's scope carrier: one value holding every name the
//! walk has brought into scope, the variable kind it classified each
//! name to, and — inside a CALL-subquery body — the enclosing statement's
//! names, the import boundary that body's leak rule reads. Beside
//! [`super`](super)'s `VarType` vocabulary and [`projected_entries`] fold,
//! so the scope concept has one home and the expression rules in
//! [`crate::validate::expressions`] and the paren-entity gate in
//! [`crate::validate::pattern`] both depend down on it.
//!
//! The payload-generic scope-ordered clause walk (`super::ordered`'s
//! `walk_scope_ordered`, beside this carrier) is this home's second
//! charter: which names are in scope at each clause, generalized over
//! the payload a consumer carries. `ExprScope`'s own `classify_body`
//! stays the kind-only consumers' simpler fold.

use crate::ident_hash::{IdentHashMap, IdentHashSet};
use relate_names::SmallName;

use relate_error::EngineError;
use relate_parser::{Clause, Expr, ReturnItem, Statement, YieldList};

use super::pattern_usage::bind_clause_var_infos;
use super::{expr_var_type, Carry, NameInfo, VarType};
use crate::ast::collect::{
    check_names_allowed, collect_expr_variables, search_score_vars, NameBinding, NameSet,
};

/// The constraints walk's one scope value: one map holding every name the
/// walk has brought into scope — presence is the name set — with the kind
/// it classified the name to ([`NameInfo::kind`], `None` the
/// unconstrained name) and how it survives a `WITH` that does not
/// project it ([`NameInfo::carry`]) — and, inside a CALL-subquery body,
/// the enclosing statement's names. One carrier, one collection:
/// [`Self::projected`] is the one WITH/RETURN projection (the one
/// skeleton's payload instantiation over the map), the WHERE view is
/// one [`Self::with_projection`], the commit one assignment — and
/// every kind rule (the paren-entity gate in [`crate::validate::pattern`],
/// the static-kind family in [`crate::validate::expressions`]) reads
/// [`Self::kind_of`], so a WITH projection scopes them together with the
/// name scope.
#[derive(Clone, Default)]
pub(crate) struct ExprScope {
    entries: IdentHashMap<SmallName, NameInfo>,
    /// What the body's enclosing statement means to it — the one home of
    /// the leak boundary the carrier's two old sets spelled:
    enclosing: Enclosing,
}

/// How a subquery body stands to its enclosing statement — the one home
/// of the leak boundary:
#[derive(Clone, Default)]
enum Enclosing {
    /// No enclosing statement: the top level. A body whose names stay
    /// visible for its whole length carries that on the entries
    /// ([`Carry::Visible`]), not here.
    #[default]
    None,
    /// A naked `CALL { … }` arm: these outer names are the import boundary —
    /// a read of one is a leak ([`ExprScope::reject_unimported_outer_refs`]),
    /// and nothing stays visible past a body `WITH` (its leading importing
    /// `WITH` is an ordinary projection).
    Boundary(IdentHashSet<SmallName>),
}

impl ExprScope {
    /// The in-scope names as an owned set — the plain-set algorithms a
    /// caller feeds from the scope (a subquery body's enclosing snapshot,
    /// a seed, a CALL export walk) read this view.
    pub(crate) fn name_snapshot(&self) -> IdentHashSet<SmallName> {
        self.entries.keys().cloned().collect()
    }

    /// The kind the walk classified `name` to, when it did — `None` for
    /// an unconstrained name and for a name out of scope.
    pub(crate) fn kind_of(&self, name: &SmallName) -> Option<VarType> {
        self.entries.get(name).and_then(|info| info.kind)
    }

    pub(crate) fn classify_expr(&self, expr: &Expr) -> Option<VarType> {
        expr_var_type(expr, |name| self.kind_of(name))
    }

    pub(crate) fn bind_value_const(&mut self, name: SmallName, kind: Option<VarType>) {
        self.entries.entry(name).or_default().mark_value_const(kind);
    }

    /// Bind an unconstrained name (such as a procedure `YIELD` output),
    /// clearing any stale kind classification via [`NameInfo::clear_kind`]
    /// if the name was already present (e.g. an outer variable shadowed
    /// inside an expression subquery) while keeping any enclosing
    /// visibility carry.
    pub(crate) fn rebind_untyped(&mut self, name: SmallName) {
        self.entries.entry(name).or_default().clear_kind();
    }

    /// Bind a procedure call's effective `YIELD` names into scope as
    /// unconstrained names (clearing any stale kind when shadowing an
    /// enclosing variable). Shared by [`Self::expression_view`] and the
    /// procedure-clause constraints validator so the two cannot drift.
    pub(crate) fn bind_procedure_yields(&mut self, yields: &YieldList) {
        for name in yields.effective_names() {
            self.rebind_untyped(name);
        }
    }

    /// The NEXT-boundary retention fold for a stage's local VALUE
    /// constants, over the one retention rule: a constant
    /// survives into the following stage iff the stage's output retained
    /// it ([`super::retained_stage_outputs`], read directly — the
    /// enclosing-exception half of the shared
    /// [`super::stage_consts_past_next`] fold is inert at this call: the
    /// carrier's enclosing VALUE names and this stage's constants are
    /// disjoint by the admission rule, so a stage constant survives
    /// exactly when the stage's own output retains it) — and either way
    /// it stops being stage-local.
    pub(crate) fn drop_stage_value_consts(
        &mut self,
        stage: &Statement,
        stage_consts: &IdentHashSet<SmallName>,
    ) {
        let retained = super::retained_stage_outputs(stage);
        for name in stage_consts {
            match self.entries.get_mut(name) {
                Some(info) if retained.contains(name) => info.carry = None,
                _ => {
                    self.entries.remove(name);
                }
            }
        }
    }

    /// Bind a clause's pattern variables — one entry per name, kind from
    /// the one pattern walk — plus a MATCH's SEARCH score variable (a
    /// name with no kind: a scalar). The dispatch calls this once per
    /// clause, before the arm: a MATCH's own WHERE reads its pattern's
    /// classification, and the nested bodies inside its expressions seed
    /// from the bound names. A clause with no pattern binds nothing.
    pub(crate) fn bind_clause(&mut self, clause: &Clause) -> Result<(), EngineError> {
        bind_clause_var_infos(clause, &mut self.entries)?;
        if let Clause::Match(mc) = clause {
            for score_var in search_score_vars(mc) {
                self.bind_name(score_var.clone());
            }
        }
        Ok(())
    }

    /// The kinds-only body walk, from an empty carrier: per clause, bind
    /// its pattern variables ([`Self::bind_clause`]), hand `visit` the
    /// clause with the carrier its expressions read, then commit a
    /// `WITH`'s projection ([`Self::projected`]). The one progression for
    /// a rule that reads only the classification; the constraints walk
    /// keeps its own interleaving, because its arms extend the name set
    /// mid-clause and its `WITH … WHERE` reads the pre-commit view
    /// ([`Self::with_projection_items`]).
    pub(crate) fn classify_body(
        clauses: &[Clause],
        mut visit: impl FnMut(&Clause, &ExprScope) -> Result<(), EngineError>,
    ) -> Result<(), EngineError> {
        let mut scope = ExprScope::default();
        for clause in clauses {
            scope.bind_clause(clause)?;
            visit(clause, &scope)?;
            if let Clause::With(wc) = clause {
                scope = scope.projected(&wc.items);
            }
        }
        Ok(())
    }

    /// What a clause's own expressions — its `WHERE`/`GROUP BY`/`ORDER BY`/
    /// `SKIP`/`LIMIT`, and the subquery bodies inside them — see: the input
    /// scope, the clause's own bindings ([`Self::bind_clause`]'s names,
    /// already bound by the dispatch), plus, for a `WITH` or `RETURN`, this
    /// projection's own output. One view: the clause's expression gates and
    /// the nested-body seed derive through the same [`Self::with_projection`]
    /// policy, so the two cannot disagree on what the clause's expressions see.
    pub(crate) fn expression_view(&self, clause: &Clause) -> ExprScope {
        match clause {
            Clause::With(wc) => self.with_projection(&self.projected(&wc.items)),
            Clause::Return(rc) => self.with_projection(&self.projected(&rc.items)),
            // A procedure call's trailing `WHERE` — and any subquery body
            // nested inside it — reads the clause's input plus its
            // effective `YIELD` names (clearing any stale outer kind on a
            // shadowed name).
            Clause::CallProcedure(cp) => {
                let mut view = self.clone();
                view.bind_procedure_yields(&cp.yields);
                view
            }
            // A catalog clause's expressions — its `WHERE`, and the
            // subquery bodies inside it — read the yield scope (source
            // and output names alike), the same
            // [`show::show_where_scope`](crate::validate::show) policy
            // the clause's own row expressions read, so a body nested in
            // a SHOW `WHERE` sees the clause's columns exactly as the
            // `WHERE` itself does.
            other => {
                let mut view = self.clone();
                if let Some(info) = crate::show_columns::catalog_info(other) {
                    view.bind_names(crate::validate::show::show_where_scope(&info));
                }
                view
            }
        }
    }

    /// The scope a subquery body nested inside a clause's expressions
    /// starts from: the clause's expression view, with every visible name
    /// marked [`Carry::Visible`] so a body `WITH` does not narrow the
    /// enclosing row. Any enclosing naked-`CALL` import boundary on
    /// `self.enclosing` stays armed so an unimported outer variable still
    /// cannot leak through a nested expression subquery.
    pub(crate) fn subquery_body_seed(&self, clause: &Clause) -> ExprScope {
        let mut view = self.expression_view(clause);
        // An expression subquery sees the enclosing row for its whole
        // length: a body `WITH` does not narrow it (REL8-2023 issue 51).
        view.keep_visible();
        view
    }

    /// The scope a subquery body nested inside a clause's input-position
    /// expressions starts from — a `WITH`/`RETURN`'s projection items, a
    /// `CALL` procedure's arguments, a `VALUE` definition's expression, or
    /// any other pre-bind clause input: the clause's input scope, with every
    /// visible name marked [`Carry::Visible`] and any enclosing naked-`CALL`
    /// import boundary preserved — these expressions evaluate against the
    /// input, never against bindings or projections the same clause introduces.
    pub(crate) fn subquery_input_seed(&self) -> ExprScope {
        let mut input = self.clone();
        input.keep_visible();
        input
    }

    /// The seed for a CALL-subquery body's arm, derived from one source
    /// at the recursive boundary: the names as the caller derived them
    /// (already restricted to what the body sees) as the map's keys,
    /// with the caller's kind classification for exactly those names —
    /// an outer node stays a node inside the body, a name the body
    /// cannot see carries no kind into it. The import boundary is not
    /// the seed's to decide: [`Self::carry_outer_boundary`] sets it, at
    /// the call boundary the boundary policy belongs to.
    pub(crate) fn seeded(names: IdentHashSet<SmallName>, caller: &ExprScope) -> ExprScope {
        let entries = names
            .iter()
            .map(|name| {
                (
                    name.clone(),
                    NameInfo {
                        kind: caller.kind_of(name),
                        carry: None,
                    },
                )
            })
            .collect();
        ExprScope {
            entries,
            enclosing: Enclosing::None,
        }
    }

    /// Arm the CALL-subquery import boundary: the enclosing statement's
    /// names, which the carrier's boundary rule
    /// ([`Self::reject_unimported_outer_refs`]) reads. Only a naked
    /// `CALL { … }` body's arms carry it — the leading importing WITH
    /// is evaluated against the outer row, and a name read past that
    /// boundary is the leak; a scope clause's imports stay visible for
    /// the whole body, so those arms carry none (the planner's binder
    /// owns unimported names there).
    pub(crate) fn carry_outer_boundary(&mut self, outer: IdentHashSet<SmallName>) {
        self.enclosing = Enclosing::Boundary(outer);
    }

    /// Make the scope's names always visible for the body — the scope
    /// clause's imports, or an expression subquery's enclosing scope —
    /// as one mark pass over the entries ([`Carry::Visible`]), so
    /// [`Self::projected`] re-adds them after every `WITH`. A VALUE
    /// constant keeps its stronger [`Carry::Value`] survival. The naked
    /// `CALL { … }` arm does not call this: its leading importing `WITH`
    /// is an ordinary projection whose imports end at the next `WITH`.
    pub(crate) fn keep_visible(&mut self) {
        for info in self.entries.values_mut() {
            if info.carry.is_none() {
                info.carry = Some(Carry::Visible);
            }
        }
    }

    /// The WITH/RETURN projection of the whole carrier — one derivation
    /// over the one projection fold both scope carriers share
    /// ([`super::projected_entries`], the map's [`NameInfo`] payload
    /// instantiation): a `*` passes every entry through (name,
    /// kind and carry together), every other item contributes its
    /// effective name with the kind its expression classified to. The
    /// carried names then survive a projection that does not project
    /// them, one carry rule for both sources: a VALUE constant keeps its
    /// name and its kind (the constant's value is still that kind, only
    /// its binding expression re-derived), while an always-visible
    /// import is re-added only where the projection dropped it, its kind
    /// re-decided by a projection that re-emits it.
    pub(crate) fn projected(&self, items: &[ReturnItem]) -> ExprScope {
        ExprScope {
            entries: super::projected_entries(items, &self.entries),
            enclosing: self.enclosing.clone(),
        }
    }

    /// The WHERE view over a same-clause projection's own committed
    /// carrier — the projection the caller already derived through
    /// [`Self::projected`], so the one fold is computed once and consumed
    /// twice: the input plus the projection's output. The names add; the
    /// kinds *overlay* — every name the projection emits first
    /// loses the input's classification, then gains the projection's —
    /// so a projected name's classification, including the decision that
    /// it has none (a same-clause re-projection to a per-row expression),
    /// always supersedes the input's stale one. The input's carry is
    /// what survives: the view is mid-clause, before the projection
    /// commits (the projection's own per-name carry reads the input's,
    /// so the overlay needs no second derivation).
    pub(crate) fn with_projection(&self, projected: &ExprScope) -> ExprScope {
        let mut entries = self.entries.clone();
        for (name, info) in &projected.entries {
            entries.insert(name.clone(), info.clone());
        }
        ExprScope {
            entries,
            enclosing: self.enclosing.clone(),
        }
    }

    /// The CALL-subquery import boundary: a name the enclosing statement
    /// bound but this body never imported is `UndefinedVariable`, not a
    /// silent read of the enclosing row (live 2026.10: a naked
    /// `CALL { … }` body sees only what its leading importing WITH
    /// names). A name bound *nowhere* is left to the planner's binder,
    /// which owns its own diagnostic. Top-level and scope-clause
    /// expression subqueries carry `Enclosing::None`; an expression
    /// subquery nested inside a naked `CALL` inherits its enclosing
    /// boundary so unimported outer names still cannot leak.
    pub(crate) fn reject_unimported_outer_refs(&self, expr: &Expr) -> Result<(), EngineError> {
        let Enclosing::Boundary(outer) = &self.enclosing else {
            return Ok(());
        };
        let mut vars = IdentHashSet::default();
        collect_expr_variables(expr, &mut vars);
        // The canonical undefined-name check over the collected reads
        // ([`check_names_allowed`], sorted-first offender): a name is
        // allowed when this body bound it, or when the boundary does not
        // carry it — a name bound *nowhere* is left to the planner's
        // binder, which owns its own diagnostic.
        check_names_allowed(&vars, |name| {
            self.entries.contains_key(name) || !outer.contains(name)
        })
    }
}

impl NameSet for ExprScope {
    fn contains_name(&self, name: &SmallName) -> bool {
        self.entries.contains_key(name)
    }
}

impl NameBinding for ExprScope {
    /// Fresh-declaration insert: ensures `name` is present without
    /// discarding an existing kind classification (clauses that rebind a
    /// potentially shadowed name to an unconstrained value call
    /// [`Self::rebind_untyped`] instead).
    fn bind_name(&mut self, name: SmallName) {
        self.entries.entry(name).or_default();
    }
}
