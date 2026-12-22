//! The seeded body core every nested body runs through — `CALL`
//! subqueries, conditional branches, IN TRANSACTIONS batches and the
//! EXISTS/COUNT/COLLECT expression bodies: how a body's rows and columns
//! are scoped ([`BodyScope`], [`BodyEntry`]), the UNION arms' column policy
//! ([`ArmColumns`]), and the core that folds a body's parts and recurses
//! into its NEXT stages ([`execute_query_seeded_in_scope`]). A stage's
//! prelude evaluates its VALUE definitions over the importing row
//! ([`ExecScope::enter_defs`]); each UNION part then enters under the
//! stage scope ([`BodyScope::part_entry`], [`ExecScope::under_in_force`])
//! and runs through the one part runner ([`run_part`]), serial or
//! parallel alike. The `CALL` clause's own import policy —
//! its seeds and the naked form's per-arm imports — lives in `call`.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};

use relate_core::{Result, Value};
use relate_ir::{Clause, Query, SingleQuery};

use crate::ctx::{ExecCtx, QueryCtx};
use crate::overlay::ExecGraph;
use crate::row::Row;

use super::aggregate::EmptyKeylessAgg;
use super::dispatch::run_nested_clauses;
use super::row_production::stage_projects_rows;
use super::scope::{carry_scope_bindings, empty_name_set, BodySeed, ExecScope, Scope};
use super::seeded_count::resolve_seed_names;
use super::stage_walk::next_seeds;
use super::stats_short_circuit::SeedShape;
use super::{rows_as_result, QueryResult};

/// The importing scope a body runs under. A scope clause's import set is
/// not part of it: it rides [`BodyEntry::imports`].
#[derive(Clone, Copy)]
pub(crate) enum BodyScope<'a> {
    /// No importing scope: the statement's own rows ([`execute_query_seeded`]).
    Unscoped,
    /// The driving row is the body's importing scope: a `WHEN` branch body
    /// (CIP-213's by-table semantics: the branch sees the whole driving
    /// row), a scope-clause `CALL (vars) { … }` / `CALL (*) { … }` body, and
    /// every NEXT stage after a naked body's first.
    RowScope(&'a Row),
    /// The naked `CALL { … }` body: each UNION arm sees only the names its
    /// own leading importing `WITH` pulls in, so each arm restricts the seed
    /// ([`Self::part_entry`]) instead of taking the stage's union. `scope`
    /// is the stage seed's starting row (the stage definitions, the NEXT
    /// carry); `arm_seed` is the `CALL` clause's per-arm restriction.
    NakedCall {
        scope: &'a Row,
        arm_seed: &'a dyn Fn(&SingleQuery) -> Result<Row>,
    },
}

/// One UNION part's entry ([`BodyScope::part_entry`]): the part's seed rows
/// and the importing row its definitions evaluate over.
pub(crate) struct PartEntry<'a> {
    pub(crate) seeds: Vec<Row>,
    pub(crate) importing: Cow<'a, Row>,
}

impl<'a> BodyScope<'a> {
    /// One UNION part's entry, resolved from the body's form. Every form
    /// but the naked one hands the part the stage's seeds — taken by the
    /// `last` part, cloned for the others — over its whole scope row. The
    /// naked arm instead builds its one seed from its own imports (carrying
    /// the stage's values into it): a naked body is entered on exactly one
    /// stage seed ([`Self::NakedCall`] is only ever the first stage of one
    /// `CALL` row), which the arm's restriction replaces, so it neither
    /// takes nor clones that row.
    fn part_entry(
        &self,
        part: &SingleQuery,
        stage_seeds: &mut Vec<Row>,
        last: bool,
        stage_values: &ExecScope,
    ) -> Result<PartEntry<'a>> {
        match *self {
            BodyScope::NakedCall { arm_seed, .. } => {
                debug_assert_eq!(stage_seeds.len(), 1, "a naked CALL stage has one seed row");
                let importing = arm_seed(part)?;
                let mut row = importing.clone();
                stage_values.carry_into(std::slice::from_mut(&mut row));
                Ok(PartEntry {
                    seeds: vec![row],
                    importing: Cow::Owned(importing),
                })
            }
            BodyScope::Unscoped | BodyScope::RowScope(_) => {
                let seeds = if last {
                    std::mem::take(stage_seeds)
                } else {
                    stage_seeds.clone()
                };
                Ok(PartEntry {
                    seeds,
                    importing: Cow::Borrowed(self.scope_row()),
                })
            }
        }
    }

    /// The scope a NEXT stage runs under: a naked body's later stages see
    /// the stage seed's row whole — only its first stage restricts per arm.
    fn for_next_stage(self) -> Self {
        match self {
            BodyScope::NakedCall { scope, .. } => BodyScope::RowScope(scope),
            BodyScope::Unscoped | BodyScope::RowScope(_) => self,
        }
    }

    /// The row the body's bindings stay visible from (empty when unscoped).
    fn scope_row(&self) -> &'a Row {
        match *self {
            BodyScope::Unscoped => crate::ctx::empty_row(),
            BodyScope::RowScope(scope) | BodyScope::NakedCall { scope, .. } => scope,
        }
    }
}

/// A body's import form: a scope-clause `CALL` body carries its import
/// set, which the clause's merge and the UNION arm strip both exclude;
/// every other body — the naked `CALL { … }` (it imports per arm), a
/// conditional branch, an expression or statement body — has none.
#[derive(Clone, Copy)]
pub(crate) enum CallImports<'a> {
    Naked,
    /// A parser-wrapped braced composite block (`CallOrigin::BracedBlock`):
    /// sees the full enclosing row across internal `WITH`/`NEXT` stages
    /// (`BodyScope::RowScope`), but excludes no columns from its own export.
    BracedBlock,
    Scoped(&'a HashSet<String>),
}

impl<'a> CallImports<'a> {
    /// The form of an optional import set (a `CALL` clause's
    /// `scope_imports` answer).
    pub(crate) fn of(imports: Option<&'a HashSet<String>>) -> Self {
        imports.map_or(Self::Naked, Self::Scoped)
    }

    /// The column names the body's export never overwrites in the merge.
    pub(crate) fn excluded(self) -> &'a HashSet<String> {
        match self {
            Self::Naked | Self::BracedBlock => empty_name_set(),
            Self::Scoped(imports) => imports,
        }
    }
}

/// How a body's rows and columns are scoped — the one prepared entry the
/// seeded core runs a body under: the importing scope its bindings stay
/// visible from ([`BodyScope`]), its import form ([`CallImports`]), the
/// VALUE definitions in force around it (`None` when the caller carries
/// none), and the UNION arms' column policy ([`ArmColumns`]). One value,
/// so the core's callers and its own NEXT-stage recursion never
/// hand-assemble the fields.
#[derive(Clone, Copy)]
pub(crate) struct BodyEntry<'a> {
    pub(crate) scope: BodyScope<'a>,
    pub(crate) imports: CallImports<'a>,
    pub(crate) values: Option<&'a ExecScope>,
    pub(crate) arms: ArmColumns<'a>,
    pub(crate) empty_keyless_agg: EmptyKeylessAgg,
}

/// The unscoped form: the statement's own `seeds`, no imports, no values.
pub(crate) fn execute_query_seeded(
    graph: &ExecGraph<'_>,
    query: &Query,
    params: &BTreeMap<String, Value>,
    seeds: Vec<Row>,
    qctx: QueryCtx<'_>,
) -> Result<QueryResult> {
    execute_query_seeded_in_scope(
        graph,
        query,
        params,
        seeds,
        qctx,
        BodyEntry {
            scope: BodyScope::Unscoped,
            imports: CallImports::Naked,
            values: None,
            arms: ArmColumns::AsProduced,
            empty_keyless_agg: EmptyKeylessAgg::Identity,
        },
    )
}

/// Run a `COUNT`/`COLLECT`/`EXISTS` expression body over its driving `seed`
/// row: the unscoped core, with UNION arms comparing over their declared
/// names ([`ArmColumns::DeclaredOnly`]) so a `RETURN *` arm does not widen
/// by the outer bindings the body implicitly imports. `values` — the VALUE
/// definitions in force around the expression — is the one scope an
/// expression body ever gets; `empty_keyless_agg` carries the expression
/// subquery's empty-input keyless-`WITH` policy explicitly without riding
/// [`ExecScope`].
pub(crate) fn execute_expression_body(
    graph: &ExecGraph<'_>,
    query: &Query,
    params: &BTreeMap<String, Value>,
    seed: &BodySeed,
    values: &ExecScope,
    empty_keyless_agg: EmptyKeylessAgg,
    qctx: QueryCtx<'_>,
) -> Result<QueryResult> {
    execute_query_seeded_in_scope(
        graph,
        query,
        params,
        vec![seed.to_row()],
        qctx,
        BodyEntry {
            scope: BodyScope::Unscoped,
            imports: CallImports::Naked,
            values: Some(values),
            arms: ArmColumns::DeclaredOnly(seed.bindings()),
            empty_keyless_agg,
        },
    )
}

/// How a body's UNION arms join the fold — the caller's base choice
/// ([`Self::AsProduced`], or [`Self::DeclaredOnly`] for a body driven
/// by an enclosing row) refined once per stage with the stage's own
/// facts (its import set, whether it projects rows, and whether a NEXT
/// stage consumes its output) by [`union_arm_policy`], the one
/// classifier that reads them off the `Query`. One enum carries both,
/// so a caller's choice and the stage's refinement are the same
/// vocabulary — never an input enum mapped to an output enum through
/// anonymous booleans.
#[derive(Clone, Copy)]
pub(crate) enum ArmColumns<'a> {
    /// Compare each arm as produced (the naked `CALL { … }` and
    /// conditional callers' historical rule).
    AsProduced,
    /// A scope-clause body that exports rows: drop the star-excluded
    /// imports, then compare — the caller's merge is over exported names
    /// only.
    StripImports(&'a HashSet<String>),
    /// A body driven by an enclosing row (a `WHEN` branch, a
    /// `COUNT`/`COLLECT` expression body) whose arms are a UNION: each
    /// arm keeps the driving row's bindings only when it declares them
    /// itself, so the arms compare over the plan's declared shape
    /// ([`relate_planner::branch_arm_declared_columns`]) — a `RETURN *`
    /// arm carries the whole row at runtime but declares only its own
    /// names.
    DeclaredOnly(&'a Row),
    /// A scope-clause body whose result never reaches a caller: its arms
    /// are neither stripped nor compared, because their shape is
    /// arbitrary.
    Uncompared,
}

impl ArmColumns<'_> {
    /// The one arm transform: strip when the policy says so, and hand the
    /// compare-vs-no-compare choice to the fold's merge (which aligns
    /// against its own accumulator).
    fn apply(
        self,
        result: QueryResult,
        clauses: &[Clause],
    ) -> Result<(QueryResult, super::union::Align)> {
        Ok(match self {
            Self::DeclaredOnly(row) => (
                strip_undeclared_scope_columns(result, row, clauses)?,
                super::union::Align::Compare,
            ),
            // The runtime half of the import rule: a row-derived arm
            // result (`rows_as_result`) carries every binding of the row,
            // the body's imports among them, while the exported shape
            // excludes them; without the drop the fold compares unlike
            // shapes and the caller's merge would see columns it must
            // ignore anyway. NEXT-carried names are not imports, so they
            // stay exported (CIP-213).
            Self::StripImports(imports) => {
                (drop_columns(result, imports), super::union::Align::Compare)
            }
            Self::AsProduced => (result, super::union::Align::Compare),
            Self::Uncompared => (result, super::union::Align::Uncompared),
        })
    }
}

/// One arm policy for the whole stage: the caller's base arm choice
/// ([`ArmColumns`]) refined with the stage's three facts — its import
/// set, whether it projects rows, and whether a NEXT stage consumes its
/// output — read off the `query` here, so no caller hands booleans. A
/// scope body that projects rows strips its star-excluded imports and
/// compares; one whose result never reaches a caller neither strips nor
/// compares. A scope-clause body whose parts all project no statement
/// rows has no export shape the caller sees — `call_subquery_row`
/// short-circuits a unit body to the outer row — so its UNION arms'
/// arbitrary row-derived columns are never compared. That holds only for
/// the body's FINAL stage: a `NEXT` stage seeds from these rows
/// (`next_seeds`), which requires a rectangular result, so the arms must
/// agree there (a mismatch is the typed `UNION requires same columns`
/// error, never a non-rectangular fold) — the LABS-712 unit-body case
/// decided in its own arm, not inline in the seeded core. The naked
/// `CALL { … }` and conditional callers keep their historical
/// comparison.
fn union_arm_policy<'a>(
    query: &Query,
    imports: CallImports<'a>,
    arms: ArmColumns<'a>,
) -> ArmColumns<'a> {
    match imports {
        CallImports::Naked | CallImports::BracedBlock => match arms {
            ArmColumns::DeclaredOnly(row) if query.parts.len() > 1 => ArmColumns::DeclaredOnly(row),
            // The refined variants are never a caller's base (they arise
            // only under a scope clause's imports); the naked body's rule
            // is the as-produced comparison regardless.
            ArmColumns::DeclaredOnly(_)
            | ArmColumns::AsProduced
            | ArmColumns::StripImports(_)
            | ArmColumns::Uncompared => ArmColumns::AsProduced,
        },
        CallImports::Scoped(imported) if stage_projects_rows(&query.parts) => {
            ArmColumns::StripImports(imported)
        }
        CallImports::Scoped(_) if query.next.is_some() => ArmColumns::AsProduced,
        CallImports::Scoped(_) => ArmColumns::Uncompared,
    }
}

/// The seeded core: arbitrary derived `seeds` under one prepared
/// [`BodyEntry`] — fold the parts, then seed the next stage (the
/// NEXT-stage recursion is the one caller whose seeds diverge from the
/// scope).
pub(crate) fn execute_query_seeded_in_scope(
    graph: &ExecGraph<'_>,
    query: &Query,
    params: &BTreeMap<String, Value>,
    mut seeds: Vec<Row>,
    qctx: QueryCtx<'_>,
    entry: BodyEntry<'_>,
) -> Result<QueryResult> {
    let mut stage_values = entry.values.cloned().unwrap_or_default();
    // The stage entry rides the same ladder half every part entry does
    // ([`ExecScope::under`] in the scope module): the stage's VALUE
    // definitions evaluate over the entry's own values with the
    // importing scope's row beneath them — the stage scope itself never
    // adopts the imports, so a naked arm's seeds stay restricted to what
    // that arm imports.
    stage_values.enter_defs(
        graph,
        entry.scope.scope_row(),
        &query.value_defs,
        params,
        &mut seeds,
    )?;
    let mut fold = super::union::UnionFold::new(super::union::union_mode(&query.union_all)?);
    let part_count = query.parts.len();
    let arm_policy = union_arm_policy(query, entry.imports, entry.arms);
    let can_parallel_arms = super::union::arms_run_parallel(
        graph,
        query,
        &stage_values,
        &seeds,
        entry.scope.scope_row(),
    );
    let parallel_results = if can_parallel_arms {
        let stage_importing = entry.scope.scope_row();
        let worker_qctx = qctx.for_worker();
        let graph_work = graph
            .base()
            .approx_node_count()
            .saturating_add(graph.base().pattern_all_rel_rows());
        super::union::try_run_union_arms_parallel(
            ExecCtx::new(graph, params)
                .with_principal(worker_qctx.principal)
                .with_query_progress(worker_qctx.query_progress),
            part_count,
            graph_work,
            |worker_ctx, part_idx| {
                // `arms_run_parallel` admitted only empty seeds, scope and
                // definitions, so every arm's entry is the stage's own.
                run_part(
                    worker_ctx,
                    worker_qctx.into_query_ctx(),
                    &query.parts[part_idx],
                    PartEntry {
                        seeds: seeds.clone(),
                        importing: Cow::Borrowed(stage_importing),
                    },
                    &stage_values,
                    entry.empty_keyless_agg,
                )
            },
        )?
    } else {
        None
    };
    if let Some(results) = parallel_results {
        for _ in 0..part_count {
            graph.nested_evals().tick()?;
        }
        for (part, result) in query.parts.iter().zip(results) {
            let (result, align) = arm_policy.apply(result, &part.clauses)?;
            fold.merge(result, align)?;
        }
    } else {
        for (part_index, part) in query.parts.iter().enumerate() {
            let part_entry = entry.scope.part_entry(
                part,
                &mut seeds,
                part_index + 1 == part_count,
                &stage_values,
            )?;
            let result = run_part(
                ExecCtx::new(graph, params),
                qctx,
                part,
                part_entry,
                &stage_values,
                entry.empty_keyless_agg,
            )?;
            let (result, align) = arm_policy.apply(result, &part.clauses)?;
            fold.merge(result, align)?;
        }
    }
    let result = fold.finish();
    if let Some(next) = query.next.as_deref() {
        let mut next_rows = next_seeds(&result, query.parts.iter().map(|p| p.clauses.as_slice()));
        let next_values = stage_values.for_next_stage(&result.columns);
        next_values.carry_into(&mut next_rows);
        carry_scope_bindings(&mut next_rows, entry.scope.scope_row());
        execute_query_seeded_in_scope(
            graph,
            next,
            params,
            next_rows,
            qctx,
            BodyEntry {
                scope: entry.scope.for_next_stage(),
                imports: entry.imports,
                values: Some(&next_values),
                arms: entry.arms,
                empty_keyless_agg: entry.empty_keyless_agg,
            },
        )
    } else {
        Ok(result)
    }
}

/// One UNION part, entered and run: the part's scope under the stage's
/// ([`ExecScope::under_in_force`] — borrowing the importing row when
/// nothing is in force), its clauses resolved against a bound seed, the
/// nested clause loop, and the part's concluding result (its rows as a
/// result when no clause concluded). The serial fold and the parallel arm
/// workers both run every part through here.
fn run_part(
    ctx: ExecCtx<'_>,
    qctx: QueryCtx<'_>,
    part: &SingleQuery,
    entry: PartEntry<'_>,
    stage_values: &ExecScope,
    empty_keyless_agg: EmptyKeylessAgg,
) -> Result<QueryResult> {
    let PartEntry {
        mut seeds,
        importing,
    } = entry;
    let imports = importing.as_ref();
    let owned_scope = ExecScope::under_in_force(
        ctx.graph,
        stage_values,
        imports,
        &part.value_defs,
        ctx.params,
        &mut seeds,
    )?;
    // An empty importing row is no scope: the clause loop normalizes it.
    let part_scope = match &owned_scope {
        Some(owned) => Scope::Values(owned),
        None => Scope::Imports(imports),
    };
    let clauses = match SeedShape::of(&seeds) {
        SeedShape::Bound(seed) => resolve_seed_names(ctx, &part.clauses, seed),
        SeedShape::Whole | SeedShape::Other => Cow::Borrowed(&part.clauses[..]),
    };
    let (rows, last) = run_nested_clauses(
        ctx.graph,
        &clauses,
        ctx.params,
        seeds,
        qctx,
        part_scope,
        empty_keyless_agg,
    )?;
    Ok(match last {
        Some(result) => result,
        None => rows_as_result(ctx.graph, &rows),
    })
}

/// Drop `excluded` columns from one result — names *and* row values.
fn drop_columns(mut result: QueryResult, excluded: &HashSet<String>) -> QueryResult {
    let keep: Vec<usize> = result
        .columns
        .iter()
        .enumerate()
        .filter(|(_, name)| !excluded.contains(name.as_str()))
        .map(|(index, _)| index)
        .collect();
    if keep.len() == result.columns.len() {
        return result;
    }
    result.columns = keep
        .iter()
        .map(|&index| result.columns[index].clone())
        .collect();
    result.rows = result
        .rows
        .iter()
        .map(|row| keep.iter().map(|&index| row[index].clone()).collect())
        .collect();
    result
}

/// Drop one `WHEN` branch UNION arm's columns that are bindings of the
/// driving row but not names the arm declares: the runtime half of the
/// planner's empty-seed arm shape, so `CALL (*) { … } RETURN *` beside
/// `RETURN 6 AS x` compares as `x` against `x`.
fn strip_undeclared_scope_columns(
    result: QueryResult,
    scope: &Row,
    clauses: &[Clause],
) -> Result<QueryResult> {
    let declared = relate_planner::branch_arm_declared_columns(clauses)?;
    let inherited: HashSet<String> = scope
        .keys()
        .filter(|name| !declared.contains(name))
        .cloned()
        .collect();
    Ok(drop_columns(result, &inherited))
}
