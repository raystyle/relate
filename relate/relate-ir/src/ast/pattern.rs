//! The pattern model: [`PathPattern`] and the element vocabulary it is
//! built from ([`NodePattern`], [`RelPattern`],
//! [`QuantifiedPathPattern`], [`PatternElement`]) and the match/path
//! modes and selectors; the label expression vocabulary
//! ([`LabelExpr`]) lives in [`super::label_expr`] and the type
//! expressions ([`TypeExpr`]) in [`super::expr`], beside the `Expr`
//! variants that carry them. Split from [`super`] so the
//! statement/clause vocabulary and the pattern vocabulary stay one
//! concern per file; [`super`] re-exports every item, so the public
//! path is unchanged (`ast::call` and `ast::expr` set the same
//! precedent).

use relate_names::{LabelId, NamedToken, PropKeyId, RelTypeId, SmallName};

use super::label_expr::{DisjunctionArms, LabelExpr};
use super::quantification::RelQuantification;
use super::Expr;

/// The entry of `name` in a [`NamedToken`] list (a pattern's labels, types
/// or `prop_keys`); a name the list does not spell reads by name
/// (`Token::Unresolved`).
pub fn named_token<K: Clone>(list: &[NamedToken<K>], name: &str) -> NamedToken<K> {
    list.iter()
        .find(|(known, _)| *known == name)
        .cloned()
        .unwrap_or_else(|| relate_names::unresolved(SmallName::from_name(name)))
}

/// The token of the pattern-map key `name` from a pattern's `prop_keys`
/// ([`named_token`] over that list).
pub fn pattern_prop_key(keys: &[NamedToken<PropKeyId>], name: &str) -> NamedToken<PropKeyId> {
    named_token(keys, name)
}

/// `first` followed by the entries of `second` it does not already hold.
fn union_missing<T: PartialEq + Clone>(first: &[T], second: &[T]) -> Vec<T> {
    let mut out = first.to_vec();
    for item in second {
        if !out.contains(item) {
            out.push(item.clone());
        }
    }
    out
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PathPattern {
    /// Named path: `MATCH p = (a)-[]->(b)`.
    pub variable: Option<SmallName>,
    /// A second name bound to the same path value when the path's whole body
    /// is a named parenthesized group (`MATCH p = ANY SHORTEST
    /// (q = (a)-[]->(b))`). The executor binds it beside [`Self::variable`].
    pub subpath_variable: Option<SmallName>,
    /// Synthetic integer variable bound to the path's traversed hop count when
    /// the planner proves only `length(p)` / `size(relationships(p))` /
    /// `size(nodes(p))` is ever read from the path. Boxed to keep `PathPattern`
    /// (and `Expr` variants carrying it) compact.
    pub length_variable: Option<Box<SmallName>>,
    /// Lossless GPM element sequence. Empty only for legacy callers that
    /// construct the compact `nodes`/`rels` representation directly.
    pub elements: Vec<PatternElement>,
    pub nodes: Vec<NodePattern>,
    pub rels: Vec<RelPattern>,
    pub where_clause: Option<Box<Expr>>,
    pub mode: Option<PathMode>,
    pub selector: Option<PathSelector>,
    pub is_shortest_path_function: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PatternElement {
    Node(NodePattern),
    Relationship(RelPattern),
    Quantified(QuantifiedPathPattern),
}

impl PatternElement {
    /// Whether this element expands into multiple hops (a variable-length
    /// relationship or a quantified group).
    pub fn unrolls(&self) -> bool {
        match self {
            Self::Relationship(rel) => rel.quantification.is_var_length(),
            Self::Quantified(_) => true,
            Self::Node(_) => false,
        }
    }

    /// The element's inline `WHERE` predicate (`Node` or `Relationship`), or
    /// `None` for a quantified group (whose predicate is group-level).
    pub fn inline_where(&self) -> Option<&Expr> {
        match self {
            Self::Node(node) => node.where_clause.as_ref(),
            Self::Relationship(rel) => rel.where_clause.as_ref(),
            Self::Quantified(_) => None,
        }
    }
}

impl PathPattern {
    /// Replace node `index` of a compact alternating pattern, keeping the
    /// lossless `elements` view in step (node `k` is element `2k`; an empty
    /// `elements` view stays empty). The one write both views share —
    /// callers never poke the parallel vectors. Panics unless the pattern
    /// [`has_compact_alternating_elements`](Self::has_compact_alternating_elements):
    /// node `k` is element `2k` only then.
    pub fn replace_node(&mut self, index: usize, node: NodePattern) {
        assert!(
            self.has_compact_alternating_elements(),
            "replace_node needs the compact alternating element view"
        );
        self.nodes[index] = node;
        self.rebuild_elements();
    }

    /// Whether node `np` of this CREATE/MERGE path is a *reference* to an
    /// existing binding of its name instead of a fresh declaration. Only a
    /// bare variable beside a relationship reuses (`(a)-[:R]->(b)`, the
    /// openCypher `(n)-[:R]->(n)` rows); a standalone node, or one that adds
    /// labels or properties, declares — and when an enclosing scope bound
    /// the name (a `FOREACH` body), the declaration shadows it. The one rule
    /// the planner's CREATE binder and the executor's materializer share.
    pub fn node_reuses_binding(&self, np: &NodePattern) -> bool {
        !self.rels.is_empty() && !np.declares_shape()
    }

    /// The names this pattern binds its path value under, in declaration
    /// order: the outer path variable, then a named parenthesized subpath.
    /// The one enumeration every binder, scope walk and variable collector
    /// consults — the two names name the same path value.
    pub fn path_names(&self) -> impl Iterator<Item = &SmallName> {
        [self.variable.as_ref(), self.subpath_variable.as_ref()]
            .into_iter()
            .flatten()
    }

    /// The pattern's boundary node patterns: the first and last elements,
    /// when both are nodes. The one endpoint read every boundary consumer
    /// (the frontier compile, the shortest-path static common-end rule)
    /// consults; `None` for any other element sequence.
    pub fn boundary_nodes(&self) -> Option<(&NodePattern, &NodePattern)> {
        elements_boundary_nodes(&self.elements)
    }

    /// Every relationship variable the pattern binds, in element order,
    /// recursing into quantified groups. Both views are consulted: the
    /// compact `rels` view retains a var-length relationship's name, while
    /// the GPM `elements` view quantifies it.
    pub fn relationship_variables(&self) -> impl Iterator<Item = &SmallName> {
        let mut names: Vec<&SmallName> = Vec::new();
        collect_element_rel_vars(&self.elements, &mut names);
        for rel in &self.rels {
            if let Some(name) = rel.variable.as_ref() {
                if !names.contains(&name) {
                    names.push(name);
                }
            }
        }
        names.into_iter()
    }

    /// Whether the pattern binds a full path value under any of its names
    /// (the outer path variable or a named parenthesized subpath).
    pub fn binds_path_value(&self) -> bool {
        self.path_names().next().is_some()
    }

    /// Whether the pattern binds a path-level variable (a full path value
    /// or a length-only variable).
    pub fn has_path_name(&self) -> bool {
        self.binds_path_value() || self.length_variable.is_some()
    }

    /// Whether `nodes`/`rels` and `elements` are in 1-to-1 alternating
    /// correspondence (no quantified elements, no path mode, selector, or
    /// path-level `WHERE`). True for plain patterns and for fixed-length
    /// patterns whose only GPM feature is inline node/relationship `WHERE`
    /// predicates — allowing `WHERE` folding and orientation reversal while
    /// keeping `nodes`/`rels` and `elements` in sync.
    pub fn has_compact_alternating_elements(&self) -> bool {
        if self.nodes.is_empty() || self.has_path_level_gpm() {
            return false;
        }
        self.elements.is_empty()
            || (self.elements.len() == self.nodes.len() + self.rels.len()
                && self
                    .elements
                    .iter()
                    .enumerate()
                    .all(|(i, element)| match element {
                        PatternElement::Node(_) => i % 2 == 0,
                        PatternElement::Relationship(rel) => {
                            i % 2 == 1 && !rel.quantification.is_postfix()
                        }
                        PatternElement::Quantified(_) => false,
                    }))
    }

    /// Rebuild `self.elements` from `self.nodes` and `self.rels` when the
    /// pattern carries an alternating element list.
    pub fn rebuild_elements(&mut self) {
        if self.elements.is_empty() {
            return;
        }
        let mut elements = Vec::with_capacity(self.nodes.len() + self.rels.len());
        let mut rels = self.rels.iter().cloned();
        for node in &self.nodes {
            elements.push(PatternElement::Node(node.clone()));
            if let Some(rel) = rels.next() {
                elements.push(PatternElement::Relationship(rel));
            }
        }
        self.elements = elements;
    }

    /// Whether this path must be matched by the GPM engine rather than the
    /// compact node/rel walker: either the compact `nodes`/`rels`
    /// representation was cleared at lowering (non-alternating or quantified
    /// element sequence), or GPM-only features are present (path mode, path
    /// selector, path-level or element-level predicates).
    pub fn needs_gpm(&self) -> bool {
        !self.has_compact_alternating_elements() || self.has_inline_element_where()
    }

    /// Whether this path carries path-level GPM features (a path mode, a
    /// path selector, or a path-level `WHERE` clause).
    pub fn has_path_level_gpm(&self) -> bool {
        self.mode.is_some() || self.selector.is_some() || self.where_clause.is_some()
    }

    /// Whether this path carries a selective selector (`ANY`, `ANY SHORTEST`,
    /// `ALL SHORTEST`, `SHORTEST <n>`) that chooses across candidate paths.
    /// An absent selector and `ALL` both emit every candidate.
    pub fn has_selective_selector(&self) -> bool {
        self.selector
            .as_ref()
            .is_some_and(PathSelector::is_selective)
    }

    /// Whether every relationship in the compact `rels` view is a plain single
    /// fixed hop (neither variable-length nor postfix-quantified).
    pub fn all_rels_plain_single(&self) -> bool {
        self.rels
            .iter()
            .all(|rel| rel.quantification.is_plain_single())
    }

    /// Whether any relationship in the compact `rels` view is variable-length
    /// and binds a variable name.
    pub fn has_named_var_length_rel(&self) -> bool {
        self.rels.iter().any(RelPattern::names_var_length)
    }

    fn has_inline_element_where(&self) -> bool {
        self.elements
            .iter()
            .any(|element| element.inline_where().is_some())
            || self.nodes.iter().any(|n| n.where_clause.is_some())
            || self.rels.iter().any(|r| r.where_clause.is_some())
    }
}

/// A one-node, relationship-free pattern whose node is the whole node
/// population ([`PathPattern::whole_population_node`]). The path variable
/// and the `USING SCAN` flag are facets the caller reads or refuses: the
/// executor's counts ignore both, the planner's scan-order rewrite
/// refuses both.
#[derive(Debug, Clone, Copy)]
pub struct WholePopulationNode<'a> {
    pub variable: &'a SmallName,
    /// The pattern's own path variable (`p = (n)`), if any.
    pub path_variable: Option<&'a SmallName>,
    /// `USING SCAN` on the node.
    pub force_scan: bool,
}

impl PathPattern {
    /// The whole-population node of a one-node, relationship-free pattern
    /// the compact walker owns (no [`Self::needs_gpm`] feature) whose node
    /// is named and [unconstrained](NodePattern::is_unconstrained). `None`
    /// for an anonymous node and every other shape.
    pub fn whole_population_node(&self) -> Option<WholePopulationNode<'_>> {
        let ([node], true) = (&self.nodes[..], self.rels.is_empty()) else {
            return None;
        };
        if self.needs_gpm() || !node.is_unconstrained() {
            return None;
        }
        Some(WholePopulationNode {
            variable: node.variable.as_ref()?,
            path_variable: self.variable.as_ref(),
            force_scan: node.force_scan,
        })
    }
}

/// Collect the relationship variables of a pattern element list, recursing
/// into quantified groups ([`PathPattern::relationship_variables`]).
fn collect_element_rel_vars<'a>(elements: &'a [PatternElement], out: &mut Vec<&'a SmallName>) {
    for element in elements {
        match element {
            PatternElement::Relationship(rel) => {
                if let Some(name) = rel.variable.as_ref() {
                    if !out.contains(&name) {
                        out.push(name);
                    }
                }
            }
            PatternElement::Quantified(qpp) => collect_element_rel_vars(&qpp.elements, out),
            PatternElement::Node(_) => {}
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct QuantifiedPathPattern {
    pub subpath_variable: Option<SmallName>,
    pub elements: Vec<PatternElement>,
    pub where_clause: Option<Expr>,
    pub min: u32,
    pub max: Option<u32>,
}

impl QuantifiedPathPattern {
    /// The inner rel when this element is exactly a quantified var-length
    /// relationship — one plain one-hop rel between two implicit anonymous
    /// boundary nodes, no subpath variable, no group predicate: the form
    /// every `-[r:T*m..n]-` spelling lowers to (LABS-661), with the hop
    /// bounds on the quantifier (`min`/`max`). The rel's `quantified`
    /// marker (the postfix `->{m,n}` spelling's origin, carrying its
    /// per-edge inline-WHERE semantics) does not change the shape. Any
    /// other quantified shape (a parenthesized group with named inner
    /// elements) answers `None`. The one decoder for this shape — the
    /// shortest-route guard, the plan-text renderer, and the group-name
    /// origin rules all consult it.
    pub fn implicit_var_length_rel(&self) -> Option<&RelPattern> {
        if self.subpath_variable.is_some() || self.where_clause.is_some() {
            return None;
        }
        let [PatternElement::Node(head), PatternElement::Relationship(rel), PatternElement::Node(tail)] =
            self.elements.as_slice()
        else {
            return None;
        };
        if !head.is_anonymous() || !tail.is_anonymous() || rel.quantification.is_var_length() {
            return None;
        }
        Some(rel)
    }

    /// Whether the group has an open upper repetition bound (`max == None`).
    pub fn is_unbounded(&self) -> bool {
        self.max.is_none()
    }

    /// The group's boundary node patterns: its first and last elements,
    /// when both are nodes — the seed and the target sides of the walk a
    /// sole quantified group's repetitions trace, the `Exists`
    /// consumer's boundary for that shape (REL8-2951). The same endpoint
    /// read as [`PathPattern::boundary_nodes`], one level in; `None` for
    /// any other element sequence.
    pub fn boundary_nodes(&self) -> Option<(&NodePattern, &NodePattern)> {
        elements_boundary_nodes(&self.elements)
    }
}

/// The endpoint read both boundary consumers share — a chain's first
/// and last elements, when both are nodes — one implementation of the
/// boundary rule, two named entry points.
fn elements_boundary_nodes(elements: &[PatternElement]) -> Option<(&NodePattern, &NodePattern)> {
    match (elements.first(), elements.last()) {
        (Some(PatternElement::Node(start)), Some(PatternElement::Node(end))) => Some((start, end)),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MatchMode {
    #[default]
    DifferentRelationships,
    RepeatableElements,
}

/// The label-scan shape a node pattern's funnel serves, classified
/// once by [`NodePattern::label_scan`]: one classification answers one
/// arm, exhaustive over the exactness question — a scan keyed on the
/// retained `labels` list is either the exact requirement (`Exact`) or
/// a mixed expression's positive base (`Superset`, over-answered and
/// narrowed per candidate) — so every scan dispatch reads this, never
/// two re-asked accessors, and a consumer that must not over-answer
/// even a superset reads [`NodePattern::scan_answers_exactly`]
/// instead of the keyed arms.
pub enum LabelScanShape<'a> {
    /// A label scan keyed on the retained `labels` list serving the
    /// requirement exactly by name — a static conjunction (an untyped
    /// node's empty list included).
    Exact,
    /// A label scan keyed on the retained `labels` list as a
    /// non-foldable mixed expression's positive base — a superset the
    /// per-candidate check narrows (a negation beside plain labels, a
    /// dynamic beside them).
    Superset,
    /// A disjunction fold, its per-arm views.
    Disjunction(DisjunctionArms<'a>),
    /// Neither shape — the all-nodes tail answers, the per-candidate
    /// check filtering later.
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathMode {
    Walk,
    Trail,
    Acyclic,
    Simple,
}

/// CIP-73 path selector count and prefix — re-exported from [`relate_parser`]
/// so the parser, lowering, and executor share one enum and one
/// [`PathSelector::is_selective`] implementation.
pub use relate_parser::{PathCount, PathSelector};

#[derive(Debug, Clone, PartialEq)]
pub struct NodePattern {
    pub variable: Option<SmallName>,
    /// The positive required base of the node's label requirement: the
    /// plain-`Label` leaves of `label_expr`'s top-level `And` spine
    /// ([`LabelExpr::positive_base_labels`]), derived at lowering —
    /// the names every matching node carries whatever else the
    /// expression requires — and merged, not rebuilt, when
    /// comma-separated MATCH parts merge their nodes; each name beside
    /// its token (`Unresolved` until planning resolves the pattern
    /// against a store, ADR-0541).
    ///
    /// The base is a superset key, never the complete requirement: a
    /// static conjunction's base is its whole operand list (exact,
    /// [`labels_serve_by_name`](Self::labels_serve_by_name)), a mixed
    /// expression's base narrows per candidate — the exactness
    /// question is [`has_static_labels`](Self::has_static_labels), the
    /// scan a mixed base keys is [`label_scan`](Self::label_scan)'s
    /// `Superset` arm (gated by
    /// [`labels_key_a_seek_population`](Self::labels_key_a_seek_population),
    /// the crate-private predicate behind that arm), and a consumer
    /// that needs the expression's own shape reads
    /// `label_expr`. An empty list means no label keys a population:
    /// no requirement at all, or an expression whose spine carries no
    /// plain leaf (a bare negation, disjunction, wildcard or dynamic)
    /// — such a shape keeps its requirement only in `label_expr`.
    pub labels: Vec<NamedToken<LabelId>>,
    /// Complete CIP-14/CIP-156 label expression.
    pub label_expr: Option<LabelExpr>,
    pub properties: Option<Expr>,
    /// The literal keys of `properties`, each beside its token
    /// (`Unresolved` until planning resolves them, ADR-0541). A key the
    /// map does not spell literally has no entry here and reads by name.
    pub prop_keys: Vec<NamedToken<PropKeyId>>,
    pub where_clause: Option<Expr>,
    /// `USING SCAN <var>:<Label>`: candidate selection must take the
    /// label scan, never an index seek. Unlike the other hints this is not
    /// merely a plan preference — an indexed equality seek and a scan
    /// genuinely answer differently for a zoned-datetime DST overlap (the
    /// index keys instant plus zone, `=` keys the wall clock), which the
    /// measured acceptance suite pins.
    pub force_scan: bool,
}

impl NodePattern {
    /// The one node two occurrences of the same variable constrain together:
    /// the union of their labels (a label expression pair becomes an `And`),
    /// the property map either spells, the first variable name. `None` when
    /// the union is not a single node pattern — an inline `WHERE` on either
    /// side, or a property map on both (their conjunction is not a map). The
    /// one merge the planner's bare-node absorption, the executor's comma
    /// merge and the star-count's hub merge share.
    pub fn merged_with(&self, other: &NodePattern) -> Option<NodePattern> {
        if self.where_clause.is_some() || other.where_clause.is_some() {
            return None;
        }
        let properties = match (&self.properties, &other.properties) {
            (None, None) => None,
            (Some(p), None) | (None, Some(p)) => Some(p.clone()),
            (Some(_), Some(_)) => return None,
        };
        let label_expr = match (&self.label_expr, &other.label_expr) {
            (None, None) => None,
            (Some(e), None) | (None, Some(e)) => Some(e.clone()),
            (Some(e0), Some(e1)) if e0 == e1 => Some(e0.clone()),
            (Some(e0), Some(e1)) => Some(LabelExpr::And(vec![e0.clone(), e1.clone()])),
        };
        Some(NodePattern {
            variable: self.variable.clone().or_else(|| other.variable.clone()),
            labels: union_missing(&self.labels, &other.labels),
            label_expr,
            properties,
            prop_keys: union_missing(&self.prop_keys, &other.prop_keys),
            where_clause: None,
            force_scan: self.force_scan || other.force_scan,
        })
    }

    /// Whether the node spells a label requirement or a property map: the
    /// shape that makes an element variable a *declaration* rather than a
    /// bare reference to an existing binding. The one predicate behind
    /// [`PathPattern::node_reuses_binding`].
    pub fn declares_shape(&self) -> bool {
        self.has_label_requirement() || self.properties.is_some()
    }

    /// Whether the node carries any label requirement at all — an
    /// expression, or a retained list — the label-only half of
    /// [`declares_shape`](Self::declares_shape) the seeded count's
    /// single-node eligibility reads.
    pub fn has_label_requirement(&self) -> bool {
        self.label_expr.is_some() || !self.labels.is_empty()
    }

    /// Whether the retained `labels` list alone can serve this node's
    /// label requirement by name: no expression (the list is the whole
    /// requirement — empty for an untyped node), or a static
    /// conjunction whose derived operand list is present. The one
    /// by-name/evaluate decision the executor's kernel gates and
    /// `node_ok`'s label arm read together: an expression the list
    /// cannot serve by name — dynamic, disjunctive, negated, or a
    /// stale empty pairing a producer left behind — keeps the
    /// expression evaluation, never a vacuous by-name match.
    ///
    /// The exact twin of
    /// [`labels_key_a_seek_population`](Self::labels_key_a_seek_population):
    /// that predicate is the crate-private gate behind
    /// [`label_scan`](Self::label_scan)'s `Superset` arm — the
    /// classification a consumer that may over-answer (a seek, a
    /// scan, the pricing and narration that mirror them) reads —
    /// while a gate that must not over-answer keeps this one.
    pub fn labels_serve_by_name(&self) -> bool {
        match &self.label_expr {
            None => true,
            Some(_) => self.has_static_labels() && !self.labels.is_empty(),
        }
    }

    /// Whether the retained `labels` list keys a seek population: the
    /// list is non-empty — a static conjunction's whole requirement
    /// (exact), or a mixed expression's positive base, every listed
    /// name one a matching node carries — so a label scan or an
    /// indexed seek keyed on the list answers a superset the
    /// per-candidate check narrows. The gate behind `label_scan`'s
    /// `Superset` arm and the twin of
    /// [`labels_serve_by_name`](Self::labels_serve_by_name):
    /// `pub(crate)`, and its one caller outside this model's own
    /// tests is that arm — a consumer that may over-answer reads the
    /// classification, never this predicate directly.
    pub(crate) fn labels_key_a_seek_population(&self) -> bool {
        !self.labels.is_empty()
    }

    /// Whether the node constrains nothing the label/property half could
    /// check: [`Self::declares_shape`] is false and there is no inline
    /// `WHERE` — the whole node population. The one predicate behind the
    /// executor's whole-count arm and [`PathPattern::whole_population_node`].
    pub fn is_unconstrained(&self) -> bool {
        !self.declares_shape() && self.where_clause.is_none()
    }

    /// Whether the label requirement is static: no label expression, or
    /// a conjunction of plain labels — flat or grouped, the retained
    /// `labels` list being derived from the expression either way. The
    /// one canonical predicate the executor's seek, fold and
    /// shortest-path guards read; an anonymous node (no requirement)
    /// answers `true`.
    pub fn has_static_labels(&self) -> bool {
        self.label_expr
            .as_ref()
            .is_none_or(LabelExpr::is_static_conjunction)
    }

    /// The pattern's own static-conjunction operand names: the label
    /// expression's derivation
    /// ([`LabelExpr::static_conjunction_labels`], grouped and flat
    /// flattened alike) when the expression is a static conjunction,
    /// else the retained `labels` list's names (an expression-less
    /// pattern carries its requirement in the list alone); `None`
    /// declines — the expression names something a conjunction fold
    /// must not narrow it to. The one spelling of "the pattern's
    /// existing conjunction names" the degree-count hub split reads;
    /// the WHERE label folds read the requirement's positive base
    /// ([`LabelExpr::positive_base_labels`]) instead, so a mixed
    /// requirement folds with its residual kept rather than declining.
    pub fn conjunction_names(&self) -> Option<Vec<SmallName>> {
        match &self.label_expr {
            None => Some(self.label_names().cloned().collect()),
            Some(expr) => expr.static_conjunction_labels(),
        }
    }

    /// Whether the funnel answers this node's label requirement with
    /// its exact matches — the exact set, derived from the one
    /// classification ([`label_scan`](Self::label_scan)): the keyed
    /// `Exact` arm (a requirement the retained list serves by name),
    /// or a disjunction fold the arms serve (per arm, the base's
    /// population never re-routing it). Any other label expression —
    /// a mixed shape's positive base, a bare negation, a dynamic
    /// label — scans a superset the per-candidate check filters later,
    /// whose length says nothing about how many nodes match. The one
    /// model predicate the executor's kernel gate and the funnel's
    /// capped-count gate read — derived from the same classification
    /// the scan dispatches read, so the exact predicate and the keyed
    /// arms cannot drift apart.
    pub fn scan_answers_exactly(&self) -> bool {
        matches!(
            self.label_scan(),
            LabelScanShape::Exact | LabelScanShape::Disjunction(_)
        )
    }

    /// The funnel's label-scan shape, classified once: a scan the
    /// retained list serves exactly by name (a static conjunction, or
    /// an untyped node's empty list), a disjunction fold the arms
    /// serve — per arm, whatever the base's population, the per-arm
    /// intersection answering exactly where a base-keyed superset scan
    /// would not — the residual mixed shape's positive base (a
    /// superset scan the per-candidate check narrows: a non-foldable
    /// expression, a negation beside plain labels), or neither (the
    /// all-nodes tail). One classification answers one arm, so the
    /// scan dispatches read this, never two re-asked accessors; a
    /// consumer that must not over-answer even a superset reads the
    /// exact predicate ([`scan_answers_exactly`](Self::scan_answers_exactly))
    /// instead of this classification.
    pub fn label_scan(&self) -> LabelScanShape<'_> {
        if self.labels_serve_by_name() {
            LabelScanShape::Exact
        } else if let Some(arms) = self.static_disjunction_arms() {
            LabelScanShape::Disjunction(arms)
        } else if self.labels_key_a_seek_population() {
            LabelScanShape::Superset
        } else {
            LabelScanShape::All
        }
    }

    /// Whether this node pattern constrains exactly one label and one property
    /// entry in a literal map (`(:L {k: expr})`), returning the label name,
    /// property key name, and property value expression.
    pub fn single_label_single_prop(&self) -> Option<(&SmallName, &str, &Expr)> {
        if self.labels.len() != 1 {
            return None;
        }
        let Some(Expr::Map(entries)) = self.properties.as_ref() else {
            return None;
        };
        if entries.len() != 1 {
            return None;
        }
        let (k, expr) = &entries[0];
        Some((&self.labels[0].0, k.as_str(), expr))
    }

    /// The implicit anonymous boundary node of a synthesized quantified
    /// group — anonymous and unconstrained, exactly what `(()-[r:T]-()){m,n}`
    /// lowers for its `()`. The one spelling of the shape, at the type's
    /// home: the front's lowering and the executor's NFA compile and GPM
    /// anonymous start both build it.
    pub fn anonymous() -> Self {
        NodePattern {
            variable: None,
            labels: Vec::new(),
            label_expr: None,
            properties: None,
            prop_keys: Vec::new(),
            where_clause: None,
            force_scan: false,
        }
    }

    /// Whether this node pattern binds no variable and carries no label,
    /// property, or inline `WHERE` constraints.
    pub fn is_anonymous(&self) -> bool {
        self.variable.is_none()
            && self.labels.is_empty()
            && self.label_expr.is_none()
            && self.properties.is_none()
            && self.where_clause.is_none()
    }

    /// The label names, without their tokens.
    pub fn label_names(&self) -> impl Iterator<Item = &SmallName> {
        self.labels.iter().map(|(name, _)| name)
    }

    /// The disjunction arms of the pattern's label expression (LABS-1083)
    /// — the one accessor every consumer of the folded shape reads (the
    /// executor's union serve, the plan narration, the warning's scan
    /// shape), so the derivation is spelled once at the type's home.
    /// `None` for every other shape: no label expression, a plain
    /// conjunction, or a shape the classifier declines.
    pub fn static_disjunction_arms(&self) -> Option<DisjunctionArms<'_>> {
        self.label_expr.as_ref()?.static_disjunction_arms()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RelPattern {
    pub variable: Option<SmallName>,
    /// Static disjunction, retained for typed-CSR candidate selection, each
    /// name beside its token in the relationship-type dictionary
    /// (`Unresolved` until planning resolves the pattern against a store,
    /// ADR-0541, ADR-0900).
    pub types: Vec<NamedToken<RelTypeId>>,
    /// Complete CIP-14/CIP-156 relationship type expression.
    pub type_expr: Option<LabelExpr>,
    pub direction: Direction,
    pub properties: Option<Expr>,
    /// The literal keys of `properties`, each beside its token — see
    /// [`NodePattern::prop_keys`].
    pub prop_keys: Vec<NamedToken<PropKeyId>>,
    pub quantification: RelQuantification,
    pub where_clause: Option<Expr>,
    /// The type list was written with the deprecated `|:` separator
    /// (`[:R|:T]`): the one fact the deprecation notification reads.
    pub legacy_type_separator: bool,
}

impl RelPattern {
    /// The zero shape: anonymous, untyped, outgoing, one fixed hop, no
    /// maps or predicates — the twin of [`NodePattern::anonymous`], the
    /// one spelling a builder extends with `..RelPattern::anonymous()`
    /// instead of restating every default field.
    pub fn anonymous() -> Self {
        RelPattern {
            variable: None,
            types: Vec::new(),
            type_expr: None,
            direction: Direction::Outgoing,
            properties: None,
            prop_keys: Vec::new(),
            quantification: RelQuantification::SingleFixed,
            where_clause: None,
            legacy_type_separator: false,
        }
    }

    /// The type names, without their tokens.
    pub fn type_names(&self) -> impl Iterator<Item = &SmallName> {
        self.types.iter().map(|(name, _)| name)
    }

    /// Whether `type_expr` spells exactly the static `types` list — a
    /// single label, or an `Or` of the same labels in the same order
    /// (LABS-801). Such an expression is fully applied by any walk that
    /// filters on `types`, so per-edge admission need not re-evaluate it.
    /// Anything else — a negated or conjunctive expression, or a list the
    /// expression does not spell (the CREATE/MERGE rewrite sets `types`
    /// from a resolved type list beside an `And` expression, exactly that
    /// case) — answers `false` and keeps the per-edge evaluation.
    pub fn type_expr_is_static_types(&self) -> bool {
        match self.type_expr.as_ref() {
            Some(LabelExpr::Label(label)) => self.types.len() == 1 && label == &self.types[0].0,
            Some(LabelExpr::Or(items)) => {
                items.len() == self.types.len()
                    && items
                        .iter()
                        .zip(&self.types)
                        .all(|(item, ty)| matches!(item, LabelExpr::Label(label) if *label == ty.0))
            }
            _ => false,
        }
    }

    /// Whether this hop is a variable-length relationship that names a variable.
    pub fn names_var_length(&self) -> bool {
        self.quantification.is_var_length() && self.variable.is_some()
    }

    /// Whether this hop carries neither an inline property map nor an inline `WHERE`.
    pub fn has_no_inline_predicates(&self) -> bool {
        self.properties.is_none() && self.where_clause.is_none()
    }

    /// Whether this hop is exactly one fixed traversal (`SingleFixed` or
    /// lifted `PostfixQuantified`, never variable-length) — the quantifier
    /// invariant every plain-hop gate encodes, stated once at the type's home
    /// (the chain kernels' rel gate and the NFA's `plain_rel` read it).
    pub fn is_single_fixed_hop(&self) -> bool {
        !self.quantification.is_var_length()
    }

    /// Whether this hop is a single fixed traversal with no inline properties,
    /// no inline `WHERE`, and a complete static `types` filter (includes lifted
    /// `PostfixQuantified` inner rels whose predicates are absent).
    pub fn is_unpredicated_single_hop(&self) -> bool {
        self.is_single_fixed_hop()
            && self.has_no_inline_predicates()
            && self.types_are_complete_filter()
    }

    /// Whether this hop is a plain unquantified single hop (`SingleFixed`) with
    /// no inline properties, no inline `WHERE`, and a complete static `types`
    /// filter.
    pub fn is_plain_one_hop(&self) -> bool {
        self.quantification.is_plain_single() && self.is_unpredicated_single_hop()
    }

    /// Lift a variable-length relationship into a [`QuantifiedPathPattern`]
    /// between two anonymous boundary nodes, returning `None` if already
    /// single-hop.
    pub fn to_quantified_group(&self) -> Option<QuantifiedPathPattern> {
        let (min, max, inner) = self.quantification.lift_to_group()?;
        let mut rel = self.clone();
        rel.quantification = inner;
        Some(QuantifiedPathPattern {
            subpath_variable: None,
            elements: vec![
                PatternElement::Node(NodePattern::anonymous()),
                PatternElement::Relationship(rel),
                PatternElement::Node(NodePattern::anonymous()),
            ],
            where_clause: None,
            min,
            max,
        })
    }

    /// Whether the retained `types` list alone can admit this
    /// relationship's candidates: `type_expr` absent (an untyped hop —
    /// every type), or a single static label the one-entry list spells
    /// ([`type_expr_is_static_types`](Self::type_expr_is_static_types)
    /// over a one-type list — the single-type bound the degree
    /// estimator prices, and the only expression shape the kernel's
    /// adjacency serves, its `types` reads being a disjunction list).
    /// Every other expression — a disjunction, a conjunctive form
    /// (`[:A&B]`, the legacy `[:A:B]`, grouped or flat — a relationship
    /// has one type, so a conjunction matches nothing and no list
    /// spells it), a dynamic — answers `false` and keeps the walker's
    /// own `type_expr` evaluation.
    pub fn type_expr_is_single_static_type(&self) -> bool {
        self.type_expr.as_ref().is_none_or(|expr| {
            matches!(expr, LabelExpr::Label(_)) && self.type_expr_is_static_types()
        })
    }

    /// Whether the `types` list is the complete relationship-type filter:
    /// `type_expr` is absent (an untyped hop carries an empty list, which
    /// means "every type"), or it spells exactly the non-empty static
    /// list. An empty `Or` is a filter that matches nothing, not the
    /// any-type set, so it answers `false`.
    pub fn types_are_complete_filter(&self) -> bool {
        self.type_expr.is_none() || (self.type_expr_is_static_types() && !self.types.is_empty())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Direction {
    Outgoing,
    Incoming,
    Both,
}

impl Direction {
    /// The opposite traversal direction (`Both` flips to itself).
    pub fn flip(self) -> Direction {
        match self {
            Direction::Outgoing => Direction::Incoming,
            Direction::Incoming => Direction::Outgoing,
            Direction::Both => Direction::Both,
        }
    }
}

#[cfg(test)]
#[path = "pattern_test.rs"]
mod pattern_tests;
