//! OpenCypher AST (ADR-0007): the statement and clause model, with the pure
//! `Expr`-shape recognizers beside it. The expression model itself
//! ([`Expr`] and its two carried types) lives in [`expr`], the pattern
//! model ([`PathPattern`] and its element vocabulary) in [`pattern`],
//! the relationship quantification state machine ([`RelQuantification`])
//! in [`quantification`], the label and type expression vocabulary
//! ([`LabelExpr`] and kin) in [`label_expr`], the shared body-descent
//! classification fold ([`ConcludingVerdict`] and its two entries) in
//! [`body_descent`], and all five are re-exported here, so the public
//! path stays `ast::*`.

use relate_names::{FunctionName, PropKeyId, SmallName, Token};

use crate::search::SearchSpec;

mod body_descent;
#[cfg(any(test, feature = "test-hooks"))]
#[doc(hidden)]
pub mod body_descent_fixtures;
#[cfg(test)]
mod body_descent_tests;
mod call;
mod clause;
mod expr;
mod label_expr;
#[cfg(test)]
mod label_expr_fixtures;
mod pattern;
mod quantification;
#[cfg(test)]
mod quantification_test;
mod type_admit;
pub use body_descent::*;
pub use call::*;
pub use clause::*;
pub use expr::*;
pub use label_expr::*;
pub use pattern::*;
pub use quantification::*;
pub use type_admit::*;

/// One `<value initializer>` (`<binding variable> = <value expression>`) inside
/// a GQL `VALUE` definition.
#[derive(Debug, Clone, PartialEq)]
pub struct ValueBinding {
    pub name: SmallName,
    pub expr: Expr,
}

/// One `VALUE <binding> = <expr> [, <binding> = <expr> ...]` definition clause.
#[derive(Debug, Clone, PartialEq)]
pub struct ValueClause {
    pub bindings: Vec<ValueBinding>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Query {
    pub value_defs: Vec<ValueClause>,
    pub parts: Vec<SingleQuery>,
    /// `union_all[i]` applies between `parts[i]` and `parts[i+1]`.
    pub union_all: Vec<bool>,
    /// CIP-213 sequential statement composition.
    pub next: Option<Box<Query>>,
    /// The authored spellings of this statement's alias-resolved function
    /// calls, one entry per call site, in statement-walk order. The
    /// lowering rewrites each such call's name to the alias table's
    /// display spelling, erasing the authored text from the clauses; this
    /// list is where the boundary records it, because the statement-scoped
    /// query notifications' deprecation lookup reads the authored
    /// spelling against the function registry. The lowering fills it only
    /// on a top-level statement — a nested body's occurrences are
    /// recorded on the statement that contains it, so every nested
    /// `Query` (a `CALL { … }` body, a `WHEN` branch, an expression
    /// subquery, a `NEXT` stage) carries an empty list.
    pub authored_alias_calls: Vec<FunctionName>,
}

impl Query {
    /// Every stage of this query's `NEXT` chain, this query first — the
    /// one stage cursor the chain walks ride: [`Self::final_stage`] here
    /// and the clause-tree walk's per-stage descent (`walk_query_at`), so
    /// neither re-spells the `while let Some(next)` loop by hand. UNION
    /// arms are `parts` *inside* one `Query`, so the chain walk needs no
    /// union guard.
    pub fn stages(&self) -> impl Iterator<Item = &Query> {
        std::iter::successors(Some(self), |stage| stage.next.as_deref())
    }

    /// The end of this query's `NEXT` chain — its true terminal stage
    /// (CIP-213), not its own first stage. UNION arms are `parts` *inside*
    /// one `Query`, so the chain walk needs no union guard. The one
    /// IR-level spelling of the cursor the planner's projection checks and
    /// the executor's stage handling mirror.
    pub fn final_stage(&self) -> &Query {
        let mut stage = self;
        while let Some(next) = stage.next.as_deref() {
            stage = next;
        }
        stage
    }

    /// Whether this query is one flat part with no `NEXT` stage and no `VALUE`
    /// definitions — no UNION arms, no stage chain, no scope-constant prelude.
    /// The one IR spelling of the fact, read by the subquery fast paths that
    /// need a single clause list (the import-invariant shared execution, the
    /// `IN TRANSACTIONS` batch pass, ADR-0669), so none re-spells the conjuncts.
    pub fn is_single_flat_part(&self) -> bool {
        self.value_defs.is_empty()
            && self.next.is_none()
            && self.parts.len() == 1
            && self.parts[0].value_defs.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SingleQuery {
    pub value_defs: Vec<ValueClause>,
    pub clauses: Vec<Clause>,
}

impl SingleQuery {
    /// The clause a CALL subquery body opens with, when it is an
    /// *importing WITH*: the first non-`USE` clause, and only if it is an
    /// explicit `WITH` (`LET`/`FILTER` desugar to `With` but are ordinary
    /// projections, never importing WITHs). One derivation for both the
    /// planner's 42I28 rule and the notification layer's import-set
    /// analysis; the typed payload saves every caller re-discriminating the
    /// clause variant.
    pub fn leading_importing_with(&self) -> Option<LeadingWith<'_>> {
        let clause = self
            .clauses
            .iter()
            .find(|clause| !matches!(clause, Clause::Use { .. }))?;
        let Clause::With {
            distinct,
            items,
            order,
            skip,
            limit,
            where_clause,
            origin: WithOrigin::Explicit,
            ..
        } = clause
        else {
            return None;
        };
        Some(LeadingWith {
            distinct: *distinct,
            items,
            order,
            skip: skip.as_ref(),
            limit: limit.as_ref(),
            where_clause: where_clause.as_ref(),
        })
    }

    /// The names this part's importing WITH pulls in from `outer` — the
    /// plain-`WITH` half of [`LeadingWith::imports`], `BTreeSet::new` when
    /// the part has none. One import policy ([`LeadingWith::imports`]), one
    /// spelling of "this part has an importing WITH at all".
    pub fn leading_imports(
        &self,
        outer: &std::collections::BTreeSet<String>,
    ) -> std::collections::BTreeSet<String> {
        self.leading_importing_with()
            .map_or_else(Default::default, |with| with.imports(outer))
    }
}

/// Append `name` to `dst` if it is not already present, preserving
/// first-seen order — the one spelling of order-preserving name dedup,
/// shared by the IR's naked-import collector, the executor's star-column
/// and pre-call scope collectors, and the planner's name folds.
pub fn push_unique<T: PartialEq>(dst: &mut Vec<T>, name: T) {
    if !dst.contains(&name) {
        dst.push(name);
    }
}

/// The ordered, deduplicated names that naked `CALL { … }` arms pull in
/// from `visible` through their leading importing `WITH` clauses — the
/// union-over-arms spelling over [`SingleQuery::leading_imports`], the
/// one per-arm import policy. Read by both consumers of the fact: the
/// executor's naked-body seed row and the planner's export fold
/// ([`CallScope::body_incoming_names`]), so a naked body's derived scope
/// is the same names at both layers by construction.
pub fn naked_leading_import_names<'q>(
    parts: impl IntoIterator<Item = &'q SingleQuery>,
    visible: &[String],
) -> Vec<String> {
    let outer: std::collections::BTreeSet<String> = visible.iter().cloned().collect();
    let mut imported = Vec::new();
    for name in parts
        .into_iter()
        .flat_map(|part| part.leading_imports(&outer))
    {
        push_unique(&mut imported, name);
    }
    imported
}

impl<'a> LeadingWith<'a> {
    /// Visit each explicit imported variable name in item order and report
    /// whether this importing `WITH` also carries a `*` wildcard — the one
    /// home for the import policy shared by [`Self::imports`] and the
    /// executor's naked-`CALL` seed builder.
    pub fn visit_imports(&self, mut on_name: impl FnMut(&'a SmallName)) -> bool {
        let mut has_star = false;
        for item in self.items {
            if matches!(item.expr, Expr::Star) {
                has_star = true;
            } else if let Some(name) = item.imported_name() {
                on_name(name);
            }
        }
        has_star
    }

    /// The names this importing `WITH` pulls in from `outer` — the one home
    /// for the import policy: a bare or identity-aliased variable imports
    /// itself ([`Projection::imported_name`]), a `*` imports the whole outer
    /// scope, and anything else (the renaming-alias and expression forms
    /// 42I28 rejects) imports nothing. A consumer already holding the payload
    /// ([`SingleQuery::leading_importing_with`]) reads the names off it
    /// instead of classifying the clause twice.
    pub fn imports(
        &self,
        outer: &std::collections::BTreeSet<String>,
    ) -> std::collections::BTreeSet<String> {
        use std::collections::BTreeSet;
        let mut imports = BTreeSet::new();
        // Map-bridge: the import sets stay String-keyed because their consumer,
        // the notification layer's import-set analysis
        // (`statement_notifications/shape.rs`), is a String scope-domain sink;
        // the typed sink switch is tracked as LABS-936.
        if self.visit_imports(|name| {
            imports.insert(name.to_string());
        }) {
            imports.extend(outer.iter().cloned());
        }
        imports
    }
}

/// The typed payload of [`SingleQuery::leading_importing_with`]: the
/// importing WITH's fields, borrowed from the clause.
pub struct LeadingWith<'a> {
    pub distinct: bool,
    pub items: &'a [Projection],
    pub order: &'a [OrderItem],
    pub skip: Option<&'a Expr>,
    pub limit: Option<&'a Expr>,
    pub where_clause: Option<&'a Expr>,
}

/// A `CALL … YIELD` tail: no `YIELD` at all, `YIELD *`, or an explicit
/// list of (procedure output name, optional alias) pairs. The typed shape
/// replaces the old `"*"`-string sentinel, so a real column named `*`
/// cannot be confused with the wildcard.
#[derive(Debug, Clone, PartialEq)]
pub enum YieldItems {
    /// No `YIELD` clause: the procedure's default yields apply.
    Default,
    /// `YIELD *`: every output the procedure declares.
    Star,
    /// An explicit `YIELD a [AS x], b ...` list, in source order.
    Named(Vec<(SmallName, Option<SmallName>)>),
}

impl YieldItems {
    /// The explicit items, or an empty slice for `Default`/`Star`.
    pub fn items(&self) -> &[(SmallName, Option<SmallName>)] {
        match self {
            YieldItems::Named(items) => items,
            YieldItems::Default | YieldItems::Star => &[],
        }
    }

    /// Raw output names of an explicit list, in order (empty otherwise).
    pub fn names(&self) -> impl Iterator<Item = &SmallName> {
        self.items().iter().map(|(name, _)| name)
    }

    /// Each explicit item's raw name and effective (alias-else-name) name.
    pub fn effective_pairs(&self) -> impl Iterator<Item = (&SmallName, &SmallName)> {
        self.items()
            .iter()
            .map(|(name, alias)| (name, alias.as_ref().unwrap_or(name)))
    }

    /// Effective (post-alias) output names of an explicit list.
    pub fn effective_names(&self) -> impl Iterator<Item = &SmallName> {
        self.effective_pairs().map(|(_, effective)| effective)
    }

    /// Whether any `YIELD` tail was written (`Star` or `Named`).
    pub fn has_yield(&self) -> bool {
        !matches!(self, YieldItems::Default)
    }

    /// The yield tail resolved against a procedure's `default` output
    /// columns: `YIELD *` takes every default (the same as no `YIELD`),
    /// an explicit list is itself. The one classification for callers that
    /// need the resolved pairs — never a boolean collapsed to `items()`
    /// (Star's items are empty by definition).
    pub fn resolved_pairs(&self, defaults: &[&str]) -> Vec<(String, Option<String>)> {
        // Map-bridge: the executor's procedure-call column handling stays
        // String-keyed (catalog-facing output columns), so both arms render
        // text here — the one feed the stage-2 scope-map change (ADR-0509)
        // does not touch.
        match self {
            YieldItems::Named(items) => items
                .iter()
                .map(|(name, alias)| {
                    (
                        name.to_string(),
                        // allocation-free read of the optional alias
                        alias.as_ref().map(SmallName::to_string),
                    )
                })
                .collect(),
            YieldItems::Star | YieldItems::Default => defaults
                .iter()
                .map(|column| (column.to_string(), None))
                .collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Projection {
    pub expr: Expr,
    pub alias: Option<SmallName>,
    /// Verbatim source text of the unaliased projection expression, as
    /// captured by the parser. Used by [`Projection::output_name`] as the
    /// column name for expression shapes without a dedicated label
    /// (`count{()}`, list/map literals, `CASE`, etc.). Synthetic
    /// projections built after parsing leave this `None`.
    pub source_text: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WithOrigin {
    #[default]
    Explicit,
    Let,
    Filter,
    /// The horizon a standalone `<order by and page statement>` lowers to:
    /// a `WITH *` carrying the clause's `ORDER BY`/`SKIP`/`LIMIT`.
    ///
    /// Distinct from [`WithOrigin::Explicit`] because the two are not the
    /// same clause to a reader of the plan — a body opening with a page
    /// statement imports nothing *by name*, while a user-written `WITH *`
    /// does pull the enclosing scope in. Live keeps them apart
    /// (`CALL { ORDER BY 1 RETURN 1 AS x }` is accepted, with the
    /// scopeless-subquery deprecation; `CALL { WITH * ORDER BY 1 RETURN 1
    /// AS x }` is the importing-`WITH` rejection), and this origin is what
    /// lets the rules see that difference after lowering.
    Page,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OrderItem {
    pub expr: Expr,
    pub ascending: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SetItem {
    /// `SET n.k = v` / `SET n[expr] = v` -- one property assignment; the
    /// target is always a property access (`Expr::Property` /
    /// `Expr::DynamicProperty`).
    Property { target: Expr, value: Expr },
    /// `SET n = <map>` -- full property replacement; the target is always
    /// a bare variable. The front mints this where the parser already
    /// keeps the fact (`SetItem.property` is `None`), so no consumer
    /// re-derives the split by sniffing the target expression's shape.
    ReplaceAll { target: Expr, value: Expr },
    /// `SET n += <map>` -- merge the map into the target's existing
    /// properties; the target is always a bare variable (the parser only
    /// sets `merge` on the bare-variable form).
    MergeMap { target: Expr, value: Expr },
    Labels {
        target: Expr,
        labels: Vec<LabelExpr>,
    },
    LabelsFunction {
        target: Expr,
        value: Expr,
        op: LabelsFunctionOp,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LabelsFunctionOp {
    Overwrite,
    Extend,
    Remove,
}

#[derive(Debug, Clone, PartialEq)]
pub enum RemoveItem {
    Property {
        target: Expr,
    },
    Labels {
        target: Expr,
        labels: Vec<LabelExpr>,
    },
}

/// The `<var>.<key>` property access shape: the variable's and the
/// property key's borrowed names, or `None` for any other expression.
/// The seek/fold/vector operand recognizers derive from here.
pub fn var_prop(expr: &Expr) -> Option<(&SmallName, &SmallName)> {
    let Expr::Property { expr, key, .. } = expr else {
        return None;
    };
    let Expr::Variable(v) = expr.as_ref() else {
        return None;
    };
    Some((v, key))
}

/// [`var_prop`] with the key's plan-resolved token beside the borrowed
/// names: the one recognizer of a token-carrying `<var>.<key>`; the owned
/// [`var_prop_named`] and the planner's order module derive from it.
pub fn var_prop_token(expr: &Expr) -> Option<(&SmallName, &SmallName, Token<PropKeyId>)> {
    let Expr::Property { key_id, .. } = expr else {
        return None;
    };
    var_prop(expr).map(|(var, key)| (var, key, *key_id))
}

/// [`var_prop`] with the key as the shared [`relate_names::NamedToken`]:
/// the written name beside its plan-resolved token, for the executor reads
/// that skip the by-name interner lookup.
pub fn var_prop_named(expr: &Expr) -> Option<(&SmallName, relate_names::NamedToken<PropKeyId>)> {
    var_prop_token(expr).map(|(var, key, token)| (var, (key.clone(), token)))
}

/// The owned spelling of the `<var>.<key>` pair (filters and plan
/// items own their strings). A cross-crate contract, not a local
/// convenience: the planner passes it as the recognizer fn to
/// `orient_side` and the executor's `unwind` builds owned plan items
/// from it, so the public owned spelling stays named rather than
/// mapped inline at each call site.
pub fn var_prop_owned(expr: &Expr) -> Option<(String, String)> {
    // Map-bridge: plan items and filters own their strings (the planner's
    // plan structures stay String-keyed until their own SmallName stage);
    // the text render happens once, here, not per lookup.
    var_prop(expr).map(|(var, key)| (var.to_string(), key.to_string()))
}

/// The four Cypher 25 chronological comparison operators, the one
/// vocabulary shared by the lowering and the executor's evaluation.
/// Chronological comparison operator — the parser's [`relate_parser::ChronologicalOp`]
/// re-exported as the single IR vocabulary so lowering and text rendering never
/// mirror a second enum.
pub use relate_parser::ChronologicalOp as ChronoOp;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    Not,
    Plus,
    Minus,
    IsNull,
    IsNotNull,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryOp {
    Or,
    Xor,
    And,
    Eq,
    Neq,
    Lt,
    Gt,
    Lte,
    Gte,
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Pow,
    Concat,
    In,
    StartsWith,
    EndsWith,
    Contains,
    Regex,
}

/// The comparison-operator vocabulary every predicate consumer shares —
/// aggregate folds, the batch scan-filter chain, the contracted kernel
/// programs, the scan-predicate specialization, and the flat node-predicate
/// bytecode evaluator — one table, every consumer, never a second list.
pub fn is_pred_op(op: BinaryOp) -> bool {
    matches!(
        op,
        BinaryOp::Eq
            | BinaryOp::Neq
            | BinaryOp::Lt
            | BinaryOp::Gt
            | BinaryOp::Lte
            | BinaryOp::Gte
            | BinaryOp::In
            | BinaryOp::StartsWith
            | BinaryOp::EndsWith
            | BinaryOp::Contains
            | BinaryOp::Regex
    )
}

/// What a pass-through projection item carries ([`Projection::pass_through`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PassThrough<'a> {
    /// `*`: the whole scope.
    Star,
    /// A variable kept under its own name.
    Variable(&'a SmallName),
}

impl Projection {
    /// Column name of this projection item.
    ///
    /// Resolution order (matches Neo4j):
    /// 1. explicit `AS alias`
    /// 2. [`canonical_name`] — `*`, a bare variable (`RETURN n` → `n`), or
    ///    a map projection on a variable (`RETURN n {.name}` → `n`; the map
    ///    is a view of that variable, and a CALL subquery exports it under
    ///    the variable's name), the shapes Neo4j names regardless of source
    ///    formatting
    /// 3. the verbatim source text captured by the parser — a property
    ///    access (`RETURN n.name` → `n.name`) and every other expression
    ///    shape (`RETURN 1+2` → `1+2`, `RETURN count{()}` → `count{()}`)
    ///    without a parser-synthesized name
    /// 4. `column_<idx>` for synthetic post-parse projections that have
    ///    no `source_text`
    pub fn output_name(&self, idx: usize) -> String {
        if let Some(a) = &self.alias {
            // Rendering (a user-visible column name), not a lookup: the
            // text arms resolve through Display (ADR-0509 §2).
            return a.to_string();
        }
        if let Some(name) = canonical_name(&self.expr) {
            return name;
        }
        if let Some(src) = &self.source_text {
            return src.clone();
        }
        format!("column_{idx}")
    }

    /// How the item passes its scope entry through unchanged, or `None`
    /// when it computes, renames or aliases something: `*`, or a bare
    /// variable kept under its own name (no alias, or an alias equal to
    /// the variable).
    pub fn pass_through(&self) -> Option<PassThrough<'_>> {
        match (&self.expr, &self.alias) {
            (Expr::Star, None) => Some(PassThrough::Star),
            (Expr::Variable(name), None) => Some(PassThrough::Variable(name)),
            (Expr::Variable(name), Some(alias)) if name == alias => {
                Some(PassThrough::Variable(name))
            }
            _ => None,
        }
    }

    /// The output column name this item shadows, or `None` when it passes
    /// incoming bindings through unchanged ([`Self::pass_through`]: `*`, a
    /// bare variable `n`, or `n AS n`).
    ///
    /// The one home for the pass-through/shadowing policy: both the planner
    /// (`scan_order`) and the executor (`scope::names`) delegate here.
    pub fn shadowed_name(&self, idx: usize) -> Option<String> {
        self.pass_through().is_none().then(|| self.output_name(idx))
    }

    /// The name this item imports from the enclosing scope, when it is a
    /// legal *importing-WITH* item: a bare variable reference (`a`) or an
    /// identity-aliased variable reference (`a AS a`) — the variable arm of
    /// [`Self::pass_through`]. `None` for a renaming alias (`a AS b`) or a
    /// non-variable expression (`a + 1 AS a`) — shapes 42I28 rejects, never
    /// an import under a silently different name. The one home for that
    /// policy: the planner's 42I28 classifier, the executor's naked CALL
    /// seed builder, and the notification layer's import-set analysis all
    /// read it.
    pub fn imported_name(&self) -> Option<&SmallName> {
        match self.pass_through() {
            Some(PassThrough::Variable(name)) => Some(name),
            Some(PassThrough::Star) | None => None,
        }
    }
}

/// The canonical names Neo4j spells identically regardless of source
/// formatting: a bare variable (`n`, and a parenthesized one — `(n)`
/// names its column `n`), `*`, and a map projection on a variable
/// (`n {.name, .age}` → `n`, parenthesized included). `None` for any
/// other expression shape — a property access included: Neo4j (2026.10,
/// probed live) names `n.name`, `n . name`, `n.` + backtick + `name` +
/// backtick and `(n.name)` each by its verbatim source text, so every
/// property spelling beyond the plain one is its own column name, and
/// the verbatim `source_text` fallback owns it.
///
/// Doubles as the alias-gate vocabulary: an unaliased projection item
/// whose expression is named here carries its own column name, so the
/// planner's `WITH` and conditional-`RETURN` alias rules test it instead
/// of re-spelling the shape list — an unaliased `WITH n {.*}` passes
/// exactly like `WITH n` (Neo4j 2026.10 live-confirmed, REL8-1866). The
/// parser-AST twin of this vocabulary is relate-front's
/// `implicit_name` (the front's alias gates read that one); the drift
/// test beside it in relate-front lowers the canonical shapes and pins
/// the two spellings' agreement, so a shape admitted in one but not
/// the other fails a test instead of silently splitting WITH acceptance
/// from planner naming.
pub fn canonical_name(expr: &Expr) -> Option<String> {
    // Rendering (a user-visible column name): the text arms resolve
    // through Display (ADR-0509 §2), once per name, not per lookup.
    match expr {
        Expr::Star => Some("*".into()),
        Expr::Variable(v) => Some(v.to_string()),
        Expr::MapProjection { expr, .. } => match expr.as_ref() {
            Expr::Variable(v) => Some(v.to_string()),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vector_metric_names_round_trip_through_from_name() {
        // `ALL` is the one table `from_name` parses and `name` renders, so
        // this fails when a variant is added to one side only.
        for (keyword, metric) in VectorMetric::ALL {
            assert_eq!(metric.name(), keyword);
            assert_eq!(VectorMetric::from_name(keyword), Some(metric));
        }
        let names: std::collections::BTreeSet<_> = VectorMetric::ALL
            .iter()
            .map(|(keyword, _)| *keyword)
            .collect();
        assert_eq!(names.len(), VectorMetric::ALL.len(), "names are unique");
        // Parsing is case-insensitive; an unknown identifier is not a metric.
        assert_eq!(
            VectorMetric::from_name("euclidean_squared"),
            Some(VectorMetric::EuclideanSquared)
        );
        assert_eq!(VectorMetric::from_name("not-a-metric"), None);
    }

    fn path(variable: Option<&str>, subpath_variable: Option<&str>) -> PathPattern {
        PathPattern {
            variable: variable.map(SmallName::from_name),
            subpath_variable: subpath_variable.map(SmallName::from_name),
            length_variable: None,
            elements: vec![],
            nodes: vec![],
            rels: vec![],
            where_clause: None,
            mode: None,
            selector: None,
            is_shortest_path_function: false,
        }
    }

    #[test]
    fn path_names_lists_outer_then_subpath_variable() {
        let both = path(Some("p"), Some("q"));
        assert_eq!(
            both.path_names()
                .map(SmallName::to_string)
                .collect::<Vec<_>>(),
            ["p", "q"]
        );
        assert!(both.has_path_name());

        let subpath_only = path(None, Some("q"));
        assert_eq!(
            subpath_only
                .path_names()
                .map(SmallName::to_string)
                .collect::<Vec<_>>(),
            ["q"]
        );
        assert!(subpath_only.has_path_name());

        let outer_only = path(Some("p"), None);
        assert_eq!(
            outer_only
                .path_names()
                .map(SmallName::to_string)
                .collect::<Vec<_>>(),
            ["p"]
        );
        assert!(outer_only.has_path_name());

        let unnamed = path(None, None);
        assert!(unnamed.path_names().next().is_none());
        assert!(!unnamed.has_path_name());
    }

    #[test]
    fn projection_shadowed_name_matches_pass_through_policy() {
        let proj = |expr: Expr, alias: Option<&str>| Projection {
            expr,
            alias: alias.map(SmallName::from_name),
            source_text: None,
        };
        assert_eq!(proj(Expr::Star, None).shadowed_name(0), None);
        assert_eq!(
            proj(Expr::Variable(SmallName::from_name("n")), None).shadowed_name(0),
            None
        );
        assert_eq!(
            proj(Expr::Variable(SmallName::from_name("n")), Some("n")).shadowed_name(0),
            None
        );
        assert_eq!(
            proj(Expr::Variable(SmallName::from_name("m")), Some("n")).shadowed_name(0),
            Some("n".to_string())
        );
        assert_eq!(
            proj(
                Expr::MapProjection {
                    expr: Box::new(Expr::Variable(SmallName::from_name("n"))),
                    items: vec![],
                },
                None
            )
            .shadowed_name(0),
            Some("n".to_string())
        );
        assert_eq!(
            proj(Expr::Int(1), Some("n")).shadowed_name(0),
            Some("n".to_string())
        );
        assert_eq!(
            proj(Expr::Int(1), None).shadowed_name(2),
            Some("column_2".to_string())
        );
    }

    #[test]
    fn projection_imported_name_accepts_bare_and_identity_alias() {
        let proj = |expr: Expr, alias: Option<&str>| Projection {
            expr,
            alias: alias.map(SmallName::from_name),
            source_text: None,
        };
        let n = SmallName::from_name("n");
        assert_eq!(
            proj(Expr::Variable(n.clone()), None).imported_name(),
            Some(&n)
        );
        assert_eq!(
            proj(Expr::Variable(n.clone()), Some("n")).imported_name(),
            Some(&n)
        );
        assert_eq!(
            proj(Expr::Variable(n.clone()), Some("m")).imported_name(),
            None
        );
        assert_eq!(proj(Expr::Star, None).imported_name(), None);
        assert_eq!(proj(Expr::Int(1), Some("n")).imported_name(), None);
    }
}
