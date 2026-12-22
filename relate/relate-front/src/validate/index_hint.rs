//! `USING INDEX` and `USING SCAN` hint fulfillability: 42N62 for an undefined
//! hint variable, 42N76 for a hint the MATCH cannot serve or for conflicting
//! leaf-plan hints on the same variable within one query graph.
//!
//! A hint `USING INDEX <var>:<Label>(<prop>)` is fulfillable exactly when
//! the MATCH's graph pattern binds `<var>` as a *node* carrying `<Label>`
//! (in the pattern — a label disjunction counts through its arms:
//! `(n:Movie|Genre)` fulfils a hint on `:Movie`, live Neo4j 2026.11 — or
//! in a label predicate, which must *assert* the label: a disjunctive
//! label predicate asserts no single label, live 2026.09) or as a
//! *relationship* of type `<Label>` (in the pattern's type expression),
//! and the WHERE clause
//! contains a compatible predicate on `<var>.<prop>` for every hinted
//! property (a composite hint `(a, b)` needs both keys, each from the
//! inline map, an element `WHERE` or the clause `WHERE`) — an
//! equality/range comparison, a chronological comparison
//! (`IS [NOT] BEFORE | AFTER | SAME INSTANT | SAME REPRESENTATION`, served
//! from a RANGE index), an `IN`, a string predicate, `IS NOT NULL`
//! (served from a RANGE index, so not under a `TEXT INDEX` or `POINT INDEX`
//! hint), a `point.withinBBox(<var>.<prop>, …)` bounding box, or a bounded
//! `point.distance(<var>.<prop>, …) < d` / `<= d` radius check (the point
//! seeks, plain `USING INDEX` and `USING POINT INDEX` hints only). The
//! predicate must sit in the WHERE
//! clause's top-level boolean structure — reachable through `AND`, `OR`,
//! `NOT` and parentheses only; under `XOR` or any other expression it does
//! not count (live Neo4j 2026.11). `id(v)`/`elementId(v)` as the
//! compared value is not a constant an index can serve, and `IS NULL`,
//! `NOT v.p IS NULL` and `<>` are not index predicates either (all
//! live-verified, 2026.10.1). Every rule here is live-verified against
//! neo4j:2026.09-enterprise; Relate's planner is not cost-based, so the
//! hint steers nothing — only the compile-time rejection is reproduced.
//!
//! A hint `USING SCAN <var>:<Label>` follows the same undefined-variable
//! (42N62) and label/type-presence (42N76) rules as `USING INDEX` without
//! requiring a property predicate.
//!
//! Multiple distinct leaf-plan hints (`USING [RANGE|TEXT|POINT] INDEX [SEEK]`
//! and `USING SCAN`) on the same variable within one query graph (one `MATCH`
//! or consecutive non-optional `MATCH` clauses) conflict with 42N76 whenever
//! at least one of them is an index hint and no top-level disjunction (`OR`
//! in `WHERE`, or a node label disjunction in the pattern) can serve every
//! competing hint across separate arms (`conflicts`). Multiple `USING SCAN`
//! hints alone (intersection/union scans) and `USING JOIN ON` hints do not
//! conflict.
//!
//! The typed spellings — `USING RANGE INDEX <var>:<Label>(<prop>)`
//! (`relate_parser::IndexHintKind::RangeIndex`), `USING TEXT INDEX
//! <var>:<Label>(<prop>)` (`relate_parser::IndexHintKind::TextIndex`), and
//! `USING POINT INDEX <var>:<Label>(<prop>)`
//! (`relate_parser::IndexHintKind::PointIndex`) —
//! pass through this same battery: RANGE was verified against Neo4j
//! 2026.10.1 accepted-with-an-equality-predicate and TEXT with a CONTAINS
//! predicate. The kind-specific rules sit in `capabilities`: `IS NOT NULL`
//! (plain and RANGE hints are served by it, TEXT and POINT hints are not),
//! spatial seeks (plain and POINT hints only), and the compared value (a
//! TEXT hint is not served by a comparison or `IN` whose value is known not
//! to be a string, such as `n.age = 30` or `n.name IN ['a', null]` — live
//! Neo4j 2026.11).
//! Otherwise the kinds differ only in the spelling the 42N76 text renders.
//!
//! Label and property identity is exact (labels are case-sensitive
//! everywhere else in the engine; only function names are matched
//! case-insensitively).

mod conflicts;
#[cfg(test)]
mod tests;

use crate::ast::boolean_slot::is_boolean_operator;
use crate::ast::collect::lexical_identity_excluded;
use crate::ast::tree::{call_named, expr_contains, flatten_binary, var_property, SubqueryDescent};
use crate::ident_hash::{IdentHashMap, IdentHashSet};
use relate_model::identifier::quote_identifier_shaped;
use relate_model::Spanned;
use relate_names::SmallName;

use relate_core::LiteralValueKind;
use relate_error::{EngineError, ErrorKind};
use relate_parser::{
    Clause, ComparisonExpr, Expr, ExprKind, IndexHint, IndexHintKind, LabelExpr, MatchClause,
    PatternElement, PatternPath, ScanHint,
};

use super::static_literal::{outside, static_list_element_kinds, static_type_outside};

fn flush_match_group(group: &mut Vec<&MatchClause>) -> Result<(), EngineError> {
    validate_match_group(group)?;
    group.clear();
    Ok(())
}

/// The hint battery: per-query-graph individual fulfillability for
/// `USING INDEX` and `USING SCAN` hints, plus per-query-graph conflict
/// detection across consecutive non-optional `MATCH` clauses.
pub fn validate_index_hints(clauses: &[Clause]) -> Result<(), EngineError> {
    let mut group: Vec<&MatchClause> = Vec::new();
    for clause in clauses {
        match clause {
            Clause::Match(mc) if !mc.optional && mc.search.is_none() => group.push(mc),
            Clause::Match(mc) => {
                // An OPTIONAL MATCH or a MATCH carrying SEARCH closes any
                // preceding non-optional MATCH group and forms its own graph.
                flush_match_group(&mut group)?;
                validate_match_group(&[mc])?;
            }
            _ => flush_match_group(&mut group)?,
        }
    }
    flush_match_group(&mut group)
}

/// Validate one query graph (either a single `OPTIONAL MATCH`/`SEARCH MATCH`
/// or a run of consecutive non-optional `MATCH` clauses):
/// 1. 42N62: every hint variable must already be bound in this query graph at
///    or before the `MATCH` clause carrying the hint;
/// 2. 42N76: every `USING INDEX` and `USING SCAN` hint must be individually
///    fulfillable by the query graph's combined pattern and `WHERE` clauses;
/// 3. 42N76: competing leaf-plan hints on the same variable must not conflict.
fn validate_match_group(matches: &[&MatchClause]) -> Result<(), EngineError> {
    if matches
        .iter()
        .all(|mc| mc.using_index.is_empty() && mc.using_scan.is_empty())
    {
        return Ok(());
    }
    let mut pattern = PatternBindings::default();
    for mc in matches {
        pattern.bind_paths(&mc.pattern);
        for (var, at) in mc
            .using_index
            .iter()
            .map(|h| (&h.variable, h.variable_span.0))
            .chain(
                mc.using_scan
                    .iter()
                    .map(|h| (&h.variable, h.variable_span.0)),
            )
        {
            if !pattern.vars.contains_key(var) {
                return Err(var.with_str(EngineError::undefined_variable).located(at));
            }
        }
    }
    let clause_wheres: Vec<&Expr> = matches
        .iter()
        .filter_map(|mc| mc.where_expr.as_ref())
        .collect();
    for mc in matches {
        for hint in &mc.using_index {
            let var = &pattern.vars[&hint.variable];
            // A node hint needs its label servable from the pattern (asserted,
            // or an arm of a label disjunction) or asserted by an in-scope
            // WHERE label predicate (or supplied alongside its predicate in a
            // single-variable WHERE OR arm); a relationship hint (`USING INDEX
            // r:REL(p)`) needs the type in the relationship pattern's type
            // expression.
            if !((var.serves_label(&hint.variable, &hint.label, &clause_wheres)
                && var.serves_predicate(hint, &clause_wheres))
                || where_or_arm_serves_index(var, hint, &pattern, &clause_wheres))
            {
                return Err(unfulfillable_hints(&[render_index_hint(hint)]).located(hint.span.0));
            }
        }
        for hint in &mc.using_scan {
            let var = &pattern.vars[&hint.variable];
            if !(var.serves_label(&hint.variable, &hint.label, &clause_wheres)
                || where_or_arm_serves_scan(var, hint, &pattern, &clause_wheres))
            {
                return Err(unfulfillable_hints(&[render_scan_hint(hint)]).located(hint.span.0));
            }
        }
    }
    conflicts::reject_conflicting_hints(matches, &pattern, &clause_wheres)
}

/// Flatten every in-scope `WHERE` expression of `var` into its top-level `AND`
/// conjuncts.
fn collect_where_conjuncts<'a>(var: &VarBinding<'a>, clause_wheres: &[&'a Expr]) -> Vec<&'a Expr> {
    let mut conjuncts = Vec::new();
    for expr in var.where_exprs(clause_wheres) {
        flatten_binary(expr, "AND", &mut conjuncts);
    }
    conjuncts
}

/// If `conjunct` is a top-level `OR` with ≥ 2 arms that each reference only
/// `variable` among pattern-bound variables, return its flattened arms.
fn single_var_or_arms<'a>(
    conjunct: &'a Expr,
    variable: &SmallName,
    pattern: &PatternBindings<'a>,
) -> Option<Vec<&'a Expr>> {
    let mut arms = Vec::new();
    flatten_binary(conjunct, "OR", &mut arms);
    if arms.len() >= 2
        && arms
            .iter()
            .all(|arm| arm_targets_only_var(arm, variable, pattern))
    {
        Some(arms)
    } else {
        None
    }
}

/// Whether an `OR` arm references `variable` and no other pattern-bound
/// variable (Neo4j's `OrLeafPlanner` only splits single-variable disjunctions).
fn arm_targets_only_var(expr: &Expr, variable: &SmallName, pattern: &PatternBindings<'_>) -> bool {
    let enter = |parent: &Expr, child: &Expr| !lexical_identity_excluded(parent, child);
    expr_contains(
        expr,
        enter,
        |node| matches!(&node.kind, ExprKind::Variable(name) if name == variable),
        SubqueryDescent::Opaque,
    ) && !expr_contains(
        expr,
        enter,
        |node| {
            matches!(
                &node.kind,
                ExprKind::Variable(name) if name != variable && pattern.vars.contains_key(name)
            )
        },
        SubqueryDescent::Opaque,
    )
}

/// Whether `arm` carries a compatible index predicate for every property of
/// `hint`.
fn arm_serves_index(arm: &Expr, hint: &IndexHint) -> bool {
    let caps = capabilities(hint.kind);
    hint.properties
        .iter()
        .all(|prop| where_has_index_predicate(arm, &hint.variable, prop, caps))
}

/// Whether any arm of a top-level single-variable `WHERE` `OR` conjunct on a
/// node binding satisfies `arm_ok`.
fn or_arm_serves<'a>(
    var: &VarBinding<'a>,
    variable: &SmallName,
    pattern: &PatternBindings<'a>,
    clause_wheres: &[&'a Expr],
    arm_ok: impl Fn(&Expr) -> bool,
) -> bool {
    if !matches!(var.entity, EntityBinding::Node { .. }) {
        return false;
    }
    collect_where_conjuncts(var, clause_wheres)
        .into_iter()
        .filter_map(|conjunct| single_var_or_arms(conjunct, variable, pattern))
        .flatten()
        .any(arm_ok)
}

/// Whether a single-variable `WHERE` `OR` arm supplies both the label and
/// every property predicate for a node index hint.
fn where_or_arm_serves_index<'a>(
    var: &VarBinding<'a>,
    hint: &IndexHint,
    pattern: &PatternBindings<'a>,
    clause_wheres: &[&'a Expr],
) -> bool {
    or_arm_serves(var, &hint.variable, pattern, clause_wheres, |arm| {
        where_has_label(arm, &hint.variable, &hint.label) && arm_serves_index(arm, hint)
    })
}

/// Whether a single-variable `WHERE` `OR` arm supplies the label for a node
/// scan hint.
fn where_or_arm_serves_scan<'a>(
    var: &VarBinding<'a>,
    hint: &ScanHint,
    pattern: &PatternBindings<'a>,
    clause_wheres: &[&'a Expr],
) -> bool {
    or_arm_serves(var, &hint.variable, pattern, clause_wheres, |arm| {
        where_has_label(arm, &hint.variable, &hint.label)
    })
}

fn render_index_hint(hint: &IndexHint) -> String {
    format!(
        "USING {} {}:{}({})",
        hint.kind.as_written(),
        // Both names render through the canonical display quoting
        // (bare when plain, backtick-escaped otherwise — the same
        // policy `properties_text` applies), so an exotic name
        // cannot break the message carrying it.
        hint.variable.with_str(quote_identifier_shaped),
        hint.label.with_str(quote_identifier_shaped),
        hint.properties_text()
    )
}

fn render_scan_hint(hint: &ScanHint) -> String {
    format!(
        "USING SCAN {}:{}",
        hint.variable.with_str(quote_identifier_shaped),
        hint.label.with_str(quote_identifier_shaped),
    )
}

fn unfulfillable_hints(rendered: &[String]) -> EngineError {
    EngineError::semantic(
        ErrorKind::InvalidPatternCharacter,
        format!(
            "unfulfillable hints: the hint(s) {} cannot be fulfilled",
            rendered.join(", ")
        ),
    )
}

/// Set of borrowed label or relationship-type names from the parsed AST.
type LabelNames<'a> = IdentHashSet<&'a SmallName>;

/// Pattern metadata for a variable bound as a node.
#[derive(Default)]
struct NodeBinding<'a> {
    /// Labels a node hint can be served through (asserted, or a
    /// disjunction arm).
    servable: LabelNames<'a>,
    /// Labels unconditionally asserted by the node pattern (conjunction
    /// only; disjunction arms are excluded because no single arm holds
    /// across an unrelated `WHERE OR`).
    asserted: LabelNames<'a>,
    /// The node pattern label expressions bound onto this variable, kept
    /// so conflict analysis can inspect pattern-level label disjunctions
    /// (`(n:A|B)`).
    label_exprs: Vec<&'a LabelExpr>,
}

/// Entity-specific pattern metadata for one bound variable.
enum EntityBinding<'a> {
    Node(NodeBinding<'a>),
    Relationship {
        /// Relationship types unconditionally asserted by the pattern.
        types: LabelNames<'a>,
    },
}

/// What the graph pattern asserts about one variable name.
struct VarBinding<'a> {
    entity: EntityBinding<'a>,
    /// The predicates the pattern element carries itself: its inline
    /// property map (`{p: v}`, an equality per entry) and its
    /// element-pattern `WHERE`.
    inline: Vec<(&'a SmallName, &'a Expr)>,
    element_where: Vec<&'a Expr>,
}

impl<'a> VarBinding<'a> {
    fn node() -> Self {
        Self {
            entity: EntityBinding::Node(NodeBinding::default()),
            inline: Vec::new(),
            element_where: Vec::new(),
        }
    }

    fn relationship() -> Self {
        Self {
            entity: EntityBinding::Relationship {
                types: LabelNames::default(),
            },
            inline: Vec::new(),
            element_where: Vec::new(),
        }
    }

    /// Ensure this binding is a node binding (replacing any earlier
    /// relationship binding of the same name) and return its mutable
    /// [`NodeBinding`].
    fn node_binding_mut(&mut self) -> &mut NodeBinding<'a> {
        if matches!(self.entity, EntityBinding::Relationship { .. }) {
            *self = Self::node();
        }
        match &mut self.entity {
            EntityBinding::Node(node) => node,
            EntityBinding::Relationship { .. } => {
                unreachable!("Relationship replaced with Node above")
            }
        }
    }

    fn record_predicates(
        &mut self,
        properties: &'a [(SmallName, Expr)],
        where_expr: Option<&'a Expr>,
    ) {
        self.inline.extend(properties.iter().map(|(k, v)| (k, v)));
        self.element_where.extend(where_expr);
    }

    /// Every `WHERE` expression in scope for this variable: its element-pattern
    /// `WHERE`s followed by any clause-level `WHERE`s.
    fn where_exprs<'b>(
        &'b self,
        clause_wheres: &'b [&'a Expr],
    ) -> impl Iterator<Item = &'a Expr> + 'b {
        self.element_where
            .iter()
            .copied()
            .chain(clause_wheres.iter().copied())
    }

    /// Whether the pattern itself or an in-scope `WHERE` serves the hint's
    /// label (node) or type (relationship).
    fn serves_label(
        &self,
        variable: &SmallName,
        label: &SmallName,
        clause_wheres: &[&'a Expr],
    ) -> bool {
        match &self.entity {
            EntityBinding::Node(node) => {
                node.servable.contains(label)
                    || self
                        .where_exprs(clause_wheres)
                        .any(|expr| where_has_label(expr, variable, label))
            }
            EntityBinding::Relationship { types } => types.contains(label),
        }
    }

    /// Whether every one of the hint's properties carries an index-servable
    /// predicate in the pattern's inline property map or an in-scope
    /// `WHERE` — a composite hint `(a, b)` needs both keys, each from any of
    /// those sources (live Neo4j 2026.11).
    fn serves_predicate(&self, hint: &IndexHint, clause_wheres: &[&'a Expr]) -> bool {
        let caps = capabilities(hint.kind);
        hint.properties.iter().all(|property| {
            self.inline
                .iter()
                .any(|(key, value)| *key == property && admissible(Operand::Scalar(value), caps))
                || self
                    .where_exprs(clause_wheres)
                    .any(|expr| where_has_index_predicate(expr, &hint.variable, property, caps))
        })
    }
}

/// The graph pattern's variable bindings, one record per name.
#[derive(Default)]
struct PatternBindings<'a> {
    vars: IdentHashMap<SmallName, VarBinding<'a>>,
}

impl<'a> PatternBindings<'a> {
    fn bind_paths(&mut self, patterns: &'a [Spanned<PatternPath>]) {
        for path in patterns {
            for element in &path.elements {
                self.bind(element);
            }
        }
    }

    /// Bind one pattern element's variables, recursing into a quantified
    /// group (the one element walk both the flat and the nested view use).
    fn bind(&mut self, element: &'a PatternElement) {
        match element {
            PatternElement::Node(node) => self.bind_node(
                node.variable.as_ref(),
                node.label_expr.as_deref(),
                node.properties.map_entries(),
                node.where_expr.as_ref(),
            ),
            PatternElement::Relationship(rel) => self.bind_relationship(
                rel.variable.as_ref(),
                rel.type_expr.as_deref(),
                rel.properties.map_entries(),
                rel.where_expr.as_ref(),
            ),
            PatternElement::Quantified(qpp) => {
                for inner in &qpp.elements {
                    self.bind(inner);
                }
            }
        }
    }

    /// Record one node element's assertions under its variable. A name bound
    /// as a node anywhere is a node binding (the type-conflict rule reports
    /// the mixed case; the hint only needs the label set), so a node binding
    /// replaces a relationship's type set.
    fn bind_node(
        &mut self,
        name: Option<&SmallName>,
        label_expr: Option<&'a LabelExpr>,
        properties: &'a [(SmallName, Expr)],
        where_expr: Option<&'a Expr>,
    ) {
        let Some(name) = name else { return };
        let var = self
            .vars
            .entry(name.clone())
            .or_insert_with(VarBinding::node);
        let node = var.node_binding_mut();
        if let Some(label_expr) = label_expr {
            collect_servable_labels(label_expr, &mut node.servable);
            collect_asserted_labels(label_expr, &mut node.asserted);
            node.label_exprs.push(label_expr);
        }
        var.record_predicates(properties, where_expr);
    }

    /// Record one relationship element's assertions under its variable. A
    /// later relationship adds nothing to a variable already bound as a node.
    fn bind_relationship(
        &mut self,
        name: Option<&SmallName>,
        type_expr: Option<&'a LabelExpr>,
        properties: &'a [(SmallName, Expr)],
        where_expr: Option<&'a Expr>,
    ) {
        let Some(name) = name else { return };
        let var = self
            .vars
            .entry(name.clone())
            .or_insert_with(VarBinding::relationship);
        if let EntityBinding::Relationship { types } = &mut var.entity {
            if let Some(type_expr) = type_expr {
                collect_asserted_labels(type_expr, types);
            }
            var.record_predicates(properties, where_expr);
        }
    }
}

/// What one label-expression collection counts: only the names the
/// expression *asserts* — a disjunction asserts none of its arms (any one
/// may hold) — or the names an index hint can be *served* through, where
/// a pattern label disjunction offers each arm (an index on an arm's
/// label serves that arm's rows, so `(n:Movie|Genre)` fulfils a hint on
/// `:Movie`, live Neo4j 2026.11). The one [`collect_labels`] match reads
/// this; the two named collectors below are its two entry points.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LabelMode {
    Asserted,
    Servable,
}

/// The label names a label expression asserts or serves, per `mode` — the
/// one match over the [`LabelExpr`] vocabulary both policies share (not
/// the canonical [`crate::ast::tree::walk_label_expr`], which visits
/// every node: these policies prune subtrees — under `Not` in both, a
/// disjunction's arms under `Asserted` — so the fold lives here).
fn collect_labels<'a>(expr: &'a LabelExpr, out: &mut LabelNames<'a>, mode: LabelMode) {
    match expr {
        LabelExpr::Label(name) => {
            out.insert(name);
        }
        LabelExpr::And(parts) => {
            for part in parts {
                collect_labels(part, out, mode);
            }
        }
        // A conjunction asserts each conjunct under both policies; a
        // disjunction offers each arm only when arms serve.
        LabelExpr::Or(parts) => {
            if mode == LabelMode::Servable {
                for part in parts {
                    collect_labels(part, out, mode);
                }
            }
        }
        LabelExpr::Not(_) | LabelExpr::Wildcard | LabelExpr::Dynamic(_) => {}
    }
}

/// The label names a label expression *asserts*: a conjunction asserts each
/// conjunct, a disjunction asserts none of them (any one may hold), and a
/// negated or dynamic label asserts nothing usable for a hint. Read by the
/// relationship-type collector and the WHERE label-predicate check; the
/// node pattern collector reads [`collect_servable_labels`], the arm-aware
/// form, instead.
fn collect_asserted_labels<'a>(expr: &'a LabelExpr, out: &mut LabelNames<'a>) {
    collect_labels(expr, out, LabelMode::Asserted);
}

/// The label names a node pattern's label expression can serve an index
/// hint on: every name [`collect_asserted_labels`] would take, plus every
/// name inside a disjunction arm — an index on one arm's label serves that
/// arm's rows. A negated, wildcard or dynamic label serves nothing,
/// wherever it sits.
fn collect_servable_labels<'a>(expr: &'a LabelExpr, out: &mut LabelNames<'a>) {
    collect_labels(expr, out, LabelMode::Servable);
}

/// Whether the WHERE expression asserts `<var>:<label>` (Neo4j accepts a hint
/// whose label is supplied by a label predicate rather than the pattern),
/// descending only through conjunctions and parentheses so a mention under
/// `OR`, `NOT`, or `XOR` does not count as asserting the label.
fn where_has_label(expr: &Expr, variable: &SmallName, label: &SmallName) -> bool {
    expr_contains(
        expr,
        |parent, _| descends_in_where(parent, WhereDescent::Asserted),
        |node| match &node.kind {
            ExprKind::HasLabel(has_label) => {
                if has_label.negated
                    || !matches!(&has_label.expr.kind, ExprKind::Variable(name) if name == variable)
                {
                    return false;
                }
                let mut labels = IdentHashSet::default();
                collect_asserted_labels(&has_label.label_expr, &mut labels);
                labels.contains(label)
            }
            _ => false,
        },
        SubqueryDescent::Opaque,
    )
}

/// Whether a call is `id()` / `elementId()`, which cannot feed an index seek.
fn is_id_call(e: &Expr) -> bool {
    call_named(e, &["id", "elementid"]).is_some()
}

/// What an index of one [`IndexHintKind`] can serve: the single capability
/// table governing RANGE-served predicates (`IS NOT NULL` and chronological
/// comparisons), spatial seeks (`point.withinBBox` and bounded
/// `point.distance`), and string-only restriction.
#[derive(Clone, Copy)]
struct HintCapabilities {
    range_seek: bool,
    point_seek: bool,
    only_strings: bool,
}

fn capabilities(kind: IndexHintKind) -> HintCapabilities {
    match kind {
        IndexHintKind::Index | IndexHintKind::IndexSeek => HintCapabilities {
            range_seek: true,
            point_seek: true,
            only_strings: false,
        },
        IndexHintKind::RangeIndex => HintCapabilities {
            range_seek: true,
            point_seek: false,
            only_strings: false,
        },
        IndexHintKind::TextIndex => HintCapabilities {
            range_seek: false,
            point_seek: false,
            only_strings: true,
        },
        IndexHintKind::PointIndex => HintCapabilities {
            range_seek: false,
            point_seek: true,
            only_strings: false,
        },
    }
}

/// The operand role an index-predicate value occupies: a single value
/// (comparison RHS, inline map value, distance bound) or an `IN` list.
#[derive(Clone, Copy)]
enum Operand<'a> {
    Scalar(&'a Expr),
    List(&'a Expr),
}

/// Whether an operand can feed the hinted index's seek: never an `id()` /
/// `elementId()` call, and for a string-only (`TEXT`) hint never a value (or
/// `IN` list holding an element) statically known not to be a `STRING`.
fn admissible(operand: Operand<'_>, caps: HintCapabilities) -> bool {
    let (expr, known_non_string) = match operand {
        Operand::Scalar(e) => (e, is_known_non_string(e)),
        Operand::List(e) => (e, list_holds_known_non_string(e)),
    };
    !is_id_call(expr) && (!caps.only_strings || !known_non_string)
}

/// Whether a two-sided scalar comparison pairs the hinted property with an
/// admissible scalar operand in either operand order.
fn direct_scalar_seek(
    left: &Expr,
    right: &Expr,
    caps: HintCapabilities,
    target: &impl Fn(&Expr) -> bool,
) -> bool {
    (target(left) && admissible(Operand::Scalar(right), caps))
        || (target(right) && admissible(Operand::Scalar(left), caps))
}

/// Whether the WHERE clause contains a compatible index predicate on the
/// hinted `<variable>.<property>` an index of `caps` can serve.
fn where_has_index_predicate(
    expr: &Expr,
    variable: &SmallName,
    property: &SmallName,
    caps: HintCapabilities,
) -> bool {
    let target =
        |e: &Expr| var_property(e).is_some_and(|(var, prop)| var == variable && prop == property);
    // Only the top-level boolean structure is searched (see
    // `descends_in_where`); subquery bodies stay opaque: an
    // index predicate lives in this clause's own WHERE.
    expr_contains(
        expr,
        |parent, _| descends_in_where(parent, WhereDescent::Servable),
        |node| match &node.kind {
            ExprKind::Comparison(cmp) => comparison_serves_index(cmp, caps, &target),
            ExprKind::ChronologicalCompare(cc) => {
                caps.range_seek && direct_scalar_seek(&cc.left, &cc.right, caps, &target)
            }
            ExprKind::In(in_expr) => {
                target(&in_expr.expr) && admissible(Operand::List(&in_expr.list), caps)
            }
            ExprKind::StringMatch(m) => target(&m.left),
            // A RANGE index serves `IS NOT NULL` (live 2026.10.1); a TEXT
            // or POINT index hint does not, and `IS NULL` / `NOT x IS NULL`
            // stay unfulfillable under every kind.
            ExprKind::IsNull(n) => n.negated && caps.range_seek && target(&n.expr),
            // A bounding-box predicate over the hinted property is a
            // point index seek; its corners may be any expression, and its
            // arity (3) matches the executor's spatial seek recognizer.
            ExprKind::FunctionCall(_) => {
                caps.point_seek
                    && matches!(
                        call_named(node, &["point.withinbbox"]),
                        Some([prop, _, _]) if target(prop)
                    )
            }
            _ => false,
        },
        SubqueryDescent::Opaque,
    )
}

/// Whether a comparison serves an index hint: `=`/`<`/`<=`/`>`/`>=` over the
/// hinted property and an admissible value (in either operand order), or —
/// when the hint supports spatial seeks — a bounded `point.distance` radius
/// check (`point.distance(n.p, origin) < d` / `<= d`, or mirrored `d > …` /
/// `d >= …`).
fn comparison_serves_index(
    cmp: &ComparisonExpr,
    caps: HintCapabilities,
    target: &impl Fn(&Expr) -> bool,
) -> bool {
    let distance_sides = match cmp.op {
        "=" => None,
        "<" | "<=" => Some((&cmp.left, &cmp.right)),
        ">" | ">=" => Some((&cmp.right, &cmp.left)),
        _ => return false,
    };
    direct_scalar_seek(&cmp.left, &cmp.right, caps, target)
        || (caps.point_seek
            && distance_sides.is_some_and(|(call_side, bound_side)| {
                admissible(Operand::Scalar(bound_side), caps)
                    && matches!(
                        call_named(call_side, &["point.distance"]),
                        Some([a, b]) if target(a) || target(b)
                    )
            }))
}

/// How far a `WHERE` search descends through the top-level boolean spine:
/// `Asserted` follows only `AND` and parentheses — a label mention under
/// `OR`, `NOT`, or `XOR` asserts nothing (the boolean-expression twin of
/// [`LabelMode::Asserted`]). `Servable` follows `AND`, `OR`, `NOT`, and
/// parentheses, stopping only at `XOR` and non-boolean wrappers (an index
/// predicate inside `OR` or `NOT` still serves a hint, live Neo4j 2026.11).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WhereDescent {
    Asserted,
    Servable,
}

fn descends_in_where(parent: &Expr, mode: WhereDescent) -> bool {
    let op = match &parent.kind {
        ExprKind::Paren(_) => return true,
        ExprKind::Binary(binary) => binary.op,
        ExprKind::Unary(unary) => unary.op,
        _ => return false,
    };
    match mode {
        WhereDescent::Asserted => op == "AND",
        // The XOR carve-out is this rule's own, not the AST vocabulary's:
        // an exclusive-or's operand is never asserted on its own, so a hint
        // under it is unfulfillable however the operands read.
        WhereDescent::Servable => is_boolean_operator(op) && op != "XOR",
    }
}

/// Whether `value` is statically known not to be a STRING: its static type
/// (a literal, or the plan-cache placeholder standing for one, ADR-0503) is
/// decided and is not `STRING`. A value of undecided type (a caller's
/// parameter, a variable, a property, a function result) may be a string at
/// run time, so a TEXT index hint over it stays fulfillable.
fn is_known_non_string(value: &Expr) -> bool {
    static_type_outside(value, &[LiteralValueKind::String]).is_some()
}

/// Whether an `IN` list holds an element statically known not to be a
/// STRING — a list literal or the plan-cache placeholder standing for one,
/// read through the shared list-element derivation; any other list spelling
/// is undecided.
fn list_holds_known_non_string(list: &Expr) -> bool {
    static_list_element_kinds(list).is_some_and(|kinds| {
        kinds
            .into_iter()
            .any(|kind| outside(kind, &[LiteralValueKind::String]).is_some())
    })
}
