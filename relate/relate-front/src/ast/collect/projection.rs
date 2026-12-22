//! The projection and introduction folds of the generic AST collectors:
//! the name folds over a `WITH`/`RETURN` item list (the plain name set,
//! the payload-generic skeleton, and the node-safe subset) and the
//! per-clause introduction fact — split from the collect root (the
//! LABS-311 size gate) as one self-contained family; `super` re-exports
//! the items.

use relate_model::Spanned;
use relate_names::SmallName;

use crate::ident_hash::{IdentBuildHasher, IdentHashMap, IdentHashSet};

use relate_parser::{Clause, PatternElement, PatternPath, ReturnItem};

use crate::ast::naming::{effective_name, item_variable};
use crate::show_columns::{catalog_output_names, is_catalog_clause};

use super::{bind_pattern_vars, clause_patterns, search_score_vars};

/// The column names a WITH/RETURN item list projects: a `*` item passes
/// the incoming scope through, every other item contributes its
/// [`effective_name`]. The one project-items-to-names skeleton: both
/// projection arms of [`crate::output_vars`]'s
/// `local_stage_output_vars`, [`crate::validate::search`]'s WITH arm (a WITH
/// replaces the scope), and the WITH arm of [`clause_introduced_names`]
/// (introduction is exactly projection over an empty incoming scope).
pub(crate) fn projected_names(
    items: &[ReturnItem],
    bound: &IdentHashSet<SmallName>,
) -> IdentHashSet<SmallName> {
    project_names(items, bound, effective_name)
}

/// The name-presence wrapper over the one projection skeleton: renders
/// the bound set into [`project_with`]'s `(name, payload)` domain, folds,
/// and collapses the result's keys back — so a name fold's caller spells
/// only its contribution, never the container adapter.
fn project_names(
    items: &[ReturnItem],
    bound: &IdentHashSet<SmallName>,
    contribute: impl Fn(&ReturnItem) -> Option<SmallName>,
) -> IdentHashSet<SmallName> {
    let bound: IdentHashMap<SmallName, ()> = bound.iter().map(|name| (name.clone(), ())).collect();
    project_with(items, &bound, |item| {
        contribute(item).map(|name| (name, ()))
    })
    .into_keys()
    .collect()
}

/// The one projection fold every payload projection shares: a `*` item
/// passes the incoming `(name, payload)` pairs through, every other item
/// contributes the pair its `contribute` derives. Pre-sized (ADR-0505
/// §4): a `*` passes at most `bound.len()` names through and each other
/// item at most one pair, so this is an upper bound. The payload is the
/// projection's per-name fact: `()` for the name-presence folds
/// ([`projected_names`], [`projected_node_scope`]), a variable kind for
/// the kind fold (`validate::scope::projected_var_types`) — one
/// star/pacing policy for every projection.
pub(crate) fn project_with<V: Clone>(
    items: &[ReturnItem],
    bound: &IdentHashMap<SmallName, V>,
    contribute: impl Fn(&ReturnItem) -> Option<(SmallName, V)>,
) -> IdentHashMap<SmallName, V> {
    let mut out =
        IdentHashMap::with_capacity_and_hasher(bound.len() + items.len(), IdentBuildHasher);
    for item in items {
        if item.all {
            out.extend(
                bound
                    .iter()
                    .map(|(name, payload)| (name.clone(), payload.clone())),
            );
            continue;
        }
        if let Some((name, payload)) = contribute(item) {
            out.insert(name, payload);
        }
    }
    out
}

/// The **node-safe** names a projection carries forward: only a bare
/// variable that is already node-safe keeps node-ness (under its alias, if
/// any), and a `*` item passes the whole scope through. Any other projected
/// expression yields a value the executor will not reuse as an existing node
/// (`create_or_bind_node` reuses only `Value::Node` bindings), so a
/// `WITH o` over a may-be-null `OPTIONAL MATCH` binding does not make `o`
/// node-safe. Safe mode's label-less-write guardrail threads it instead of
/// [`projected_names`].
/// Redundant parens around the variable are transparent — the lowered item
/// is the bare variable, so `WITH (n)` carries node-ness exactly like
/// `WITH n` (LABS-1615/1616's paren-transparency family).
pub(crate) fn projected_node_scope(
    items: &[ReturnItem],
    bound: &IdentHashSet<SmallName>,
) -> IdentHashSet<SmallName> {
    // The name-presence wrapper over the one skeleton, with the
    // node-safe contribution: only a bare variable already in `bound`
    // keeps its alias.
    project_names(items, bound, |item| {
        item_variable(item).and_then(|name| {
            bound
                .contains(name)
                .then(|| item.alias.clone().unwrap_or_else(|| name.clone()))
        })
    })
}

/// The **node-safe** names a clause introduces: the pattern node variables of
/// `MATCH`/`CREATE`/`MERGE` only. `UNWIND`/`LOAD CSV` aliases, procedure
/// `YIELD`s and catalog columns bind values the executor will not reuse as a
/// node, so they are not node-safe (safe mode's label-less-write guardrail).
pub(crate) fn clause_node_names(clause: &Clause) -> IdentHashSet<SmallName> {
    let mut names = IdentHashSet::default();
    bind_node_name_refs(clause, &mut names);
    names
}

/// The per-clause node-name fold: the canonical per-clause node-name fact,
/// into a caller's set (a `SmallName` clone per name — no text render).
/// [`clause_node_names`] is the fresh-set form (safe mode's scope walker);
/// a scope-carrying validation walk rides this form directly, so no
/// per-clause table lands in the lowering path.
pub(crate) fn bind_node_name_refs(clause: &Clause, out: &mut IdentHashSet<SmallName>) {
    // The one clause→pattern-list mapping ([`clause_patterns`]) decides
    // which clauses bind node names; the fold below only walks them.
    let Some(patterns) = clause_patterns(clause) else {
        return;
    };
    bind_pattern_node_name_refs(patterns, &mut |name| {
        out.insert(name.clone());
    });
}

/// The one node-variable walker: `visit` runs on every node element's
/// variable name — node element variables only, not relationship or path
/// variables (the executor's `create_or_bind_node` reuses only
/// `Value::Node` bindings, so a relationship or path variable does not
/// prove a name is an existing node: `MATCH ()-[r:X]->() CREATE (r)-[:Y]->()`
/// creates a new label-less node) — borrowed from the pattern, descending
/// into quantified operands. Both node-scope folds — the set the default
/// validation walk threads and safe mode's scope walker — ride it, so the
/// node-name enumeration exists once.
fn for_each_node_var<'a>(element: &'a PatternElement, visit: &mut impl FnMut(&'a SmallName)) {
    match element {
        PatternElement::Node(node) => {
            if let Some(name) = &node.variable {
                visit(name);
            }
        }
        PatternElement::Relationship(_) => {}
        PatternElement::Quantified(quantified) => {
            for inner in &quantified.elements {
                for_each_node_var(inner, visit);
            }
        }
    }
}

/// The node-variable fold of a pattern list: every node element variable,
/// borrowed from the pattern, handed to `visit` — the spelling a
/// scope-carrying walk uses when it threads node-ness clause by clause, so
/// no per-pattern table lands in the lowering path.
fn bind_pattern_node_name_refs<'a>(
    patterns: &'a [Spanned<PatternPath>],
    visit: &mut impl FnMut(&'a SmallName),
) {
    for path in patterns {
        for elem in &path.elements {
            for_each_node_var(elem, visit);
        }
    }
}

/// Names a single clause *introduces* into its body's scope, as one set:
/// pattern variables (plus a SEARCH clause's SCORE variables: the clause alias and
/// every COMBINE source alias) for
/// MATCH/CREATE/MERGE, the alias for UNWIND/LOAD CSV, the alias-resolved
/// YIELD names for a procedure call, and the catalog columns for the
/// SHOW/TERMINATE family. The canonical per-clause introduction fact: the
/// composed-SHOW `WHERE` check, [`crate::validate::search`]'s SCORE-conflict
/// scope walk and `validate::expressions`'s catalog arm all derive from it.
/// `call_scope` derives every arm except its catalog arm, which iterates
/// [`crate::show_columns::catalog_output_columns`] directly — its ordered
/// `Vec` fixes the shadow-error order, which this set-typed fold cannot.
/// Consumers that
/// need *more* than introduction — a WITH replaces the scope (a projection,
/// [`crate::validate::search`]'s SCORE-conflict walk) and a `CALL { }` body's
/// exports depend on the enclosing scope — spell those arms themselves.
pub(crate) fn clause_introduced_names(clause: &Clause) -> IdentHashSet<SmallName> {
    let mut names = IdentHashSet::default();
    match clause {
        Clause::Match(mc) => {
            bind_pattern_vars(&mc.pattern, &mut names);
            for sv in search_score_vars(mc) {
                names.insert(sv.clone());
            }
        }
        Clause::With(wc) => {
            names = projected_names(&wc.items, &IdentHashSet::default());
        }
        Clause::Unwind(uw) => {
            names.insert(uw.alias.clone());
        }
        Clause::LoadCSV(lc) => {
            names.insert(lc.alias.clone());
        }
        Clause::Create(cc) => {
            bind_pattern_vars(&cc.pattern, &mut names);
        }
        Clause::Merge(mc) => {
            bind_pattern_vars(std::slice::from_ref(&mc.pattern), &mut names);
        }
        Clause::CallProcedure(cp) => {
            names.extend(cp.yields.effective_names());
        }
        clause if is_catalog_clause(clause) => {
            names.extend(catalog_output_names(clause));
        }
        _ => {}
    }
    names
}
