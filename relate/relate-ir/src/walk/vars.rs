//! The name-collection family: the folds over the scope model
//! ([`walk_scope_children`](super::walk_scope_children)) that read which
//! names an expression uses ([`references_any`], [`expr_vars`],
//! [`label_expr_vars`]) and the pattern-name collectors
//! ([`path_pattern_vars`], [`path_pattern_mentions`]) — split from the
//! `Expr` traversal core in the parent (the LABS-311 size gate). The
//! clause-tree sinks over whole queries (the subquery-name walks
//! [`crate::exists_outer_vars`] and [`crate::correlated_reads`]) live in
//! the clause-tree module (`crate::walk_query`) that owns the descent
//! they ride; this module keeps the expression and pattern collectors
//! its doc names.

use std::collections::{BTreeSet, HashSet};
use std::ops::ControlFlow;

use relate_names::SmallName;

use super::{each_label_expr_child, reads, try_walk_scope_children, ChildScope};
use crate::walk_query::{
    collect_correlated_reads, exists_outer_vars, pattern_anchor_variables, walk_pattern,
    ExprNameSink, ExprRole,
};
use crate::{Bearing, Expr, LabelExpr, MapProjectionItem, PathPattern, Query};

/// The names a map projection's shorthand items read (`{n, .name, k: v}` reads
/// `n`; `k: v` reads only what `v` reads). One policy both free-variable
/// walkers consult — the shorthand item is a name, not an expression, so it is
/// invisible to [`Expr::children`].
pub fn map_projection_shorthand_names(
    items: &[MapProjectionItem],
) -> impl Iterator<Item = &SmallName> {
    items.iter().filter_map(|item| match item {
        MapProjectionItem::Variable { name } => Some(name),
        MapProjectionItem::KeyValue { .. }
        | MapProjectionItem::Property { .. }
        | MapProjectionItem::AllProperties => None,
    })
}

/// Whether a fold over an expression's own-scope reads enters the
/// per-element bodies of the identifier-binding variants (comprehension,
/// quantifier, `reduce`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum ElementBodies {
    /// Descend them with the element's identifiers bound: a read of such an
    /// identifier is not a read of an outer name, any other name is.
    Enter,
    /// Leave them out: they read names of their own scope, never the row.
    Skip,
}

/// What a fold over an expression's own-scope reads does at a
/// payload-bearing variant ([`Expr::bearing`]: a subquery body, a pattern
/// form).
#[derive(Clone, Copy, PartialEq, Eq)]
enum NestedForms {
    /// Opaque: the body opens its own scope and reads no name of this one.
    Opaque,
    /// The documented over-approximation: every name the subquery body or
    /// pattern mentions is read, collected once per such form.
    Mentions,
    /// [`Self::Mentions`] with a subquery body narrowed to the names it
    /// correlates on ([`crate::correlated_reads`]): a name its own
    /// patterns bind is the body's, never a read of this scope.
    Correlated,
    /// [`Self::Mentions`] for a pattern form only; a subquery body is left to
    /// the enclosing clause-tree descent, which visits it with the same sink.
    PatternsOnly,
}

impl NestedForms {
    /// The names a payload-bearing `form` reads under this policy, in the
    /// one deterministic (text) order — none when nested forms are
    /// opaque: a subquery body's through the policy's collector, a
    /// pattern's mentions.
    fn names(self, form: Bearing<'_>) -> BTreeSet<SmallName> {
        let mut names = BTreeSet::new();
        let body: fn(&Query, &mut BTreeSet<SmallName>) = match self {
            NestedForms::Opaque => return names,
            NestedForms::Mentions => exists_outer_vars,
            NestedForms::Correlated => collect_correlated_reads,
            NestedForms::PatternsOnly => |_, _| {},
        };
        match form {
            Bearing::Subquery { query, .. } => body(query, &mut names),
            Bearing::Pattern(path) => collect_path_pattern_mentions(path, &mut names),
        }
        names
    }
}

/// The policy of one own-scope read fold: the two axes on which its
/// consumers differ.
#[derive(Clone, Copy)]
struct ReadPolicy {
    elements: ElementBodies,
    nested: NestedForms,
}

/// The one fold over the scope model ([`walk_scope_children`]) every
/// read-set walker ([`references_any`], [`expr_row_vars`], [`expr_vars`],
/// [`all_vars_satisfy`], [`all_correlated_vars_satisfy`],
/// [`single_var_of`], [`single_var_of_besides`]) is: every unbound name `expr`
/// reads from *its own* scope — a bare variable and a map projection's
/// shorthand items — is handed to `read`, which answers whether to stop.
/// `policy` decides the per-element bodies and the payload-bearing
/// variants; the walkers differ only in that policy and in the leaf they
/// feed.
fn own_scope_reads(
    expr: &Expr,
    bound: &mut Vec<SmallName>,
    policy: ReadPolicy,
    read: &mut impl FnMut(&SmallName) -> ControlFlow<()>,
) -> ControlFlow<()> {
    if let Expr::Variable(name) = expr {
        if reads(name, bound) {
            read(name)?;
        }
        return ControlFlow::Continue(());
    }
    // A payload-bearing variant's names come from its payload, through the
    // one classification every payload-bearing walker reads.
    if let Some(form) = expr.bearing() {
        for name in &policy.nested.names(form) {
            read(name)?;
        }
        return ControlFlow::Continue(());
    }
    // A map projection's shorthand items are reads the children walk cannot
    // see (`MapProjectionItem::Variable` is a name, not an expression): fed
    // through the one shared policy, then the value expressions descend as
    // usual.
    if let Expr::MapProjection { items, .. } = expr {
        for name in map_projection_shorthand_names(items) {
            if reads(name, bound) {
                read(name)?;
            }
        }
    }
    try_walk_scope_children(expr, &mut |child, scope| match scope {
        ChildScope::Enclosing => own_scope_reads(child, bound, policy, read),
        ChildScope::Element(_) if policy.elements == ElementBodies::Skip => {
            ControlFlow::Continue(())
        }
        ChildScope::Element(bound_names) => {
            let mark = bound.len();
            bound.extend(bound_names);
            let flow = own_scope_reads(child, bound, policy, read);
            bound.truncate(mark);
            flow
        }
    })
}

/// The policy of the walkers over the whole expression
/// ([`expr_vars`], [`all_vars_satisfy`], [`single_var_of`]): element
/// bodies entered, nested forms over-approximated by their mentions.
const WHOLE_EXPR: ReadPolicy = ReadPolicy {
    elements: ElementBodies::Enter,
    nested: NestedForms::Mentions,
};

/// The policy of [`all_correlated_vars_satisfy`]: [`WHOLE_EXPR`] with subquery
/// bodies narrowed to their correlated reads.
const CORRELATED: ReadPolicy = ReadPolicy {
    elements: ElementBodies::Enter,
    nested: NestedForms::Correlated,
};

/// The policy of [`references_any`]: element bodies entered, nested forms
/// opaque.
const OUTER_SCOPE: ReadPolicy = ReadPolicy {
    elements: ElementBodies::Enter,
    nested: NestedForms::Opaque,
};

/// The policy of [`expr_var_names_outside_bodies`]: [`WHOLE_EXPR`] with
/// subquery bodies left to the enclosing clause descent, which walks each
/// one itself — the outer-name sink's read of an expression.
const OUTSIDE_BODIES: ReadPolicy = ReadPolicy {
    elements: ElementBodies::Enter,
    nested: NestedForms::PatternsOnly,
};

/// The policy of [`expr_row_vars`]: element bodies and nested forms both
/// left out — only the current row's own reads.
const CURRENT_ROW: ReadPolicy = ReadPolicy {
    elements: ElementBodies::Skip,
    nested: NestedForms::Opaque,
};

/// Collect every name `expr` reads under `policy` into `out` — the one
/// collecting leaf [`expr_vars`] and [`expr_row_vars`] feed, never stopping.
fn collect_reads(expr: &Expr, out: &mut HashSet<String>, policy: ReadPolicy) {
    // Map-bridge: the String-keyed variable sink stays until the typed
    // expr_vars sink (LABS-936) lands; the text render happens once per
    // collected name, at this feed.
    let _ = own_scope_reads(expr, &mut Vec::new(), policy, &mut |name| {
        out.insert(name.to_string());
        ControlFlow::Continue(())
    });
}

/// Whether `expr` references any of `names` from *its own* scope.
///
/// [`own_scope_reads`] with the per-element bodies entered and nested
/// forms opaque: an identifier a comprehension/quantifier/`reduce` binds
/// ([`Expr::binds_identifiers`]) is not a reference to an outer name —
/// only the variant's *source* expression is evaluated outside that
/// binding. The one predicate the CALL-subquery importing-WITH rule uses
/// to decide whether a projection reads the enclosing scope.
pub fn references_any(expr: &Expr, names: &HashSet<String>) -> bool {
    // The String-keyed read set is probed through the allocation-free text
    // bridge (with_str), never a per-lookup to_string.
    own_scope_reads(expr, &mut Vec::new(), OUTER_SCOPE, &mut |name| {
        if name.with_str(|text| names.contains(text)) {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    })
    .is_break()
}

/// Whether every variable `expr` reads satisfies `ok` — [`expr_vars`]'s
/// read set tested in place through the one fold ([`own_scope_reads`]),
/// with no collected set and no per-name `String`, stopping at the first
/// name that fails. The readiness predicates run this per candidate, where
/// the collecting form's allocations dominated.
pub fn all_vars_satisfy(expr: &Expr, ok: impl Fn(&str) -> bool) -> bool {
    all_reads_satisfy(expr, WHOLE_EXPR, ok)
}

/// [`all_vars_satisfy`] with each subquery body contributing only the
/// names it correlates on ([`crate::correlated_reads`]) instead of every
/// name it mentions: a name the body's own patterns bind is never a read
/// of the enclosing row.
pub fn all_correlated_vars_satisfy(expr: &Expr, ok: impl Fn(&str) -> bool) -> bool {
    all_reads_satisfy(expr, CORRELATED, ok)
}

/// The in-place read-set test both satisfy predicates are, under `policy`.
fn all_reads_satisfy(expr: &Expr, policy: ReadPolicy, ok: impl Fn(&str) -> bool) -> bool {
    own_scope_reads(expr, &mut Vec::new(), policy, &mut |name| {
        if name.with_str(&ok) {
            ControlFlow::Continue(())
        } else {
            ControlFlow::Break(())
        }
    })
    .is_continue()
}

/// Whether `expr` mentions any variable of its row scope at all —
/// [`all_vars_satisfy`] over an always-false predicate: the first name read
/// (including inside nested patterns or subquery bodies) is the failure.
pub fn mentions_any_variable(expr: &Expr) -> bool {
    !all_vars_satisfy(expr, |_| false)
}

/// Collect the variable names an expression references, comprehension- and
/// reduce-bound identifiers excluded.
///
/// For pattern variants the pattern's own variable names are included: the
/// executor's column analysis treats them as values the expression needs
/// from the surrounding row. Subquery variants contribute every variable
/// name mentioned in the subquery (an over-approximation of the outer
/// references, matching the historical executor behaviour).
///
/// This is [`references_any`]'s scope model over a collecting leaf, with
/// the one policy difference that payload-bearing variants contribute
/// their mentions instead of being opaque ([`WHOLE_EXPR`]).
pub fn expr_vars(expr: &Expr, out: &mut HashSet<String>) {
    collect_reads(expr, out, WHOLE_EXPR);
}

/// The sole variable referenced by `expr`, or `None` when `expr` references
/// zero variables or two or more distinct variables. Short-circuits on the
/// second distinct variable without allocating a set.
pub fn single_var_of(expr: &Expr) -> Option<SmallName> {
    sole_var(expr, |_| false)
}

/// [`single_var_of`] over every variable but the ones `excluded` rules
/// out — a VALUE scope's bound names, tested by membership so the caller
/// carries no materialized set: the sole variable `expr` references
/// besides the excluded names, or `None` when zero or two or more
/// distinct variables remain. An `excluded` that names nothing is the
/// plain [`single_var_of`].
pub fn single_var_of_besides(
    expr: &Expr,
    excluded: impl Fn(&SmallName) -> bool,
) -> Option<SmallName> {
    sole_var(expr, excluded)
}

/// The `single_var_*` probes over the one fold: the first distinct
/// variable the `excluded` predicate does not rule out wins, a second
/// breaks — no collected set.
fn sole_var(expr: &Expr, excluded: impl Fn(&SmallName) -> bool) -> Option<SmallName> {
    let mut found: Option<SmallName> = None;
    let single = own_scope_reads(expr, &mut Vec::new(), WHOLE_EXPR, &mut |name| {
        if excluded(name) {
            return ControlFlow::Continue(());
        }
        match &found {
            None => {
                found = Some(name.clone());
                ControlFlow::Continue(())
            }
            Some(existing) if existing == name => ControlFlow::Continue(()),
            Some(_) => ControlFlow::Break(()),
        }
    });
    if single.is_continue() {
        found
    } else {
        None
    }
}

/// Collect the variable names an expression reads from the **current row**
/// — [`expr_vars`] with every nested scope's reads left out: a subquery
/// expression's body (`EXISTS` / `COUNT` / `COLLECT`), a pattern predicate
/// or path expression, and a comprehension's / quantifier's / reduce's
/// per-element bodies read names of their own scope, never this row.
///
/// The consumers are the projections that end an input name's scope: after
/// a `DISTINCT` or aggregating `WITH`/`RETURN`, its `WHERE` / `ORDER BY`
/// may only read what the projection exposes, so a subquery body there
/// that re-uses a dropped name binds it fresh (Neo4j-verified; REL8-2023
/// issue 64) — seeding the body from the row would pin it to the dropped
/// value. A name the projection does expose is in the emitted row anyway,
/// so a body's correlation on it needs no seed either.
pub fn expr_row_vars(expr: &Expr, out: &mut HashSet<String>) {
    collect_reads(expr, out, CURRENT_ROW);
}

/// Variables referenced by the dynamic (`$(…)`) parts of a label
/// expression: a fold over `each_label_expr_child`, the one enumeration
/// of the `LabelExpr` structure. The variant vocabulary is matched in
/// that helper alone, so a new `LabelExpr` variant fails compilation
/// there and is picked up here without a second match to keep aligned.
pub fn label_expr_vars(expr: &LabelExpr, out: &mut HashSet<String>) {
    each_label_expr_child(expr, &mut |child| expr_vars(child, out));
}

/// Node variables, then rel variables, of a path pattern's compact view
/// (`nodes`/`rels`) — the path variable excluded. Compact-view only:
/// lowering clears `nodes`/`rels` when an element is non-alternating or
/// quantified (see `walk_query`'s rule), so such a pattern yields nothing.
pub fn path_pattern_vars(path: &PathPattern) -> impl Iterator<Item = &SmallName> {
    path.nodes
        .iter()
        .filter_map(|n| n.variable.as_ref())
        .chain(path.rels.iter().filter_map(|r| r.variable.as_ref()))
}

/// Collect every name `expr` reads under `policy` into a typed
/// [`BTreeSet`], never stopping — the one typed collecting fold.
fn collect_names(expr: &Expr, policy: ReadPolicy, out: &mut BTreeSet<SmallName>) {
    let _ = own_scope_reads(expr, &mut Vec::new(), policy, &mut |name| {
        out.insert(name.clone());
        ControlFlow::Continue(())
    });
}

/// Typed companion to [`expr_vars`]: collects every variable name `expr` reads
/// under [`WHOLE_EXPR`] directly into a typed [`BTreeSet`] without rendering
/// through `String`.
pub(crate) fn expr_var_names(expr: &Expr, out: &mut BTreeSet<SmallName>) {
    collect_names(expr, WHOLE_EXPR, out);
}

/// [`expr_var_names`] under [`OUTSIDE_BODIES`]: the names `expr` itself
/// reads, with each subquery body left to the caller's descent so a body
/// is walked once, not once here and once there (REL8-3925).
pub(crate) fn expr_var_names_outside_bodies(expr: &Expr, out: &mut BTreeSet<SmallName>) {
    collect_names(expr, OUTSIDE_BODIES, out);
}

/// Typed core of [`path_pattern_mentions`]: collects every anchor and
/// expression-referenced name directly into a [`BTreeSet`] of [`SmallName`] so
/// internal typed callers (`own_scope_reads`, `OuterNameSink`) never render
/// through `String` and re-parse.
pub(crate) fn collect_path_pattern_mentions(path: &PathPattern, out: &mut BTreeSet<SmallName>) {
    out.extend(pattern_anchor_variables(path));
    let _ = walk_pattern(path, ExprRole::Read, &mut ExprNameSink { out });
}

/// Every variable name a path pattern *mentions*: each bound variable
/// (path, node, relationship, quantified subpath — a bound name equal to
/// an already-bound outer name is a correlation predicate, not a fresh
/// binding — the canonical [`pattern_anchor_variables`] list, the one
/// home of the binding set) plus every variable its expressions
/// reference (property maps, dynamic label/type expressions, element and
/// path predicates — the pattern-expression walk's feed over the
/// canonical [`crate::walk_query::walk_pattern`] dispatch). Beside
/// [`path_pattern_vars`], the pattern-name collectors' one home; the
/// expression feed is the clause-tree walk's own
/// [`crate::walk_query::walk_pattern`], ridden through the one
/// expr-collecting sink.
pub fn path_pattern_mentions(path: &PathPattern, out: &mut HashSet<String>) {
    let mut names = BTreeSet::new();
    collect_path_pattern_mentions(path, &mut names);
    out.extend(names.iter().map(SmallName::to_string));
}
