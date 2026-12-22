//! The `CALL` clause's body entry (REL8-2047's module split): the scoped
//! run of one seed under the clause's import form. The seeded core it
//! enters — body scope, arm policy, part fold, NEXT recursion — is the
//! exec-level `seeded_body` every nested body shares.

use std::collections::BTreeMap;

use relate_core::{Result, Value};
use relate_ir::{Query, SingleQuery};

use crate::ctx::QueryCtx;
use crate::overlay::ExecGraph;
use crate::row::Row;

use super::super::scope::BodySeed;
use super::super::seeded_body::{
    execute_query_seeded_in_scope, ArmColumns, BodyEntry, BodyScope, CallImports,
};
use super::super::QueryResult;
use super::naked_import_row;

/// Execute `query` with `seed` as both its only input row and its
/// importing-subquery scope (the scoped clause loop
/// [`super::super::dispatch::run_nested_clauses`] runs under it): the
/// seed is the body's input, and every binding it carries stays visible
/// for the whole body.
///
/// `imports` is the body's import form ([`CallImports`]): a scope
/// clause's UNION arms also drop its import columns before they are
/// compared, since a row-derived arm result carries the whole row
/// (imports included) while the planner's agreement is over the exported
/// names; the naked form restricts each arm's seed to the names its own
/// leading importing `WITH` pulls in ([`naked_import_row`]). The body's
/// own VALUE definitions — the stage's and each part's — are evaluated
/// into the same scope and carried through its parts and NEXT stages.
pub(super) fn execute_query_scoped(
    graph: &ExecGraph<'_>,
    query: &Query,
    params: &BTreeMap<String, Value>,
    seed: &BodySeed,
    imports: CallImports<'_>,
    qctx: QueryCtx<'_>,
) -> Result<QueryResult> {
    // The scope borrows the seed; the input row is the one owned copy.
    let scope_row = seed.borrowed_row();
    let arm_seed = |part: &SingleQuery| -> Result<Row> {
        Ok(naked_import_row(std::iter::once(part), seed)?.into_row())
    };
    let scope = match imports {
        CallImports::Scoped(_) | CallImports::BracedBlock => BodyScope::RowScope(&scope_row),
        CallImports::Naked => BodyScope::NakedCall {
            scope: &scope_row,
            arm_seed: &arm_seed,
        },
    };
    execute_query_seeded_in_scope(
        graph,
        query,
        params,
        vec![seed.to_row()],
        qctx,
        BodyEntry {
            scope,
            imports,
            values: None,
            arms: ArmColumns::AsProduced,
            empty_keyless_agg: super::super::aggregate::EmptyKeylessAgg::Identity,
        },
    )
}
