//! The executor's scope carrier ([`ExecScope`], ADR-0811) — the seeding ladder
//! and VALUE/star-exclusion state every stage, part, and nested-body entry
//! rides — plus re-exports for the scope-name ([`names`]) and row-binding
//! ([`row`]) submodules.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use relate_core::{Result, Value};
use relate_ir::{Projection, ValueClause};
use relate_names::SmallName;

use crate::eval::ValueScope;
use crate::overlay::{ActiveValueFrame, ExecGraph, ValueScopeGuard};
use crate::row::Row;

mod names;
mod row;

pub(crate) use names::{
    fill_columns, for_each_pattern_bound_name, has_duplicate_names, has_star_item,
    is_shadowed_by_projection, is_star_item, names_output, projection_collides_with_internal_names,
    projection_names, projects_name, reads_incoming_only, result_column, return_columns,
    scope_names_before_call, shadowed_names, star_scope_names_seeded, terminal_return_items,
};
pub(crate) use row::{
    carry_scope_bindings, nested_seed_row, refresh_rows, star_distinct_columns, star_keeps_binding,
    visible_keys, visible_keys_excluding, BodySeed,
};

use row::carry_into_row;

/// The executor's one scope carrier: the bindings an importing body or
/// VALUE definitions keep visible across the clauses that run under
/// them, the VALUE definitions' own names, the star exclusion those
/// names carry past projection boundaries, and the preceding `NEXT`
/// stage's exported column names (`seed_columns`) for empty-table
/// `RETURN *` / `WITH *` and void `OPTIONAL CALL` scope expansion.
/// Empty and absent mean the same thing at every consumer — the entries
/// gate on [`Self::is_empty`] and thread `Option<&Self>` — and the
/// exclusion is always a subset of `value_names` ([`eval_value_defs`]
/// seeds both together and every advance derives from the names), so
/// "no VALUE names" carries "nothing excluded" as a fact of the value.
/// All fields are private: every read rides an accessor and every
/// mutation a scope-owned operation, so the subset invariant and the
/// precedence rules are enforced here, never restated at a call site.
#[derive(Clone)]
pub(crate) struct ExecScope {
    bindings: Arc<Row>,
    value_names: Arc<HashSet<String>>,
    star_excluded: Arc<HashSet<String>>,
    seed_columns: Vec<String>,
}

impl Default for ExecScope {
    /// The empty scope, built from one shared set of empty carriers: a
    /// nested body's stage entry starts from this on every pass, and the
    /// derived `Default` allocated three `Arc`s (and freed them again) each
    /// time. The clone is three reference-count bumps; the first mutation
    /// copies on write.
    fn default() -> Self {
        static EMPTY: std::sync::LazyLock<ExecScope> = std::sync::LazyLock::new(|| ExecScope {
            bindings: Arc::new(Row::new()),
            value_names: Arc::new(HashSet::new()),
            star_excluded: Arc::new(HashSet::new()),
            seed_columns: Vec::new(),
        });
        EMPTY.clone()
    }
}

// The borrowed view ([`Scope`]) lives in [`super::scope_view`]; re-exported
// here as the module its consumers already name.
pub(crate) use super::scope_view::Scope;

/// Where [`ExecScope::enter_defs_with`] draws the base row beneath this
/// scope's bindings when evaluating VALUE definitions.
enum DefsBase<'a> {
    /// An explicit importing row (or `crate::ctx::empty_row()` when none).
    Imports(&'a Row),
    /// The first row of the stage's seed list, falling back to the empty
    /// row when the seed list is empty.
    FirstSeed,
}

impl ExecScope {
    /// An owned scope carrying only `row`'s bindings — the owned twin of
    /// [`Scope::Imports`], for a consumer that must hold the scope past
    /// the borrow (a `FOREACH` body's or a streamed `WITH`'s inner scope).
    pub(crate) fn from_imports(row: &Row) -> Self {
        Self {
            bindings: Arc::new(row.clone()),
            ..Self::default()
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.bindings.is_empty()
            && self.value_names.is_empty()
            && self.star_excluded.is_empty()
            && self.seed_columns.is_empty()
    }

    /// The bindings the scope keeps visible across the clauses that run
    /// under it — read by the projections and carries that re-attach
    /// them; every mutation is a scope-owned operation
    /// ([`Self::adopt_imports`], [`Self::enter_stage`]).
    pub(crate) fn bindings(&self) -> &Row {
        &self.bindings
    }

    /// The VALUE definitions' own names — the names whose bindings the
    /// scope-constant row ([`Self::value_consts_row`]) carries.
    pub(crate) fn value_names(&self) -> &HashSet<String> {
        &self.value_names
    }

    /// The star exclusion the VALUE names carry past projection
    /// boundaries — always a subset of [`Self::value_names`], advanced
    /// only by the scope's own WITH-boundary operations
    /// ([`Self::advance_for_with`],
    /// [`Self::advance_exclusion_for_with`], [`Self::for_next_stage`]).
    pub(crate) fn star_excluded(&self) -> &HashSet<String> {
        &self.star_excluded
    }

    /// The preceding `NEXT` stage's exported column names — empty on an
    /// opening stage, populated by [`Self::for_next_stage`] so empty-table
    /// `RETURN *` / `WITH *` and void `OPTIONAL CALL` scope walks know the
    /// columns inherited from the previous stage even when zero rows flow.
    pub(crate) fn seed_columns(&self) -> &[String] {
        &self.seed_columns
    }

    /// Adopt `imports` into the scope: a binding already present is the
    /// body's own value and wins — the scope row loses to the stage's
    /// VALUE bindings. The one home of that precedence, so no caller
    /// reaches through the bindings row to re-state it.
    pub(crate) fn adopt_imports(&mut self, imports: &Row) {
        if imports.is_empty() {
            return;
        }
        // An empty scope adopts the importing row as its own bindings: one
        // clone, with no copy-on-write of the shared empty row first.
        if self.bindings.is_empty() {
            self.bindings = Arc::new(imports.clone());
            return;
        }
        carry_into_row(Arc::make_mut(&mut self.bindings), imports);
    }

    /// The VALUE definitions' own bindings as the scope-constant row the
    /// predicate compilers and the candidate funnel read — the empty row
    /// when no VALUE name carries a binding (no scope constants), which
    /// is the row every scope-free consumer already spells.
    pub(crate) fn value_consts_row(&self) -> Row {
        value_bindings(&self.value_names, &self.bindings)
    }

    /// The NEXT stage's scope: the same bindings and VALUE names, the
    /// exclusion recomputed over what this stage exported — the one
    /// star-exclusion relation ([`star_excluded_beyond`]) — and the
    /// exported column names carried as `seed_columns` for empty-table
    /// star expansion in the next stage.
    pub(crate) fn for_next_stage(&self, exported: &[String]) -> Self {
        Self {
            bindings: Arc::clone(&self.bindings),
            value_names: Arc::clone(&self.value_names),
            star_excluded: Arc::new(star_excluded_beyond(&self.value_names, exported)),
            seed_columns: exported.to_vec(),
        }
    }

    /// This scope with one shadowed name dropped: a `FOREACH` loop
    /// variable's or a scoped expression's own spelling is the body's,
    /// never the enclosing definition's.
    pub(crate) fn without_shadowed(&self, shadowed: &SmallName) -> Self {
        let mut next = self.clone();
        shadowed.with_str(|name| {
            Arc::make_mut(&mut next.bindings).shift_remove(name);
            Arc::make_mut(&mut next.value_names).remove(name);
            Arc::make_mut(&mut next.star_excluded).remove(name);
        });
        next
    }

    /// The one VALUE-seeding prelude every stage, part and nested-body
    /// seam runs: evaluate `defs` over `base` into this scope, then
    /// carry the scope's bindings into `rows` (a binding already present
    /// is the row's own value and wins). Each seam supplies only its
    /// base row — a UNION part enters the same way over a clone of the
    /// stage's scope.
    pub(crate) fn enter_stage(
        &mut self,
        graph: &ExecGraph<'_>,
        defs: &[ValueClause],
        base: &Row,
        params: &BTreeMap<String, Value>,
        rows: &mut [Row],
    ) -> Result<()> {
        eval_value_defs(graph, defs, base, params, self)?;
        self.carry_into(rows);
        Ok(())
    }

    /// Shared VALUE-definition evaluation core behind [`Self::enter_defs`]
    /// and [`Self::enter_defs_over_seed`]: guards empty `defs` once, layers
    /// `self.bindings` over the chosen base row, and delegates to
    /// [`Self::enter_stage`].
    fn enter_defs_with(
        &mut self,
        graph: &ExecGraph<'_>,
        base_kind: DefsBase<'_>,
        defs: &[ValueClause],
        params: &BTreeMap<String, Value>,
        rows: &mut [Row],
    ) -> Result<()> {
        if defs.is_empty() {
            return Ok(());
        }
        let base = {
            let imports = match base_kind {
                DefsBase::Imports(row) => row,
                // When zero seed rows enter the stage, evaluate stage-level
                // VALUE definitions over the empty row so scope constants
                // stay defined for empty-table projections.
                DefsBase::FirstSeed => rows.first().unwrap_or(crate::ctx::empty_row()),
            };
            let mut base: Row = Row::clone(&self.bindings);
            carry_into_row(&mut base, imports);
            base
        };
        self.enter_stage(graph, defs, &base, params, rows)
    }

    /// Evaluate this level's VALUE `defs` into the scope over its own
    /// bindings with `imports` beneath them (a scope binding wins; the
    /// empty row beneath none — the layering helper's own no-op). The
    /// scope itself never adopts `imports`: whether the importing row
    /// becomes the resulting scope's own bindings is the caller's policy
    /// ([`Self::adopt_imports`], applied ahead of this call in
    /// [`Self::under`]).
    pub(crate) fn enter_defs(
        &mut self,
        graph: &ExecGraph<'_>,
        imports: &Row,
        defs: &[ValueClause],
        params: &BTreeMap<String, Value>,
        rows: &mut [Row],
    ) -> Result<()> {
        self.enter_defs_with(graph, DefsBase::Imports(imports), defs, params, rows)
    }

    /// The scope a clause list runs under, prepared the one way every
    /// stage and UNION part entry shares: the parent scope cloned, the
    /// importing scope row's bindings adopted ([`Self::adopt_imports`] —
    /// never over a bound name; pass `crate::ctx::empty_row()` when no
    /// importing row applies), and the list's own VALUE definitions
    /// evaluated over the resulting working record into `seeds` — the
    /// same [`Self::enter_defs`] ladder half the stage entry above ends
    /// in. Every stage and UNION part entry rides this one derivation —
    /// never `seeds.first()` — so empty and multi-row NEXT stages see
    /// the exact scope constants.
    pub(crate) fn under(
        graph: &ExecGraph<'_>,
        parent: &Self,
        imports: &Row,
        defs: &[ValueClause],
        params: &BTreeMap<String, Value>,
        seeds: &mut [Row],
    ) -> Result<Self> {
        let mut scope = parent.clone();
        scope.adopt_imports(imports);
        scope.enter_defs(graph, crate::ctx::empty_row(), defs, params, seeds)?;
        Ok(scope)
    }

    /// [`Self::under`] only when something is in force — the parent's
    /// bindings, VALUE names or NEXT columns, or the level's own `defs`.
    /// With nothing in force, `None`: the importing row alone is the whole
    /// scope ([`Scope::Imports`]), borrowed with no clone, and `seeds` are
    /// untouched (`under` would only adopt the imports into an empty
    /// clone and evaluate no definitions).
    pub(crate) fn under_in_force(
        graph: &ExecGraph<'_>,
        parent: &Self,
        imports: &Row,
        defs: &[ValueClause],
        params: &BTreeMap<String, Value>,
        seeds: &mut [Row],
    ) -> Result<Option<Self>> {
        if parent.is_empty() && defs.is_empty() {
            return Ok(None);
        }
        Self::under(graph, parent, imports, defs, params, seeds).map(Some)
    }

    /// Evaluate this level's VALUE `defs` into the scope over the seeds'
    /// own driving row (the first seed — the row the definitions'
    /// expressions read — or the empty row when the seed list is empty)
    /// with the scope's bindings above it, carrying the results into every
    /// seed — the subquery fold's stage and part preludes and the streamed
    /// read entry's stage step. Unlike [`Self::under`] the driving row is a
    /// base, never an import: the scope does not adopt it.
    pub(crate) fn enter_defs_over_seed(
        &mut self,
        graph: &ExecGraph<'_>,
        defs: &[ValueClause],
        params: &BTreeMap<String, Value>,
        rows: &mut [Row],
    ) -> Result<()> {
        self.enter_defs_with(graph, DefsBase::FirstSeed, defs, params, rows)
    }

    /// Re-attach the scope's bindings into `rows` — the seeding tail
    /// [`Self::enter_stage`] ends in, read by the seams that carry
    /// without evaluating (a NEXT stage's seeds, a body scope's row).
    pub(crate) fn carry_into(&self, rows: &mut [Row]) {
        if !self.bindings.is_empty() {
            carry_scope_bindings(rows, &self.bindings);
        }
    }

    /// The WITH-boundary star-exclusion advance as the one operation
    /// that keeps every copy of the set in step: recompute the exclusion
    /// ([`advance_star_excluded_for_with`]) and re-publish it to the
    /// graph's active value frame — the clause loop's scope and the
    /// frame the expression evaluator reads cannot diverge when this is
    /// the only mutator of either.
    pub(crate) fn advance_for_with(&mut self, graph: &ExecGraph<'_>, items: &[Projection]) {
        if self.value_names.is_empty() {
            return;
        }
        advance_star_excluded_for_with(
            Arc::make_mut(&mut self.star_excluded),
            &self.value_names,
            items,
        );
        graph.update_top_star_excluded(&self.star_excluded);
    }

    /// The same WITH-boundary advance without the frame re-publish —
    /// the streaming chain's classification-time twin of
    /// [`Self::advance_for_with`]: the chain classifies its stages
    /// before any of them runs, so it steps its working copy's exclusion
    /// here and leaves the re-publish to the runs.
    pub(crate) fn advance_exclusion_for_with(&mut self, items: &[Projection]) {
        advance_star_excluded_for_with(
            Arc::make_mut(&mut self.star_excluded),
            &self.value_names,
            items,
        );
    }

    /// This scope as the typed active-frame value — the named pair
    /// ([`ActiveValueFrame`]) the evaluator's stack and the per-row
    /// constructions read, never two positional sets a call site could
    /// transpose.
    fn frame(&self) -> ActiveValueFrame {
        ActiveValueFrame {
            value_names: HashSet::clone(&self.value_names),
            star_excluded: HashSet::clone(&self.star_excluded),
        }
    }

    /// Publish this scope as the graph's active VALUE frame — the one
    /// boundary every publisher rides (the clause loop, the streaming
    /// stages and parts, the seeding prelude): the pair crosses typed
    /// and named, and "no VALUE names" publishes no frame at all
    /// (`ActiveValueStack::push`'s no-op guard). The guard borrows the
    /// graph, never this scope.
    pub(crate) fn publish<'g>(&self, graph: &'g ExecGraph<'_>) -> ValueScopeGuard<'g> {
        graph.push_value_scope(self.frame())
    }

    fn lifted_parts(
        value_names: &HashSet<String>,
        star_excluded: &HashSet<String>,
        row: &Row,
    ) -> Self {
        if value_names.is_empty() {
            return Self::default();
        }
        Self {
            bindings: Arc::new(value_bindings(value_names, row)),
            value_names: Arc::new(value_names.clone()),
            star_excluded: Arc::new(star_excluded.clone()),
            seed_columns: Vec::new(),
        }
    }

    /// The scope `value_names` names, its bindings lifted off `row`: the
    /// one per-row construction an operator (a `WHEN` arm's driving row)
    /// and a nested-body entry (the expression evaluator's active frame)
    /// build a row-derived scope through — the frame arrives as the
    /// typed value it is, never raw name sets at the call site.
    pub(crate) fn lifted(frame: &ActiveValueFrame, row: &Row) -> Self {
        Self::lifted_parts(&frame.value_names, &frame.star_excluded, row)
    }

    /// [`Self::lifted`] over this scope's own names and exclusion — a
    /// `WHEN` arm's per-row scope from the enclosing one, without cloning
    /// an intermediate [`ActiveValueFrame`].
    pub(crate) fn lifted_from(&self, row: &Row) -> Self {
        Self::lifted_parts(&self.value_names, &self.star_excluded, row)
    }
}

/// Extract the subset of bindings in `from` named by `value_names` — shared
/// by [`ExecScope::value_consts_row`] and [`ExecScope::lifted_parts`].
fn value_bindings(value_names: &HashSet<String>, from: &Row) -> Row {
    let mut out = Row::new();
    for name in value_names {
        if let Some(value) = from.get(name) {
            out.insert(name.clone(), value.clone());
        }
    }
    out
}

/// The one star-exclusion relation: the VALUE names `visible` does not
/// carry — the set a projection boundary leaves excluded. Read by the
/// WITH-boundary advance ([`advance_star_excluded_for_with`], whose
/// `visible` is the boundary's kept names) and the NEXT-stage scope
/// ([`ExecScope::for_next_stage`], whose `visible` is the stage's
/// exported columns).
fn star_excluded_beyond(value_names: &HashSet<String>, visible: &[String]) -> HashSet<String> {
    value_names
        .iter()
        .filter(|name| !visible.iter().any(|kept| kept == *name))
        .cloned()
        .collect()
}

/// The WITH-boundary star-exclusion advance, as the pure relation both
/// exclusion owners read: a `WITH` without `*` keeps exactly its items'
/// names visible, one with `*` keeps every currently-visible binding
/// plus its explicit items — so only an explicitly projected VALUE name
/// ever leaves the exclusion. The clause loop wraps it with the frame
/// re-publish ([`ExecScope::advance_for_with`]); the streaming stage
/// chain advances its own working set with it
/// ([`ExecScope::advance_exclusion_for_with`]).
fn advance_star_excluded_for_with(
    star_excluded: &mut HashSet<String>,
    value_names: &HashSet<String>,
    items: &[Projection],
) {
    if value_names.is_empty() {
        return;
    }
    let projected = projection_names(items);
    let visible: Vec<String> = if has_star_item(items) {
        value_names
            .iter()
            .filter(|name| !star_excluded.contains(*name))
            .cloned()
            .chain(projected)
            .collect()
    } else {
        projected
    };
    *star_excluded = star_excluded_beyond(value_names, &visible);
}

/// The one shared empty name set — the empty spelling of every set-typed
/// optional fact ([`ProjectionClass::new`](super::classification::ProjectionClass::new)'s
/// star exclusion, the test constructions' bare groups, the degenerate
/// residual's scope): an empty set means "nothing excluded/kept" at
/// every reader, so the fact carries the set and this is the one empty
/// it can point at.
pub(crate) fn empty_name_set() -> &'static HashSet<String> {
    static EMPTY: std::sync::OnceLock<HashSet<String>> = std::sync::OnceLock::new();
    EMPTY.get_or_init(HashSet::new)
}

fn eval_value_defs(
    graph: &ExecGraph<'_>,
    defs: &[ValueClause],
    base_row: &Row,
    params: &BTreeMap<String, Value>,
    scope: &mut ExecScope,
) -> Result<()> {
    if defs.is_empty() {
        return Ok(());
    }
    for clause in defs {
        // The evaluation row, built once per definition clause as the
        // base row with the scope's bindings carried in — the base row's
        // value wins a name collision, the scope's bindings fill the
        // names it has not, the one precedence [`carry_into_row`] spells
        // — and dropped with the clause: the scope's bindings are the
        // one authority every evaluated binding lands in, so no second
        // row is kept in step by hand.
        let mut working = base_row.clone();
        carry_into_row(&mut working, &scope.bindings);
        let mut evaluated = Vec::with_capacity(clause.bindings.len());
        {
            let _guard = scope.publish(graph);
            for binding in &clause.bindings {
                let value = crate::eval::eval(graph, &working, &binding.expr, params)?;
                evaluated.push((binding.name.to_string(), value));
            }
        }
        for (name, value) in evaluated {
            Arc::make_mut(&mut scope.bindings).insert(name.clone(), value);
            Arc::make_mut(&mut scope.value_names).insert(name.clone());
            Arc::make_mut(&mut scope.star_excluded).insert(name);
        }
    }
    Ok(())
}

/// Whether the driving `row` carries nothing but this VALUE scope's
/// constants — the kernel and scan-filter entry gates' one proof (the
/// row is the scope's, so the clause's pattern matching starts
/// unbound). An empty row trivially qualifies; a row with any binding
/// the constants do not carry disqualifies.
pub(crate) fn seed_is_scope_only(row: &Row, scope: ValueScope<'_>) -> bool {
    row.is_empty()
        || scope
            .consts()
            .is_some_and(|sc| row.iter().all(|(k, v)| sc.get(k) == Some(v)))
}
