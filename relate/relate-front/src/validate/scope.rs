//! Cross-clause variable scope: usage-type tracking and the constraints
//! walk's scope carrier, two charters over one kind vocabulary.
//!
//! [`validate_variable_types`] detects variable-reuse type conflicts at
//! compile time by tracking variable usage types (Node, Relationship, Path)
//! across clauses. A clash involving a path is raised as `SyntaxError:
//! VariableAlreadyBound`; any other clash (node↔relationship, scalar↔node)
//! as `SyntaxError: VariableTypeConflict`, matching the openCypher TCK.
//! Cypher requires that a variable is used consistently: a relationship
//! variable cannot also appear as a node, a path variable cannot appear as a
//! node, and a scalar value cannot be used as a node or relationship in a
//! MATCH pattern.
//!
//! [`ExprScope`] — the constraints walk's name-and-kind carrier, re-exported
//! below from its own module beside the pattern→kind walk it binds through —
//! is the second charter: the scope every expression rule in this tree
//! reads, per clause.
//!
//! The subquery output-variable analysis this builds on lives in
//! [`super::output_vars`]; `call_scope` builds its CALL-subquery
//! scope-clause checks on it.

use crate::ident_hash::{IdentHashMap, IdentHashSet};
use relate_names::SmallName;

use relate_error::{EngineError, ErrorKind};
use relate_parser::{
    CallSubqueryClause, Clause, CreateClause, Expr, ExprKind, ForeachClause, LiteralValue,
    MatchClause, MergeClause, ReturnItem, Statement, WithClause,
};

// `pattern_usage` is the canonical pattern→kind walk's home — its own
// module, beside the walk it owns. Exposed to this subtree (not just
// `scope`) so `validate::expressions` — the constraints walk whose
// kind-tagged scope consumes the classification — binds through the same
// fold instead of a re-spelling.
pub(super) mod pattern_usage;

// `expr_scope` is the constraints walk's carrier; the re-export keeps the
// one public path its consumers already use (`super::scope::ExprScope`).
// `ordered` is the payload-generic scope-ordered clause walk; its
// re-export rides the same path.
mod expr_scope;
mod ordered;

pub(super) use self::expr_scope::ExprScope;
pub(super) use self::ordered::{walk_scope_ordered, ScopeOrderedVisit};
use self::pattern_usage::validate_match_patterns;
use super::self_reference::validate_create_self_reference;
use super::writes::{
    declare_new_name, validate_create_bindings, validate_dynamic_label_no_any,
    validate_dynamic_label_scope, validate_merge_bindings,
};
use crate::ast::collect::{clause_introduced_names, pattern_vars, project_with};
use crate::ast::naming::{effective_expr, effective_name};
use crate::ast::stmt_ref::StmtRef;
use crate::call_scope::{
    duplicate_outer_variable, leading_import, LeadingImport, LegacyImportForm,
};
use crate::output_vars::{compute_subquery_output_vars, compute_subquery_output_vars_seeded};
use crate::show_columns::{catalog_output_columns_with_spans, is_catalog_clause};

/// The one clause-scope lookup under an expression-local binder-shadow
/// set: a binder-shadowed name is undecided (the bound element's kind is
/// the scoped passes' recorded gap), never the clause-scope twin it
/// shadows. Both scope-carrying payload passes read it — the typed
/// builtin arguments' ([`super::static_args`]) and the boolean
/// positions' ([`super::boolean_scope`]) — so the shadowing rule cannot
/// drift between them.
pub(crate) fn shadowed_scope_kind<'a, V>(
    bindings: &'a IdentHashMap<SmallName, V>,
    shadowed: &IdentHashSet<SmallName>,
    name: &SmallName,
) -> Option<&'a V> {
    bindings.get(name).filter(|_| !shadowed.contains(name))
}

/// The TCK-keyed error kind for a type-conflicting reuse: the kind keys on
/// the NEW (later) usage — reused as a path is `VariableAlreadyBound`
/// (Match6 scenarios 21–24); reused as a node/relationship — including
/// reusing a path variable as one — is `VariableTypeConflict` (Match1
/// scenarios 7/8/10, Match2 9/10). Both the cross-clause and the
/// same-clause reuse checks select through this one predicate.
fn reuse_error_kind(new_type: VarType) -> ErrorKind {
    if new_type == VarType::Path {
        ErrorKind::VariableAlreadyBound
    } else {
        ErrorKind::VariableTypeConflict
    }
}

/// The type of a variable as determined by its usage context. The one
/// kind vocabulary: besides this module's type-conflict pass, the
/// constraints walk's kind-tagged scope (the paren-entity gate's carrier)
/// reads it per clause — a name absent from that carrier is a value, a
/// name holding one of the three entity kinds is an entity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum VarType {
    Node,
    Relationship,
    Path,
    /// A value projected through WITH that is not a simple variable pass-through.
    /// e.g., `WITH true AS n` or `WITH 123 AS n`
    Scalar,
}

/// How a name survives a `WITH` that does not project it — the one
/// survival vocabulary, on the entry (one carrier, one collection: no
/// second scope-level set):
/// - [`Carry::Value`]: a VALUE constant — always survives, and lends its
///   kind when the projection re-emits the name undecided (the
///   constant's value is still that kind, only its binding expression
///   re-derived).
/// - [`Carry::Visible`]: a scope clause's import or an expression
///   subquery's enclosing scope — survives only where the projection
///   dropped it, its kind re-decided by a projection that re-emits it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Carry {
    Value,
    Visible,
}

/// One in-scope name's payload in the constraints walk's entry map
/// (`expr_scope`'s carrier): the kind the walk classified the name to
/// (`None` the unconstrained name; presence in the map IS the name set)
/// and how it survives a `WITH` that does not project it
/// ([`Carry`], `None` the ordinary name that a dropped projection
/// delists). The scope home's shared vocabulary: the carrier holds the
/// map, `pattern_usage`'s fold writes it, the classification folds read
/// it.
#[derive(Clone, Debug, Default)]
pub(crate) struct NameInfo {
    pub(super) kind: Option<VarType>,
    pub(super) carry: Option<Carry>,
}

impl NameInfo {
    /// The VALUE-binding payload write, the one rule on this payload
    /// type: the name becomes a VALUE constant ([`Carry::Value`], the
    /// carry a `WITH` that does not project it keeps), and the kind is
    /// written only when the classifier decided one (`None` leaves an
    /// existing classification — or the absence of one — untouched).
    /// The scope home's two VALUE binders — the constraints walk's
    /// `ExprScope::bind_value_const` and the type pass's
    /// `bind_value_defs_types` commit loop — both ride it, so the two
    /// carriers' payloads cannot drift.
    pub(super) fn mark_value_const(&mut self, kind: Option<VarType>) {
        self.carry = Some(Carry::Value);
        if let Some(kind) = kind {
            self.kind = Some(kind);
        }
    }

    /// Clear any stale kind classification when a clause rebinds the name
    /// to an unconstrained value (such as a procedure `YIELD` output),
    /// while keeping any enclosing [`Carry`] survival intact so a shadowed
    /// outer variable inside a subquery does not retain an outdated entity
    /// or scalar classification nor drop its enclosing visibility carry.
    pub(super) fn clear_kind(&mut self) {
        self.kind = None;
    }
}

impl VarType {
    fn name(&self) -> &'static str {
        match self {
            VarType::Node => "node",
            VarType::Relationship => "relationship",
            VarType::Path => "path",
            VarType::Scalar => "scalar value",
        }
    }

    /// Whether this kind is one of the three entity kinds — the one
    /// entity test every consumer of the classification reads: a name
    /// the kind map holds as an entity reads as a single-node pattern
    /// when its lone parenthesized form is used as a predicate, while a
    /// `Scalar` (or an unconstrained absence) is a value.
    pub(crate) fn is_entity(self) -> bool {
        matches!(self, VarType::Node | VarType::Relationship | VarType::Path)
    }
}

/// The type-conflict pass's one scope value, mirroring the constraints
/// walk's `ExprScope` shape: one entry map holding every bound name
/// (presence IS the name set — no lockstep second collection) with the
/// kind each was classified to ([`NameInfo::kind`], `None` the
/// unconstrained name) and whether it is a VALUE constant that survives
/// a `WITH` ([`Carry::Value`], through the one shared carry fold
/// [`projected_entries`]), plus the shadowable boundary a FOREACH
/// body's CREATE/MERGE declarations may shadow — one value mutated
/// through the clause arms, so the next scope dimension does not widen
/// every arm's signature.
#[derive(Clone, Default)]
struct TypeScope {
    entries: IdentHashMap<SmallName, NameInfo>,
    shadowable: IdentHashSet<SmallName>,
}

impl TypeScope {
    /// The bound-name view the pre-existing write-gate helpers and the
    /// shared admission rule read (the `&IdentHashSet`-shaped snapshot
    /// of the entry map's keys).
    fn bound_names(&self) -> IdentHashSet<SmallName> {
        self.entries.keys().cloned().collect()
    }

    /// The kind a name was classified to — `None` for an unconstrained
    /// name and for a name out of scope.
    fn kind_of(&self, name: &SmallName) -> Option<VarType> {
        self.entries.get(name).and_then(|info| info.kind)
    }

    /// Bind names into the entry map: presence without a kind (a name
    /// already classified keeps its classification).
    fn bind_names(&mut self, names: impl IntoIterator<Item = SmallName>) {
        for name in names {
            self.entries.entry(name).or_default();
        }
    }
}

/// Validate a statement for variable type conflicts and VariableAlreadyBound errors.
///
/// Returns `Ok(())` if valid, or `Err(..)` with a `VariableTypeConflict` /
/// `VariableAlreadyBound` kind. Both the cross-clause and within-pattern checks
/// key the kind on the *reuse* (later) usage: reused as a path is
/// `VariableAlreadyBound`, reused as a node/relationship is
/// `VariableTypeConflict` (a path's element variables are treated as bound
/// before the path variable — see the ordering note in the collection loop).
pub fn validate_variable_types(stmt: &Statement) -> Result<(), EngineError> {
    let mut scope = TypeScope::default();
    bind_value_defs_types(&mut scope, StmtRef::Real(stmt).all_value_defs())?;
    validate_variable_types_in_clauses(&stmt.clauses, &mut scope)
}

fn bind_value_defs_types<'a>(
    scope: &mut TypeScope,
    value_defs: impl IntoIterator<Item = &'a relate_parser::ValueClause>,
) -> Result<(), EngineError> {
    for vc in value_defs {
        let mut clause_names: IdentHashSet<SmallName> = IdentHashSet::default();
        // Two-phase per clause, the classification's own visibility rule:
        // a binding's kind reads the pre-clause kinds, so a same-clause
        // sibling (`VALUE x = 1, y = x`) is invisible to the classifier
        // and a sequential clause (`VALUE x = 1 VALUE y = x`) is not.
        let mut clause_kinds: Vec<(SmallName, Option<VarType>)> =
            Vec::with_capacity(vc.bindings.len());
        let seen = scope.bound_names();
        for binding in &vc.bindings {
            crate::ast::collect::admit_value_binding(&binding.name, &seen, &mut clause_names)?;
            clause_kinds.push((
                binding.name.clone(),
                expr_var_type(&binding.expr, |name| scope.kind_of(name)),
            ));
        }
        for (name, kind) in clause_kinds {
            scope
                .entries
                .entry(name)
                .or_default()
                .mark_value_const(kind);
        }
    }
    Ok(())
}

/// The clause-list body of [`validate_variable_types`], factored out so
/// `FOREACH` bodies — which share the enclosing scope, unlike `CALL { }`
/// subqueries — are validated against the enclosing variable state instead
/// of skipping every check (LABS-81: a `FOREACH` body used to lower even
/// when the same clause was rejected at top level).
///
/// `scope.shadowable` names the variables a CREATE/MERGE declaration may
/// *shadow* instead of colliding with: the names every enclosing scope
/// bound. A `FOREACH` body starts a new scope holding only its loop
/// variable, so the enclosing names become shadowable there (Neo4j
/// `ForeachAcceptance` "Shadow outer variable in CREATE/MERGE"), while the
/// loop variable itself — declared in the body's own scope — stays
/// non-shadowable (the same suite's "Variable already defined in
/// CREATE/MERGE").
fn validate_variable_types_in_clauses(
    clauses: &[Clause],
    scope: &mut TypeScope,
) -> Result<(), EngineError> {
    for clause in clauses {
        match clause {
            Clause::Match(mc) => apply_match(clause, mc, scope)?,
            Clause::With(wc) => apply_with(wc, scope),
            Clause::Unwind(uw) => {
                declare_binding(&uw.alias, uw.alias_span.0, clause, scope)?;
            }
            Clause::LoadCSV(lc) => {
                declare_binding(&lc.alias, lc.alias_span.0, clause, scope)?;
            }
            Clause::Create(cc) => apply_create(cc, scope)?,
            Clause::Merge(mc) => apply_merge(mc, scope)?,
            Clause::CallProcedure(cp) => check_yield_names_not_bound(
                cp.yields
                    .items()
                    .iter()
                    .map(|item| (item.effective_name(), item.output_span())),
                scope,
            )?,
            Clause::CallSubquery(csq) => apply_call_subquery(csq, scope)?,
            c if is_catalog_clause(c) => {
                check_yield_names_not_bound(catalog_output_columns_with_spans(c), scope)?;
            }
            Clause::Foreach(f) => apply_foreach(f, scope)?,
            _ => {}
        }
    }

    Ok(())
}

/// The MATCH policy: every variable usage in the clause's patterns is
/// type-checked, then the clause's introduced names (the pattern's, and a
/// SEARCH score variable) become bound.
fn apply_match(
    clause: &Clause,
    mc: &MatchClause,
    scope: &mut TypeScope,
) -> Result<(), EngineError> {
    validate_match_patterns(&mc.pattern, &mut scope.entries)?;
    scope.bind_names(clause_introduced_names(clause));
    Ok(())
}

/// The kind of an expression — through the paren-transparent form
/// (LABS-1615/1616), so `WITH (n)` passes the variable's kind through
/// exactly like `WITH n`. A null literal constrains nothing (null is
/// compatible with any type); an expression whose kind is decided per row
/// (a function call, `coalesce(b, c)`, …) leaves the name unconstrained —
/// absent, not `Scalar`.
pub(crate) fn expr_var_type(
    expr: &Expr,
    kind_of: impl Fn(&SmallName) -> Option<VarType>,
) -> Option<VarType> {
    match &crate::ast::tree::unparen(expr).kind {
        ExprKind::Variable(v) => kind_of(v),
        ExprKind::Literal(LiteralValue::Null) => None,
        // Known scalar types: literals, list literals, map literals.
        // These definitely can't be nodes or relationships.
        ExprKind::Literal(_) | ExprKind::List(_) | ExprKind::Map(_) => Some(VarType::Scalar),
        ExprKind::PathConstruct(_) => Some(VarType::Path),
        // The literal a plan-cache placeholder replaced. Null still
        // constrains nothing.
        ExprKind::Parameter(name) => match relate_core::auto_literal(name) {
            Some(value) if !value.is_null() => Some(VarType::Scalar),
            _ => None,
        },
        _ => None,
    }
}

/// The one WITH/RETURN projection over a kind-carrying entry map — the
/// [`project_with`] skeleton's [`NameInfo`] payload instantiation,
/// carried by both scope carriers' projections (this pass's
/// [`apply_with`], the constraints walk's `ExprScope::projected`), so
/// the two passes' projections cannot drift: a `*` passes every entry
/// through (name, kind and carry together), every other item
/// contributes its effective name with the kind its expression
/// classified to, its carry read from the input. The carried names then
/// survive a projection that does not project them, one carry rule for
/// both sources: a VALUE constant keeps its name and its kind (the
/// constant's value is still that kind, only its binding expression
/// re-derived), while an always-visible import is re-added only where
/// the projection dropped it, its kind re-decided by a projection that
/// re-emits it.
pub(crate) fn projected_entries(
    items: &[ReturnItem],
    source: &IdentHashMap<SmallName, NameInfo>,
) -> IdentHashMap<SmallName, NameInfo> {
    let mut entries = project_with(items, source, |item| {
        let alias = effective_name(item)?;
        let kind = expr_var_type(effective_expr(item), |name| {
            source.get(name).and_then(|info| info.kind)
        });
        let carry = source.get(&alias).and_then(|info| info.carry);
        Some((alias, NameInfo { kind, carry }))
    });
    for (name, info) in source {
        // One insertion rule for both carry sources: the carried name is
        // re-added where the projection dropped it, and a VALUE constant
        // additionally lends its kind to a projection that re-emits it
        // undecided.
        if let Some(carry) = info.carry {
            let out = entries.entry(name.clone()).or_insert_with(|| info.clone());
            if carry == Carry::Value && out.kind.is_none() && info.kind.is_some() {
                out.kind = info.kind;
            }
        }
    }
    entries
}

/// The WITH policy: the projection replaces the entry map through the
/// one shared [`projected_entries`] fold — the same skeleton and the
/// same carry rule the constraints walk's carrier projects through — so
/// the two passes cannot disagree on what the clause projected.
fn apply_with(wc: &WithClause, scope: &mut TypeScope) {
    scope.entries = projected_entries(&wc.items, &scope.entries);
}

/// The UNWIND / LOAD CSV policy: a binding clause introduces a NEW
/// variable, so re-using an in-scope name is 42N59 ("variable already
/// defined"), not a silent shadow (`WITH 1 AS x UNWIND [1] AS x`,
/// AggregationAcceptance "Should not duplicate errors"); only a name a
/// FOREACH body may shadow is exempt. One rule through
/// [`declare_new_name`], then the clause's names become bound.
fn declare_binding(
    alias: &SmallName,
    alias_span: Option<relate_model::Span>,
    clause: &Clause,
    scope: &mut TypeScope,
) -> Result<(), EngineError> {
    declare_new_name(
        alias,
        |name| scope.entries.contains_key(name),
        |name| scope.shadowable.contains(name),
        false,
        alias_span,
    )?;
    scope.bind_names(clause_introduced_names(clause));
    Ok(())
}

/// The CREATE policy: the binding, dynamic-label and 42I58 self-reference
/// gates, then the pattern's names become bound. Every gate takes the
/// clause's patterns.
fn apply_create(cc: &CreateClause, scope: &mut TypeScope) -> Result<(), EngineError> {
    // The bound-name view the pre-existing write-gate helpers read.
    let bound = scope.bound_names();
    // Check for VariableAlreadyBound: if a variable used in CREATE
    // for a node is already bound (from MATCH/previous CREATE), error
    validate_create_bindings(&cc.pattern, &bound, &scope.shadowable)?;
    // CIP-156: `$any()` is a MATCH-only disjunction quantifier;
    // a dynamic label/type expression can't reference a
    // variable this very CREATE clause creates.
    validate_dynamic_label_no_any(&cc.pattern)?;
    validate_dynamic_label_scope(&cc.pattern, &bound)?;
    // 42I58 (Cypher 25): the property values may not read an
    // entity this clause creates. This pass knows the exact
    // enclosing bindings -- and reaches `FOREACH` bodies with
    // them -- so a bare element variable the enclosing scope
    // already binds is a reference, not a declaration.
    validate_create_self_reference(&cc.pattern, &bound)?;
    // Track new variables created by CREATE
    scope.bind_names(pattern_vars(&cc.pattern).into_iter().cloned());
    Ok(())
}

/// The MERGE policy: the same binding and dynamic-label gates as CREATE
/// (see `apply_create`), then the pattern's names become bound.
fn apply_merge(mc: &MergeClause, scope: &mut TypeScope) -> Result<(), EngineError> {
    // The bound-name view the pre-existing write-gate helpers read.
    let bound = scope.bound_names();
    // Check for VariableAlreadyBound in MERGE: node/rel variables that
    // are already bound should not be redefined
    validate_merge_bindings(&mc.pattern, &bound, &scope.shadowable)?;
    // CIP-156: same rules as CREATE (see above).
    let merge_pattern = std::slice::from_ref(&mc.pattern);
    validate_dynamic_label_no_any(merge_pattern)?;
    validate_dynamic_label_scope(merge_pattern, &bound)?;
    // 42I58 (Cypher 25): the same-clause reference rule CREATE applies --
    // the merged entity's own property map and ON CREATE/ON MATCH SET values
    // may not read it when the clause declares it.
    validate_create_self_reference(merge_pattern, &bound)?;
    // Track new variables from MERGE
    scope.bind_names(pattern_vars(merge_pattern).into_iter().cloned());
    Ok(())
}

/// The CALL-subquery policy: the legacy-importing collision check, then
/// the subquery's exported names (canonical lenient derivation) and an
/// `IN TRANSACTIONS … REPORT STATUS` variable become bound.
fn apply_call_subquery(csq: &CallSubqueryClause, scope: &mut TypeScope) -> Result<(), EngineError> {
    // The bound-name view the pre-existing collision check and the
    // lenient export derivation read.
    let bound = scope.bound_names();
    validate_legacy_import_collision(csq, &bound)?;

    // Bind the names the subquery exports through the canonical
    // lenient derivation (the same one the expression validator's
    // CALL arm and the SEARCH scope walk use).
    let exports = crate::call_scope::call_subquery_exports(csq, &bound);
    scope.bind_names(exports);

    // `REPORT STATUS AS <var>` must bind a
    // NEW variable name -- one not already in scope when the
    // CALL clause is reached. The extraction is the one shared
    // `status_binding` (call_scope), the new-name policy this walk's.
    if let Some(var) = crate::call_scope::status_binding(csq) {
        declare_new_name(
            var,
            |name| scope.entries.contains_key(name),
            |_| false,
            false,
            None,
        )?;
        scope.bind_names([var.clone()]);
    }
    Ok(())
}

/// The FOREACH policy: the body shares the enclosing scope (it is not an
/// isolated subquery), so the body clauses are validated against the
/// enclosing bindings plus the loop variable. Bindings the body creates
/// do not escape (FOREACH exports nothing), so the body is walked with a
/// cloned state.
fn apply_foreach(f: &ForeachClause, scope: &TypeScope) -> Result<(), EngineError> {
    let mut body = scope.clone();
    body.bind_names([f.variable.clone()]);
    body.shadowable = body.entries.keys().cloned().collect();
    body.shadowable.remove(&f.variable);
    validate_variable_types_in_clauses(&f.clauses, &mut body)
}

/// The one yield-binding policy of `validate_variable_types`, shared by a
/// `CALL … YIELD` and by every SHOW/TERMINATE arm: `cols` (already
/// alias-resolved) must contain no duplicates and none already bound
/// -- both raise the same `VariableAlreadyBound` error -- then every
/// name is added to the bound names.
fn check_yield_names_not_bound(
    cols: impl IntoIterator<Item = (SmallName, Option<relate_model::Span>)>,
    scope: &mut TypeScope,
) -> Result<(), EngineError> {
    // Two passes, one policy: every shadow error against the pre-clause
    // bound set fires before any duplicate error, so a query with both
    // violations always names the shadowed outer variable, never the
    // earlier duplicate. The SHOW family and `CALL … YIELD` share it.
    let cols: Vec<(SmallName, Option<relate_model::Span>)> = cols.into_iter().collect();
    for (name, at) in &cols {
        declare_new_name(
            name,
            |name| scope.entries.contains_key(name),
            |_| false,
            false,
            *at,
        )?;
    }
    // The duplicate half routes through the shared admission
    // ([`crate::ast::collect::admit_value_binding`] over an empty
    // statement-seen set — the within-clause case): the duplicate rule
    // lives in one place, the two-pass ordering stays this call
    // sequence.
    let mut seen = IdentHashSet::default();
    for (name, at) in &cols {
        crate::ast::collect::admit_value_binding(name, &IdentHashSet::default(), &mut seen)
            .map_err(|error| error.located(*at))?;
    }
    scope.bind_names(cols.into_iter().map(|(name, _)| name));
    Ok(())
}

/// The stage's retained-output set — the single-stage fold
/// ([`crate::output_vars::local_stage_output_vars`]) over an empty seed,
/// with its `None` (no terminating projection) as the empty set — the
/// one derivation every "which of this stage's names does its own
/// output keep" reader holds: [`stage_consts_past_next`]'s retention
/// half and the constraints walk's carrier
/// ([`crate::validate::scope::ExprScope::drop_stage_value_consts`])
/// both read it, so the two cannot re-derive the stage's projection.
pub(super) fn retained_stage_outputs(stage: &Statement) -> IdentHashSet<SmallName> {
    crate::output_vars::local_stage_output_vars(stage, &IdentHashSet::default()).unwrap_or_default()
}

/// The NEXT-boundary retention fold for a stage's local VALUE constants,
/// the one spelling the expression-subquery body walk reads
/// ([`crate::validate::expressions`]): a constant survives into the
/// following stage iff the stage's own output retained it
/// ([`retained_stage_outputs`], computed here once) or an enclosing
/// scope had already declared it — and either way it stops being
/// stage-local.
pub(crate) fn stage_consts_past_next(
    stage: &Statement,
    stage_consts: &IdentHashSet<SmallName>,
    enclosing: &IdentHashSet<SmallName>,
) -> IdentHashSet<SmallName> {
    let retained = retained_stage_outputs(stage);
    stage_consts
        .iter()
        .filter(|name| retained.contains(*name) || enclosing.contains(*name))
        .cloned()
        .collect()
}

fn validate_legacy_import_collision(
    csq: &CallSubqueryClause,
    bound_vars: &IdentHashSet<SmallName>,
) -> Result<(), EngineError> {
    // The one USE-skipping import-boundary probe, the same value the
    // constraints walk's CALL seed reads.
    let LeadingImport::Legacy(form) = leading_import(&csq.statement.clauses) else {
        return Ok(());
    };
    let (imported, exported) = match form {
        LegacyImportForm::Star => (
            bound_vars.clone(),
            compute_subquery_output_vars_seeded(&csq.statement, bound_vars),
        ),
        LegacyImportForm::Named(imported) => {
            (imported, compute_subquery_output_vars(&csq.statement))
        }
    };
    if let Some(exported) = exported {
        if let Some(name) = imported
            .iter()
            .filter(|v| exported.contains(*v) && bound_vars.contains(*v))
            .min()
        {
            // `.min()`, not first-found: the reported name must not follow
            // the process-seeded hash order (ADR-0505 §4).
            return Err(name.with_str(duplicate_outer_variable).located(
                crate::call_scope::export_site(
                    crate::call_scope::terminal_stage(&csq.statement),
                    name,
                ),
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_and_validate(query: &str) -> Result<(), String> {
        let stmt = relate_parser::parse(query).map_err(|e| e.to_string())?;
        validate_variable_types(&stmt).map_err(|e| e.to_string())
    }
    // 42N59: a binding clause introduces a new name, it never silently
    // shadows one (`WITH 1 AS x UNWIND [1] AS x`,
    // AggregationAcceptance "Should not duplicate errors"). A WITH/RETURN
    // projection may still re-alias a name.
    #[test]
    fn unwind_rebinding_an_in_scope_variable_is_rejected() {
        for query in [
            "WITH 1 AS x UNWIND [1] AS x RETURN x",
            "UNWIND [1] AS x UNWIND [2] AS x RETURN x",
        ] {
            let err = parse_and_validate(query).unwrap_err();
            assert!(err.contains("VariableAlreadyBound"), "{query}: {err}");
        }
        for query in [
            "WITH 1 AS x WITH 2 AS x RETURN x",
            "WITH 1 AS x RETURN x AS x",
            "UNWIND [1] AS x UNWIND [2] AS y RETURN x, y",
        ] {
            assert!(parse_and_validate(query).is_ok(), "{query}");
        }
    }

    /// A `*` item in a WITH passes the incoming scope through *and keeps
    /// the names the same projection introduced before it* — the canonical
    /// `projected_names` rule (the ad-hoc reset-on-star loop this replaced
    /// dropped them, leaving the name set behind the type map). Pinned
    /// through 42N59: `a` is still in scope after `WITH n AS a, *`, so
    /// rebinding it is rejected.
    #[test]
    fn with_star_keeps_names_projected_before_it() {
        let err = parse_and_validate("WITH 1 AS n WITH n AS a, * UNWIND [1] AS a RETURN a")
            .expect_err("a name projected before a `*` item stays in scope");
        assert!(err.contains("VariableAlreadyBound"), "{err}");
    }

    #[test]
    fn test_call_subquery_legacy_importing_with_return_star_rebinds_outer_var() {
        // Per CIP-218, a bare `WITH a` (no scope-clause parens) imports the
        // outer `a`; `RETURN *` re-exposes it, colliding with the
        // already-bound outer `a`.
        let result = parse_and_validate("WITH 1 AS a CALL { WITH a RETURN * } RETURN a");
        assert!(result.is_err(), "Expected VariableAlreadyBound");
        assert!(result.unwrap_err().contains("VariableAlreadyBound"));
    }

    #[test]
    fn test_call_subquery_legacy_importing_with_star_and_extra_item() {
        // `WITH *, a AS x` re-selects the imported
        // `a` before the terminal `RETURN *` re-exports it.
        let result = parse_and_validate(
            "WITH 1 AS a, 2 AS b CALL { WITH a WITH *, a AS x RETURN * } RETURN *",
        );
        assert!(result.is_err(), "Expected VariableAlreadyBound");
        assert!(result.unwrap_err().contains("VariableAlreadyBound"));
    }

    /// Several imported names collide: the reported one is the smallest,
    /// never the process-seeded hash order's first (ADR-0505 §4).
    #[test]
    fn test_call_subquery_multiple_collisions_report_the_smallest_name() {
        let error = parse_and_validate(
            "WITH 1 AS e, 2 AS d, 3 AS c, 4 AS b, 5 AS a \
             CALL { WITH e, d, c, b, a RETURN * } RETURN a",
        )
        .expect_err("Expected VariableAlreadyBound");
        assert!(error.contains("Variable `a` already declared"), "{error}");
    }

    #[test]
    fn test_call_subquery_new_variable_name_is_fine() {
        // A CALL {} subquery that returns a *new* name (not colliding with
        // anything bound outside it) must not be rejected.
        let result = parse_and_validate("WITH 1 AS a CALL { WITH a RETURN a AS b } RETURN a, b");
        assert!(result.is_ok(), "Expected valid query: {result:?}");
    }

    #[test]
    fn test_call_subquery_without_importing_with_is_unaffected() {
        // No bare importing WITH at the head of the subquery -- the new
        // check must not fire at all.
        let result = parse_and_validate("CALL { MATCH (n) RETURN n } RETURN n");
        assert!(result.is_ok(), "Expected valid query: {result:?}");
    }

    /// LABS-1615/1616's paren family: `WITH (a)` is the legacy importing
    /// form — redundant parens around the variable are transparent, the
    /// paren-free spelling of `WITH a` (the lowered item is the bare
    /// variable). The collision behaves like the bare form's, and a new
    /// name under the parenthesized import is fine.
    #[test]
    fn test_call_subquery_parenthesized_importing_with_imports() {
        let error = parse_and_validate("WITH 1 AS a CALL { WITH (a) RETURN * } RETURN a")
            .expect_err("a parenthesized import must collide like the bare one");
        assert!(error.contains("VariableAlreadyBound"), "{error}");
        let result = parse_and_validate("WITH 1 AS a CALL { WITH (a) RETURN a AS b } RETURN a, b");
        assert!(result.is_ok(), "Expected valid query: {result:?}");
    }

    #[test]
    fn test_call_in_transactions_importing_with_write_only_body_is_valid() {
        // ADR-0210 / LABS-264: the importing `WITH n` is not the terminal
        // projection — a trailing write clause ends the body, which exports
        // nothing, so no collision with the outer `n` can exist. This is
        // the standard bulk-delete idiom.
        for query in [
            "MATCH (n) CALL { WITH n DETACH DELETE n } IN TRANSACTIONS OF 10 ROWS",
            "MATCH (n) CALL { WITH n SET n.seen = true } IN TRANSACTIONS",
            "MATCH (n) CALL { WITH n REMOVE n.seen } IN TRANSACTIONS OF 2 ROWS",
            "MATCH (n) CALL { WITH n FOREACH (i IN [1] | SET n.i = i) } IN TRANSACTIONS",
        ] {
            let result = parse_and_validate(query);
            assert!(result.is_ok(), "Expected valid query `{query}`: {result:?}");
        }
    }

    #[test]
    fn test_call_in_transactions_importing_with_reexported_still_rejected() {
        // ADR-0210 keeps the collision rule for bodies whose terminal
        // projection DOES re-export the imported name.
        let result =
            parse_and_validate("MATCH (n) CALL { WITH n RETURN n } IN TRANSACTIONS OF 10 ROWS");
        assert!(result.is_err(), "Expected VariableAlreadyBound");
        assert!(result.unwrap_err().contains("VariableAlreadyBound"));
    }

    #[test]
    fn test_write_then_return_in_subquery_body_still_projects() {
        // A write before the terminal RETURN does not hide the projection:
        // the RETURN still re-exports the imported name and collides.
        let result =
            parse_and_validate("MATCH (n) CALL { WITH n SET n.seen = true RETURN n } RETURN n");
        assert!(result.is_err(), "Expected VariableAlreadyBound");
        assert!(result.unwrap_err().contains("VariableAlreadyBound"));
    }

    #[test]
    fn test_valid_rel_reuse() {
        // Same rel variable in different MATCHes is fine as long as it's always a rel
        let result = parse_and_validate("MATCH ()-[r]-() RETURN r");
        assert!(result.is_ok(), "Expected valid query: {result:?}");
    }

    #[test]
    fn nested_quantified_path_pattern_is_a_typed_error_not_a_panic() {
        // LABS-70: the parser forbids nested QPPs, but a
        // hand-built AST can still reach this validator through the pub
        // entry point — it must return a typed error, never `unreachable!`.
        // (The statement is the shared LABS-70 fixture —
        // `pattern_usage::nested_quantified_path_statement` — so every
        // pin that drives the shape directly builds it once.)
        let stmt = pattern_usage::nested_quantified_path_statement();
        let err = validate_variable_types(&stmt).unwrap_err();
        assert!(
            err.to_string().contains("NestedQuantification"),
            "wrong error: {err}"
        );
    }

    #[test]
    fn foreach_bodies_share_enclosing_scope_for_write_checks() {
        // LABS-81: a FOREACH body is not a validation blind spot — the same
        // write-pattern rules as top level apply, against the enclosing
        // scope.
        let result = parse_and_validate("FOREACH (x IN [1] | CREATE (a)-[:R]-(b))");
        assert!(
            result.unwrap_err().contains("RequiresDirectedRelationship"),
            "undirected CREATE in a FOREACH body must be rejected"
        );
        let result = parse_and_validate("CREATE (n) FOREACH (x IN [1] | CREATE (n))");
        assert!(
            result.is_ok(),
            "a FOREACH body may shadow an enclosing-scope variable: {result:?}"
        );
        // Regression: ordinary FOREACH bodies still validate.
        for query in [
            "FOREACH (x IN [1] | CREATE (:L))",
            "MATCH (n) FOREACH (x IN [1] | SET n.p = x)",
            "FOREACH (x IN [1] | FOREACH (y IN [2] | CREATE (:L)))",
        ] {
            let result = parse_and_validate(query);
            assert!(result.is_ok(), "Expected valid query {query}: {result:?}");
        }
    }

    #[test]
    fn foreach_body_shadows_enclosing_names_but_not_its_loop_variable() {
        // Neo4j `ForeachAcceptance` "Shadow outer variable in CREATE/MERGE":
        // the body is a fresh scope, so a CREATE/MERGE declaration may shadow
        // any name an enclosing scope bound — with or without labels and
        // properties.
        for query in [
            "MATCH (n) FOREACH (_ IN [1] | CREATE (n))",
            "MATCH (n) FOREACH (_ IN [1] | CREATE (n)-[:R]->(n))",
            "MATCH ()-[r:R]->() FOREACH (_ IN [1] | CREATE ()-[r:R]->())",
            "MATCH (n) FOREACH (_ IN [1] | MERGE (n {prop: 1}))",
            "MATCH ()-[r:R]->() FOREACH (_ IN [1] | MERGE ()-[r:R {prop: 1}]->())",
            "WITH 1 AS target FOREACH (_ IN [1] | CREATE (target:Lead))",
            "MATCH p = (n) FOREACH (n IN nodes(p) | FOREACH (m IN nodes(p) | CREATE (n)))",
        ] {
            let result = parse_and_validate(query);
            assert!(result.is_ok(), "Expected valid query {query}: {result:?}");
        }
        // The loop variable itself is declared in the body's own scope, so
        // re-declaring it is still `VariableAlreadyBound` (the same suite's
        // "Variable already defined in CREATE/MERGE").
        for query in [
            "MATCH p = () FOREACH (n IN nodes(p) | CREATE (n))",
            "MATCH p = ()-[:R]->() FOREACH (r IN relationships(p) | MERGE ()-[r:R]->())",
        ] {
            let result = parse_and_validate(query);
            assert!(
                result.unwrap_err().contains("VariableAlreadyBound"),
                "re-declaring the FOREACH loop variable must be rejected: {query}"
            );
        }
    }
}
