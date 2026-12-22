//! The `CALL { … }` subquery clause: scope-clause imports, the
//! CALL-scope export rules (the star rule the chain driver invokes as its
//! per-stage hook, and the importing-WITH shape rule), and the 42I28 bare
//! redeclaration rule. The `CALL IN TRANSACTIONS` rules — the modifier
//! battery and the composition family — live in
//! [`super::in_transactions`]; the body's shadowing policy is
//! [`crate::expr_check`]'s, shared with every other subquery body.

use std::collections::HashSet;

use relate_core::{Error, Result};
use relate_ir::{
    CallScope, Clause, Expr, InTransactions, LeadingWith, Projection, Query, SingleQuery,
    ValueClause,
};
use relate_names::SmallName;

use crate::binding::{resolve_bound, Binding, Env, EnvBridge};
use crate::expr_text::expr_text;
use crate::names::{explicit_return_names, query_with_persistent_imports};

use super::chain::{validate_query_with_provenance, ConcludingScope, ScopeClause, StageSeed};
use super::in_transactions::{check_in_transactions_modifiers, contains_in_transactions, Depth};
use super::safe_mode::{ProvEntry, ProvEnv};
use super::write::ClausePosition;
use super::Scope;

/// The environment a `CALL` body imports: a scope clause declares its
/// imports (undefined and duplicate names rejected), the naked body imports
/// the whole row. Every import crosses the scope boundary as a plain value
/// ([`Binding::demoted_for_call`]): a group variable is a list inside the
/// body, and the quantified-predicate group rule stays scoped to the
/// pattern that bound it.
fn imported_scope(env: &Env, scope: &CallScope) -> Result<Env> {
    let mut imported = match scope {
        relate_ir::CallScope::Vars(vars) => {
            let mut imported = Env::new();
            for name in vars {
                let binding = resolve_bound(env, name)?;
                if imported.insert_name(name.clone(), binding).is_some() {
                    return Err(name.with_str(Error::duplicate_variable));
                }
            }
            imported
        }
        relate_ir::CallScope::None | relate_ir::CallScope::Wildcard => env.clone(),
    };
    for binding in imported.values_mut() {
        *binding = binding.demoted_for_call();
    }
    Ok(imported)
}

/// The one "this importing WITH references the enclosing scope" fact:
/// any item pulls it in with `*` or references one of `names`
/// ([`relate_ir::references_any`]'s policy — comprehension-bound
/// identifiers do not count, and a subquery expression's correlated
/// references are internal to its own scope).
/// [`importing_with`]'s composition reads it behind both importing-WITH
/// rules.
fn with_references(outer: &LeadingWith<'_>, names: &HashSet<String>) -> bool {
    outer.items.iter().any(|item| match &item.expr {
        Expr::Star => true,
        other => relate_ir::references_any(other, names),
    })
}

/// The one "a leading importing WITH that references `names`" fact,
/// stated once: the part's leading `WITH`
/// ([`SingleQuery::leading_importing_with`]) when any item pulls the
/// enclosing scope in with `*` or references one of `names`
/// ([`with_references`]' policy). Both importing-WITH rules read this
/// one composition: the VALUE boundary's part probe (`.is_some()`) and
/// the 42I28 shape rule ([`reject_invalid_importing_with`], which
/// continues from the returned `WITH`).
fn importing_with<'a>(part: &'a SingleQuery, names: &HashSet<String>) -> Option<LeadingWith<'a>> {
    let with = part.leading_importing_with()?;
    with_references(&with, names).then_some(with)
}

/// Drop one definition list's binding names from a name set — the VALUE
/// boundary's one removal step, used for the body's own stage-level
/// definitions and each part's.
fn remove_value_bindings(names: &mut HashSet<String>, defs: &[ValueClause]) {
    for vc in defs {
        for binding in &vc.bindings {
            binding.name.with_str(|text| {
                names.remove(text);
            });
        }
    }
}

/// The VALUE boundary's closed-body fact: a naked `CALL { … }` body is
/// closed to the enclosing scope when VALUE definitions enclose the
/// call (`outer.value.encloses_clause_list()`) or the body itself carries any —
/// the boundary that both the importing-WITH refusal and the empty-env
/// substitution below read.
fn value_closed_body(outer: &Scope, scope: &CallScope, query: &Query) -> bool {
    !scope.has_scope_clause()
        && (outer.value.encloses_clause_list() || relate_ir::query_any_value_def(query))
}

/// The VALUE boundary's importing-WITH refusal: a closed body admits no
/// importing `WITH` in any part — a leading `WITH` that pulls the
/// enclosing scope in with `*` or a reference to an outer name, the
/// body's own VALUE definitions' spellings excepted (they name the
/// constants, not the enclosing row).
fn refuse_value_importing_with(outer: &Scope, query: &Query) -> Result<()> {
    let mut outer_names: HashSet<String> = outer.env.keys().cloned().collect();
    remove_value_bindings(&mut outer_names, &query.value_defs);
    for part in &query.parts {
        let mut part_outer = outer_names.clone();
        remove_value_bindings(&mut part_outer, &part.value_defs);
        if importing_with(part, &part_outer).is_some() {
            return Err(Error::syntax(
                "InvalidClauseComposition: VALUE cannot be combined with an importing WITH subquery call",
            ));
        }
    }
    Ok(())
}

/// The `CALL { … }` subquery clause checker. The clause's
/// [`ClausePosition`] carries the 42I25 write history reaching it — the
/// chain's incoming fact (an unbatched write in an earlier `NEXT` stage)
/// folded with this part's own earlier unbatched writes, the one answer
/// the clause-validation walk accumulates — plus the part position the
/// `IN TRANSACTIONS` modifier battery reads. The typed variant
/// parameters are the module's convention — the caller destructures the
/// arm it already matched — so the variant is proven once, at the match.
pub(super) fn check_call_subquery_clause(
    outer: &mut Scope,
    is_write_procedure: &mut impl FnMut(&str) -> bool,
    position: ClausePosition<'_>,
    query: &Query,
    scope: &CallScope,
    in_transactions: Option<&InTransactions>,
    origin: &relate_ir::CallOrigin,
) -> Result<()> {
    if contains_in_transactions(query, Depth::Nested) {
        return Err(Error::syntax(
            "NestedCallInTransactions: CALL IN TRANSACTIONS cannot be nested",
        ));
    }
    if in_transactions.is_some() {
        if let Some(site) = position.write_history.unbatched_write_behind() {
            return Err(site.write_before_call_in_transactions());
        }
    }
    let visible: Vec<String> = outer.env.keys().cloned().collect();
    let mut imported = imported_scope(&outer.env, scope)?;
    let mut imported_prov = outer.safe_mode.as_ref().map(|outer_prov| {
        imported
            .keys()
            .filter_map(|k| outer_prov.get(k).map(|v| (k.clone(), v.clone())))
            .collect::<ProvEnv>()
    });
    let body_value = if outer.value.encloses_clause_list() {
        super::ValueFacts::enclosed_empty()
    } else {
        super::ValueFacts::Unenclosed
    };
    let (scope_clause, seed_names, persistent_imports) = match origin {
        relate_ir::CallOrigin::BracedBlock => (ScopeClause::None, visible.clone(), visible),
        _ => {
            // One dispatch off the VALUE boundary: a closed body both refuses an
            // importing `WITH` and starts with neither outer bindings nor
            // incoming names; any other body carries the demoted enclosing
            // bindings and the per-scope incoming names
            // ([`relate_ir::CallScope::body_incoming_names`], the same fact the
            // executor's export-column derivation reads).
            let incoming = if value_closed_body(outer, scope, query) {
                refuse_value_importing_with(outer, query)?;
                imported = Env::new();
                if let Some(p) = &mut imported_prov {
                    p.clear();
                }
                Vec::new()
            } else {
                scope.body_incoming_names(&query.parts, &visible)
            };
            let (scope_clause, persistent_imports) = ScopeClause::from_call_scope(scope, &incoming);
            crate::expr_check::shadowing::reject_shadowing_projections(query, &persistent_imports)?;
            if !scope_clause.is_declared() {
                let imported_names: HashSet<String> = imported.keys().cloned().collect();
                for part in &query.parts {
                    reject_invalid_importing_with(part, &imported_names)?;
                }
            }
            (scope_clause, incoming, persistent_imports)
        }
    };
    let scoped_query = query_with_persistent_imports(query, &persistent_imports);
    let (output_names, output_prov) = validate_query_with_provenance(
        &scoped_query,
        StageSeed::body(
            scope_clause,
            imported,
            seed_names,
            body_value,
            imported_prov,
        ),
        is_write_procedure,
        ConcludingScope::Body,
    )?;
    if matches!(origin, relate_ir::CallOrigin::BracedBlock) {
        let next: Env = output_names
            .iter()
            .map(|name| (name.clone(), Binding::Value))
            .collect();
        outer.advance_projection(next, output_prov, &output_names);
        return Ok(());
    }
    if let Some(tx) = in_transactions {
        check_in_transactions_modifiers(tx, outer, is_write_procedure, position)?;
    }
    let explicit = explicit_return_names(&scoped_query);
    let status_name = in_transactions
        .as_ref()
        .and_then(|tx| tx.report_status.as_ref());
    reject_post_call_collisions(&outer.env, &explicit, &output_names, status_name)?;
    for name in output_names {
        if let Some(outer_prov) = &mut outer.safe_mode {
            let entry = output_prov
                .as_ref()
                .and_then(|p| p.get(&name).cloned())
                .unwrap_or_else(ProvEntry::narrowed);
            outer_prov.insert(name.clone(), entry);
        }
        outer.env.insert(name, Binding::Value);
    }
    if let Some(status) = status_name {
        if let Some(outer_prov) = &mut outer.safe_mode {
            outer_prov.insert(status.to_string(), ProvEntry::narrowed());
        }
        outer.env.insert(status.to_string(), Binding::Map);
    }

    Ok(())
}

/// The one post-CALL collision policy, over the whole name space the clause
/// inserts: the body's exports in both spellings (`explicit`, then the
/// computed `exports`) and `REPORT STATUS`'s variable.
///
/// Every name must be fresh against the enclosing scope. Within the set,
/// only the status variable is checked: `explicit` is a subset of `exports`
/// by construction, while a status variable that repeats a body export
/// would otherwise be silently overwritten by the export's `Binding::Value`
/// (the round's defect — the status binding must win its name or the clause
/// must be rejected).
fn reject_post_call_collisions(
    env: &Env,
    explicit: &[String],
    exports: &[String],
    status: Option<&SmallName>,
) -> Result<()> {
    if let Some(bound) = explicit
        .iter()
        .chain(exports)
        .find(|name| env.contains_key(name.as_str()))
    {
        return Err(Error::duplicate_variable(bound));
    }
    if let Some(status) = status {
        if status.with_str(|text| exports.iter().any(|name| name == text)) {
            return Err(status.with_str(Error::duplicate_variable));
        }
        if env.contains_name(status) {
            return Err(status.with_str(Error::duplicate_variable));
        }
    }
    Ok(())
}

/// One item of an importing WITH, classified once. `Import` is the legal
/// shape — `*`, or a direct reference to an outside variable (bare `a` or
/// identity alias `a AS a`, via [`Projection::imported_name`]); `Refused`
/// carries the text the 42I28 message quotes.
enum LeadingItem {
    Import,
    Refused(String),
}

fn classify_leading_item(item: &Projection, imported: &HashSet<String>) -> LeadingItem {
    if matches!(item.expr, Expr::Star)
        || item
            .imported_name()
            .is_some_and(|name| name.with_str(|text| imported.contains(text)))
    {
        return LeadingItem::Import;
    }
    let mut text = item
        .source_text
        .clone()
        .unwrap_or_else(|| expr_text(&item.expr));
    if let Some(alias) = &item.alias {
        text = format!("{text} AS {alias}");
    }
    LeadingItem::Refused(text)
}

/// 42I28: a CALL subquery body that opens with an *importing* WITH — one
/// whose items reference the enclosing scope (or pull it in with `*`) — may
/// consist only of direct references to outside variables (bare `a` or
/// identity alias `a AS a`), with no
/// `DISTINCT`/`ORDER BY`/`SKIP`/`LIMIT`/`WHERE` subclause ("Importing WITH
/// can consist only of direct references to outside variables").
/// A WITH that references nothing from the outer scope is an ordinary
/// projection and stays unrestricted (the "non-importing WITH at the start
/// of a subquery" scenarios). Live-verified against
/// neo4j:2026.09-enterprise; a `USE` clause may precede the WITH.
fn reject_invalid_importing_with(part: &SingleQuery, imported: &HashSet<String>) -> Result<()> {
    let Some(with) = importing_with(part, imported) else {
        return Ok(());
    };
    let items = with.items;
    let refuse = |what: &str| {
        Error::syntax(format!(
            "InvalidImportingWith: importing WITH can consist only of direct references to outside variables; '{what}' is not allowed"
        ))
    };
    let refused = items
        .iter()
        .map(|item| classify_leading_item(item, imported))
        .find_map(|item| match item {
            LeadingItem::Refused(text) => Some(text),
            LeadingItem::Import => None,
        });
    if let Some(text) = refused {
        return Err(refuse(&text));
    }
    let modifier = if with.distinct {
        Some("DISTINCT")
    } else if !with.order.is_empty() {
        Some("ORDER BY")
    } else if with.skip.is_some() {
        Some("SKIP")
    } else if with.limit.is_some() {
        Some("LIMIT")
    } else if with.where_clause.is_some() {
        Some("WHERE")
    } else {
        None
    };
    match modifier {
        Some(modifier) => Err(refuse(modifier)),
        None => Ok(()),
    }
}

/// The scope-clause star rule for one stage of a `CALL { … }` body: every
/// UNION arm whose terminal `RETURN` carries a `*` must expand at least
/// one name that is not an import, and no arm may re-list an import as a
/// bare `WITH x`. This is the CALL-scope export policy the body checker
/// owns; the chain driver ([`super::chain`]) invokes it as its per-stage
/// hook, gated by the seed's carried scope-clause fact — so it runs once
/// per stage of the body's chain, never for a planned statement, and the
/// seed names the driver already carries feed it.
pub(super) fn validate_stage_star_rule(
    query: &Query,
    seed_names: &[String],
    excluded: &HashSet<String>,
) -> Result<()> {
    for part in &query.parts {
        let Some(Clause::Return { items, .. }) = part.clauses.last() else {
            continue;
        };
        if !items.iter().any(|item| matches!(item.expr, Expr::Star)) {
            continue;
        }
        check_bare_import_redeclaration(&part.clauses, excluded)?;
        // The star expands through the output-name fold, so every clause
        // kind a CALL-scope body can export (a `CALL … YIELD` included)
        // counts, not a hand-spelled subset. The star exclusion wants one
        // name that is not an import — an empty export set after the
        // exclusion is that failure.
        let expanded =
            crate::names::part_output_names(&part.clauses, seed_names.to_vec(), excluded)?;
        if expanded.is_empty() {
            return Err(Error::syntax(
                "NoVariablesInScope: RETURN * has no non-imported variables",
            ));
        }
    }
    Ok(())
}

/// Re-listing an imported variable as a bare `WITH x` — no other exported
/// name beside it and no `*` sibling — is the import-only redeclaration the
/// CALL-scope body rejects with `VariableAlreadyBound`. A `*` sibling
/// brings the body's own bindings along (`WITH *, x`), so it is not that
/// shape.
fn check_bare_import_redeclaration(clauses: &[Clause], imported: &HashSet<String>) -> Result<()> {
    for clause in clauses {
        let Clause::With { items, .. } = clause else {
            continue;
        };
        let has_star = items.iter().any(|item| matches!(item.expr, Expr::Star));
        let has_non_imported = items.iter().enumerate().any(|(index, item)| {
            !matches!(item.expr, Expr::Star) && !imported.contains(&item.output_name(index))
        });
        for (index, item) in items.iter().enumerate() {
            let name = item.output_name(index);
            if imported.contains(&name)
                && matches!(&item.expr, Expr::Variable(variable) if variable == name.as_str())
                && !has_non_imported
                && !has_star
            {
                return Err(Error::duplicate_variable(&name));
            }
        }
    }
    Ok(())
}
