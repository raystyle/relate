//! Post-statement constraint validation, incremental per ADR-0172, over the
//! redo slice the overlay hands out and marks validated (ADR-0173), with a
//! full re-check of any constraint the committed catalog gained or changed
//! since this scratch last validated (ADR-0174). The recheck walks every
//! live entity of a constraint's label or relationship type; a uniqueness
//! probe reads one equality bucket per touched tuple — committed postings
//! plus the scratch's twin (ADR-0185 for relationships) — and both loops
//! sample the statement's cancellation token per entity (ADR-0111).
//!
//! The same per-constraint scan answers the second entry-point family —
//! the whole-graph derived-constraint scan a graph type's constraints
//! run (`db.ontology.apply`'s validate-first check, ADR-0226 §3, and a
//! loaded store's typed violation, ADR-0837) — which lives in
//! [`derived`].

use std::cell::Cell;
use std::collections::HashMap;
use std::str::FromStr;

use relate_catalog::ConstraintDef;
use relate_core::{Error, NodeId, RelId, Result, Value};
use relate_ir::{Direction, TypeExpr};
use relate_model::{ConstraintType, EnforcedLabelSite, EntityKind};

use super::redo_slice::ValidationSlice;
use crate::group_key::GroupKey;
use crate::overlay::{tuples_equal, ExecGraph, UniqueKey, ValidatedCatalog};

mod derived;

pub(crate) use derived::validate_derived_constraints;
pub use derived::{graph_type_violation, GraphTypeViolation};

thread_local! {
    /// Entities constraint validation inspected (ADR-0172 Tests): each
    /// re-validated entity, each probe candidate verified, and each entity
    /// a full re-validation reads.
    static CONSTRAINT_INSPECTS: Cell<u64> = const { Cell::new(0) };
}

#[cfg(test)]
fn take_constraint_inspects() -> u64 {
    CONSTRAINT_INSPECTS.with(|c| c.replace(0))
}

fn note_inspect() {
    CONSTRAINT_INSPECTS.with(|c| c.set(c.get() + 1));
}

/// Post-statement constraint validation, incremental per ADR-0172.
///
/// Runs after every write statement and every `CALL { … } IN TRANSACTIONS`
/// batch, over the redo slice the write boundary classified once for both
/// of its validators (ADR-0764's key-size check reads the same slice). It
/// re-checks only what the redo ops appended since the previous
/// validation (the *slice*, §1) could have broken, plus a full re-check of
/// every constraint created or re-derived in the slice (§5) and of every
/// constraint the committed catalog gained or changed since this scratch
/// last validated (ADR-0174):
///
/// - node constraints re-validate the touched nodes carrying the label;
///   `unique`/`key` probe each one for conflicting partners through the
///   committed equality postings plus the scratch's `prop_ix` (§3);
/// - relationship constraints re-validate the touched relationships of the
///   type, plus, for the endpoint-label kinds, the incident relationships of
///   every node that lost a label; `unique`/`key` probe each touched
///   relationship the same way, through the committed relationship equality
///   postings plus the scratch's relationship index (ADR-0185).
///
/// Whenever the state before the slice satisfied every constraint, the
/// accept/reject decision and the error text are the ones the full scan
/// (every live entity, constraints in name order, ids ascending, first
/// failure wins) would produce (§6). An empty slice with an unchanged
/// catalog inspects no entity (§8); the catalog diff itself is
/// O(constraints) per validation (ADR-0174).
///
/// The slice is marked validated, and the catalog fingerprint remembered,
/// only after the validation returned `Ok` (ADR-0173, ADR-0174): a failure
/// leaves both untouched, so validating again fails again. `end` is the
/// slice's log position the boundary's one classification returned.
pub(super) fn validate_constraints(
    graph: &ExecGraph<'_>,
    slice: &ValidationSlice,
    end: usize,
) -> Result<()> {
    validate_slice(graph, slice)?;
    graph.mark_redo_validated(end);
    Ok(())
}

/// Whether the slice's created-constraint facts re-check `check`: the
/// constraint-specific reading of the shared slice (ADR-0172 §1) — a
/// constraint the slice created (or re-derived), or every enforced-label
/// kind after a `SetCurrentGraphType` re-derived them all.
fn rechecks(slice: &ValidationSlice, check: &ConstraintCheck<'_>) -> bool {
    slice.recheck.contains(&check.def.name)
        || (slice.recheck_enforced_label_kinds && check.kind.is_enforced_label_kind())
}

fn validate_slice(graph: &ExecGraph<'_>, slice: &ValidationSlice) -> Result<()> {
    let constraints = graph.named_constraints();
    if constraints.is_empty() {
        // Remember the empty catalog: a constraint the committed catalog
        // gains later is new against it and joins the recheck set
        // (ADR-0174).
        graph.remember_validated_catalog(ValidatedCatalog::default());
        return Ok(());
    }
    let constraints = resolve_enforced_labels(graph, constraints)?;
    let catalog = ValidatedCatalog::new(constraints.clone());
    // ADR-0174: a constraint new or changed in the committed catalog since
    // this scratch last validated joins the slice's recheck set. The first
    // validation of a scratch diffs nothing: its slice holds every write
    // the scratch has made, each checked against the full current catalog
    // below.
    let drifted = graph
        .validated_catalog()
        .map(|remembered| catalog.new_or_changed_since(&remembered))
        .unwrap_or_default();
    if slice.ops == 0 && drifted.is_empty() {
        graph.remember_validated_catalog(catalog);
        return Ok(());
    }
    for def in &constraints {
        let check = ConstraintCheck::new(def)?;
        // A constraint this statement created (or re-derived) failing its
        // data check is a creation failure, not a write-time violation:
        // live reports `50N11` here and the violation's own code for a write.
        let created_here = slice.recheck.contains(&def.name);
        if drifted.contains(&def.name) || rechecks(slice, &check) {
            if let Some((_, failure)) = check.first_failure(graph)? {
                return Err(if created_here {
                    failure.creation_failure()
                } else {
                    failure.into_error()
                });
            }
        } else if defers_to_commit(check.kind) && graph.defers_existence() {
            // ADR-0797: an explicit transaction checks property existence
            // at its commit. The statement boundary still reads the slice;
            // a violation it finds is not raised but recorded, so the
            // commit owes the re-check — a transaction that never violated
            // owes nothing and its commit walks nothing.
            if check.slice_violates(graph, slice)? {
                graph.note_existence_deferred();
            }
        } else {
            check.validate_slice(graph, slice)?;
        }
    }
    graph.remember_validated_catalog(catalog);
    Ok(())
}

/// Whether an explicit transaction checks this kind at its commit rather
/// than at each statement (ADR-0797): the plain property-existence
/// constraint only. `Key` also enforces uniqueness and keeps the
/// statement-time check whole; the type and label kinds are statement-time
/// too.
fn defers_to_commit(kind: ConstraintType) -> bool {
    kind == ConstraintType::Exists
}

/// Each constraint with its effective enforced label. Enforcement reads the
/// theater's derived index — its historical source and the
/// legacy-unenforced signal: a store whose theater holds no record for a
/// row resolves `None` and stays unenforced (even when a newer row still
/// names its label), so one resolved-def shape feeds both the drift
/// comparison and the checks without a second channel.
fn resolve_enforced_labels(
    graph: &ExecGraph<'_>,
    constraints: Vec<ConstraintDef>,
) -> Result<Vec<ConstraintDef>> {
    let show = graph.show_schema()?;
    Ok(constraints
        .into_iter()
        .map(|mut def| {
            def.enforced_label = show
                .data
                .derived_constraints
                .get(&def.name)
                .and_then(|constraint| constraint.enforced_label.clone());
            def
        })
        .collect())
}

/// Whether the view's transaction owes the commit-time existence re-check
/// (ADR-0797): a statement boundary saw a violation it deferred. The facade
/// asks before it sets up the re-check's cancellation and budget, so a
/// transaction that never violated pays for neither.
pub fn deferred_existence_owed(graph: &ExecGraph<'_>) -> bool {
    graph.existence_deferred()
}

/// ADR-0797: the commit-time half of the deferred property-existence
/// check, over the transaction's own overlay. A scratch whose statement
/// boundaries saw no deferred violation walks nothing (`Ok` for an
/// auto-commit view too); otherwise every deferred-kind constraint re-validates the
/// live entities of its label or type over the transaction's own overlay,
/// constraints in name order, ids ascending, first failure wins — the
/// full scan the statement boundary would have run.
pub fn validate_deferred_existence(graph: &ExecGraph<'_>) -> Result<()> {
    if !deferred_existence_owed(graph) {
        return Ok(());
    }
    // The deferred kind carries no enforced label, so the defs are checked
    // as stored — no theater read.
    for def in &graph.named_constraints() {
        let check = ConstraintCheck::new(def)?;
        if defers_to_commit(check.kind) {
            check.recheck(graph)?;
        }
    }
    Ok(())
}

/// What one constraint checks, decided once from its entity kind and its
/// kind's enforced-label site. The enforced label E is absent when the
/// constraint has no derived enforced label (legacy-unenforced definitions).
enum Target {
    /// Nodes carrying the constraint's label; each must also carry
    /// `enforced` (`labelExistence`, `nodeLabelExistence`).
    Node { enforced: Option<String> },
    /// Relationships of the constraint's type; the node at `endpoint`'s end
    /// must carry its label (the source- and target-label kinds).
    Rel {
        endpoint: Option<(Endpoint, String)>,
    },
}

impl Target {
    /// Dispatch once on `(entity, site)`: the catalog's `relationship` flag
    /// and the kind's enforced-label site are two encodings of one fact, so
    /// a disagreement is a typed rejection naming the constraint.
    fn new(
        name: &str,
        entity: EntityKind,
        site: Option<EnforcedLabelSite>,
        enforced_label: Option<String>,
    ) -> Result<Self> {
        Ok(match (entity, site, enforced_label) {
            (EntityKind::Node, Some(EnforcedLabelSite::Node), enforced) => {
                Target::Node { enforced }
            }
            (EntityKind::Node, None, _) => Target::Node { enforced: None },
            (EntityKind::Relationship, Some(EnforcedLabelSite::Start), Some(label)) => {
                Target::Rel {
                    endpoint: Some((Endpoint::Start, label)),
                }
            }
            (EntityKind::Relationship, Some(EnforcedLabelSite::End), Some(label)) => Target::Rel {
                endpoint: Some((Endpoint::End, label)),
            },
            (
                EntityKind::Relationship,
                Some(EnforcedLabelSite::Start | EnforcedLabelSite::End),
                None,
            )
            | (EntityKind::Relationship, None, _) => Target::Rel { endpoint: None },
            (EntityKind::Node, Some(EnforcedLabelSite::Start | EnforcedLabelSite::End), _)
            | (EntityKind::Relationship, Some(EnforcedLabelSite::Node), _) => {
                return Err(Error::storage(format!(
                    "constraint '{name}' enforced-label entity type mismatch"
                )))
            }
        })
    }
}

/// The end of a relationship whose node an endpoint-label kind checks.
#[derive(Clone, Copy)]
enum Endpoint {
    Start,
    End,
}

impl Endpoint {
    /// The direction in which this end's node reaches the relationship.
    fn direction(self) -> Direction {
        match self {
            Endpoint::Start => Direction::Outgoing,
            Endpoint::End => Direction::Incoming,
        }
    }

    /// How the error text names this end.
    fn noun(self) -> &'static str {
        match self {
            Endpoint::Start => "start",
            Endpoint::End => "end",
        }
    }

    /// This end's node of a relationship's `(start, end)`.
    fn pick(self, (start, end): (NodeId, NodeId)) -> NodeId {
        match self {
            Endpoint::Start => start,
            Endpoint::End => end,
        }
    }
}

/// One broken constraint rule, typed: the per-entity rule
/// constructors (`requires_error`, `property_type_error`,
/// `node_label_error`, `endpoint_label_error`) and the uniqueness
/// conflict — the whole vocabulary a constraint scan reports, so the
/// bare detail a wrapping condition names is total. The scan's control
/// errors (cancellation, the workspace charge) never take this shape:
/// they return through `Err`, keeping their own class and retryability.
#[derive(Debug, Clone, PartialEq, Eq)]
enum RuleFailure {
    /// A rule raised in the semantic class, with its message.
    Semantic(String),
    /// A rule raised in the execution class, with its message.
    Execution(String),
    /// A uniqueness conflict of the named constraint, with the label and
    /// property keys its message names (ADR-0913).
    Unique {
        name: String,
        label: String,
        properties: Vec<String>,
    },
}

impl RuleFailure {
    /// A uniqueness conflict of `def`.
    fn unique(def: &ConstraintDef) -> Self {
        RuleFailure::Unique {
            name: def.name.clone(),
            label: def.label.clone(),
            properties: def.properties.clone(),
        }
    }

    /// The failure as the statement raises it.
    fn into_error(self) -> Error {
        match self {
            RuleFailure::Semantic(message) => Error::semantic(message),
            RuleFailure::Execution(message) => Error::execution(message),
            RuleFailure::Unique {
                name,
                label,
                properties,
            } => Error::uniqueness_violation(name, label, properties),
        }
    }

    /// The bare detail — the text without the enclosing error's class
    /// prefix — so a wrapping condition can name it once.
    fn detail(&self) -> String {
        match self {
            RuleFailure::Semantic(message) | RuleFailure::Execution(message) => message.clone(),
            RuleFailure::Unique {
                name,
                label,
                properties,
            } => relate_core::uniqueness_violation_detail(name, label, properties),
        }
    }

    /// A constraint created (or re-derived) by this statement failed its
    /// data check: the documented GQLSTATUS is the creation failure
    /// (`50N11`), which outranks the rule failure's own class, so it
    /// travels typed.
    fn creation_failure(&self) -> Error {
        Error::constraint_creation_failed(self.detail())
    }

    /// The rule failure a raised error is, if it is one — the inverse of
    /// [`Self::into_error`], for the tests' full-scan oracle, which
    /// compares raised errors by their bare detail.
    #[cfg(test)]
    fn of(error: &Error) -> Option<Self> {
        match error {
            Error::Semantic(message) => Some(RuleFailure::Semantic(message.clone())),
            Error::Execution(message) => Some(RuleFailure::Execution(message.clone())),
            Error::UniquenessViolation {
                name,
                label,
                properties,
            } => Some(RuleFailure::Unique {
                name: name.clone(),
                label: label.clone(),
                properties: properties.clone(),
            }),
            _ => None,
        }
    }
}

/// A property type constraint violation, typed: which entity failed (kind
/// and id), under which constrained label or relationship type, on which
/// property, and the required and actual types.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PropertyTypeViolation {
    constraint: String,
    entity: EntityKind,
    id: i64,
    /// The constrained label (node) or relationship type.
    label: String,
    property: String,
    /// The constraint's declared type, in its canonical rendering.
    required: String,
    /// The offending value's type, as `valueType()` renders it.
    actual: String,
}

impl PropertyTypeViolation {
    /// The one message both the full scan and the incremental validator
    /// raise (ADR-0172 §6), shaped like Neo4j's — ``Node(1) with label
    /// `Sensor` required the property `embedding` to be of type …, but was
    /// of type …`` — with the constraint name appended, where Relate names
    /// every constraint violation by it.
    fn message(&self) -> String {
        let Self {
            constraint,
            entity,
            id,
            label,
            property,
            required,
            actual,
        } = self;
        let (noun, site) = match entity {
            EntityKind::Node => ("Node", "label"),
            EntityKind::Relationship => ("Relationship", "type"),
        };
        format!(
            "ConstraintValidationFailed: {noun}({id}) with {site} `{label}` required the \
             property `{property}` to be of type `{required}`, but was of type `{actual}` \
             (constraint `{constraint}`)"
        )
    }
}

/// One entity's per-entity outcome under one constraint.
enum Visit {
    /// Not live, or not of the constraint's label/type.
    Skip,
    Fail(RuleFailure),
    /// Passed; the constrained values, a missing property read as `Null`.
    Pass(Vec<Value>),
}

/// Which check failed at a position: at one id the full scan raises a
/// per-entity failure before a uniqueness conflict (ADR-0172 §6).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Rank {
    /// The label/endpoint, required or property-type check of one entity.
    Entity,
    /// A uniqueness conflict, raised at the later id of the pair.
    Conflict,
}

/// The lowest `(position, rank)` failure of one constraint (ADR-0172 §6):
/// the failure the full scan would raise first.
#[derive(Default)]
struct FirstFailure(Option<(i64, Rank, RuleFailure)>);

impl FirstFailure {
    fn offer(&mut self, position: i64, rank: Rank, error: RuleFailure) {
        if self
            .0
            .as_ref()
            .is_none_or(|(best, best_rank, _)| (position, rank) < (*best, *best_rank))
        {
            self.0 = Some((position, rank, error));
        }
    }

    /// No failure raised at `id` or later can beat the one found: every
    /// failure an entity yields sits at its own id or a later one.
    fn settled_before(&self, id: i64) -> bool {
        self.0.as_ref().is_some_and(|(best, ..)| id > *best)
    }

    fn into_result(self) -> Result<()> {
        self.0
            .map_or(Ok(()), |(_, _, failure)| Err(failure.into_error()))
    }
}

/// The kind-specific pieces of one uniqueness probe (ADR-0172 §3,
/// ADR-0185) are methods on [`ConstraintCheck`], each a two-arm match on
/// the entity kind, mirroring the `visit`/`visit_node`/`visit_rel` split.
struct ConstraintCheck<'c> {
    def: &'c ConstraintDef,
    kind: ConstraintType,
    property_type: Option<TypeExpr>,
    target: Target,
}

impl<'c> ConstraintCheck<'c> {
    /// Parses the stored kind tag and property-type rendering up front, even
    /// when no entity is re-validated: either one failing to parse fails the
    /// validation closed.
    /// One input: the definition carries its effective (theater-resolved)
    /// enforced label; callers fill a legacy row's label before building the
    /// check (see [`resolve_enforced_labels`]).
    fn new(def: &'c ConstraintDef) -> Result<Self> {
        let kind = ConstraintType::from_str(&def.kind)
            .map_err(|reason| unknown_kind_error(&def.name, &reason))?;
        let property_type = def
            .property_type
            .as_deref()
            .map(|ty| {
                parse_constraint_type(ty)
                    .ok_or_else(|| unparseable_property_type_error(&def.name).into_error())
            })
            .transpose()?;
        Ok(Self {
            def,
            kind,
            property_type,
            target: Target::new(
                &def.name,
                EntityKind::from_relationship_flag(def.relationship),
                kind.enforced_label_site(),
                def.enforced_label.clone(),
            )?,
        })
    }

    /// Re-validate the slice's entities (ADR-0172 §2, §3, §6, ADR-0185).
    fn validate_slice(&self, graph: &ExecGraph<'_>, slice: &ValidationSlice) -> Result<()> {
        let mut first = FirstFailure::default();
        let mut tuples: Vec<(i64, Vec<Value>)> = Vec::new();
        for id in self.revalidated_ids(graph, slice) {
            if first.settled_before(id) {
                break;
            }
            match self.visit(graph, id) {
                Visit::Skip => {}
                Visit::Fail(error) => first.offer(id, Rank::Entity, error),
                Visit::Pass(values) => {
                    if self.unique_tuple(&values) {
                        tuples.push((id, values));
                    }
                }
            }
        }
        for partner in self.partners(graph, &tuples) {
            let (id, partner) = partner?;
            if first.settled_before(id) {
                break;
            }
            if let Some(position) = conflict_position(id, partner) {
                first.offer(position, Rank::Conflict, RuleFailure::unique(self.def));
            }
        }
        first.into_result()
    }

    /// Whether any entity of the slice violates this constraint: the
    /// typed answer the commit-deferred kinds read instead of an error to
    /// classify. A fault the walk itself raises (a stopped statement)
    /// propagates; a violation is `Ok(true)`, never raised.
    fn slice_violates(&self, graph: &ExecGraph<'_>, slice: &ValidationSlice) -> Result<bool> {
        for id in self.revalidated_ids(graph, slice) {
            graph.cancel_tick()?;
            if matches!(self.visit(graph, id), Visit::Fail(_)) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The slice's entities this constraint re-validates, ascending: touched
    /// nodes, or touched relationships plus — for the endpoint-label kinds —
    /// the relationships of the type at the checked end of every node that
    /// lost a label. The label/type filter happens in [`Self::visit`].
    fn revalidated_ids(&self, graph: &ExecGraph<'_>, slice: &ValidationSlice) -> Vec<i64> {
        match &self.target {
            // Only a composite constraint skips a node whose edit names none
            // of its keys; a single-key constraint still reports a
            // pre-existing violation to any write touching the node (ADR-0172).
            Target::Node { .. } if self.def.properties.len() > 1 => slice
                .nodes
                .iter()
                .copied()
                .filter(|&id| slice.node_needs_constraint_check(id, &self.def.properties))
                .collect(),
            Target::Node { .. } => slice.nodes.iter().copied().collect(),
            Target::Rel { endpoint } => {
                let mut ids = slice.rels.clone();
                if let Some((end, _)) = endpoint {
                    // The constraint's rel type resolves once for the whole
                    // slice (LABS-801); each label-loss node's adjacency walk
                    // compares interned ids.
                    let types = graph.rel_types(std::slice::from_ref(&self.def.label));
                    for &node in &slice.label_loss {
                        graph.for_each_neighbor_resolved(node, end.direction(), &types, |rel| {
                            ids.insert(rel);
                        });
                    }
                }
                ids.into_iter().collect()
            }
        }
    }

    fn visit(&self, graph: &ExecGraph<'_>, id: i64) -> Visit {
        match &self.target {
            Target::Node { enforced } => self.visit_node(graph, id, enforced.as_deref()),
            Target::Rel { endpoint } => self.visit_rel(graph, id, endpoint.as_ref()),
        }
    }

    fn visit_node(&self, graph: &ExecGraph<'_>, id: NodeId, enforced: Option<&str>) -> Visit {
        if graph.node_has_label(id, &self.def.label) != Some(true) {
            return Visit::Skip;
        }
        note_inspect();
        if let Some(enforced) = enforced {
            if graph.node_has_label(id, enforced) != Some(true) {
                return Visit::Fail(node_label_error(&self.def.label, enforced));
            }
        }
        self.check_values(
            EntityKind::Node,
            id,
            self.values_or_null(|key| graph.node_prop(id, key)),
        )
    }

    fn visit_rel(
        &self,
        graph: &ExecGraph<'_>,
        id: RelId,
        endpoint: Option<&(Endpoint, String)>,
    ) -> Visit {
        if graph
            .rel_type(id)
            .is_none_or(|rel_type| rel_type != self.def.label)
        {
            return Visit::Skip;
        }
        note_inspect();
        if let Some((end, enforced)) = endpoint {
            if let Some(failure) = self.endpoint_violation(graph, id, *end, enforced) {
                return Visit::Fail(failure);
            }
        }
        self.check_values(
            EntityKind::Relationship,
            id,
            self.values_or_null(|key| graph.rel_prop(id, key)),
        )
    }

    /// The endpoint-label failure of relationship `id`, when its `end` node
    /// is readable and lacks `enforced`; an unresolved endpoint raises none.
    fn endpoint_violation(
        &self,
        graph: &ExecGraph<'_>,
        id: RelId,
        end: Endpoint,
        enforced: &str,
    ) -> Option<RuleFailure> {
        let node = end.pick(graph.rel_ends(id)?);
        if graph.node_has_label(node, enforced) != Some(false) {
            return None;
        }
        // `Some(false)` above means the node is readable, so its labels are.
        let found = graph
            .node_labels(node)
            .expect("a node whose label test answered has labels");
        Some(endpoint_label_error(
            &self.def.label,
            end,
            enforced,
            id,
            &found,
        ))
    }

    /// The constrained values read through `prop`, a missing one as `Null`.
    fn values_or_null(&self, prop: impl Fn(&str) -> Option<Value>) -> Vec<Value> {
        self.def
            .properties
            .iter()
            .map(|key| prop(key).unwrap_or(Value::Null))
            .collect()
    }

    /// The required check, then the property-type check (on the first
    /// constrained property), in the full scan's order.
    fn check_values(&self, entity: EntityKind, id: i64, values: Vec<Value>) -> Visit {
        if self.kind.enforces_property_presence() && values.iter().any(Value::is_null) {
            return Visit::Fail(requires_error(&self.def.name));
        }
        if let Some(ty) = &self.property_type {
            if let Some(value) = values
                .first()
                .filter(|value| !crate::eval::value_matches_type(value, ty))
            {
                return Visit::Fail(property_type_error(self.def, entity, id, value));
            }
        }
        Visit::Pass(values)
    }

    /// A tuple takes part in uniqueness only when every value is non-null.
    fn unique_tuple(&self, values: &[Value]) -> bool {
        self.kind.enforces_uniqueness() && values.iter().all(|value| !value.is_null())
    }

    /// The smallest conflict partner of each touched tuple, in the tuples'
    /// order:
    /// one probe per entity, run only once the caller asks for it. Nodes
    /// and relationships share the probe (ADR-0172 §3, ADR-0185); the loop
    /// samples the statement's cancellation token per candidate
    /// (ADR-0111).
    fn partners<'s>(
        &'s self,
        graph: &'s ExecGraph<'_>,
        tuples: &'s [(i64, Vec<Value>)],
    ) -> impl Iterator<Item = Result<(i64, Option<i64>)>> + 's {
        tuples.iter().map(|(x, values)| {
            self.smallest_partner(graph, tuples, *x, values)
                .map(|p| (*x, p))
        })
    }

    /// The smallest live entity other than `x` of the constraint's label or
    /// type whose constrained tuple equals `values` (ADR-0172 §3,
    /// ADR-0185): the overlay's one uniqueness probe (ADR-0765), each
    /// candidate counted and verified here.
    ///
    /// `tuples` is the slice's own collected tuples, ascending by id: a
    /// candidate among them is verified against its collected tuple rather
    /// than by re-reading its properties — the same verdict, since it was
    /// read at this boundary — so a composite whose probe bucket is mostly
    /// the slice itself costs one comparison per candidate.
    fn smallest_partner(
        &self,
        graph: &ExecGraph<'_>,
        tuples: &[(i64, Vec<Value>)],
        x: i64,
        values: &[Value],
    ) -> Result<Option<i64>> {
        let key = UniqueKey::of(self.def);
        let mut smallest: Option<i64> = None;
        for y in graph.unique_candidates(key, x, values) {
            graph.cancel_tick()?;
            note_inspect();
            let holds = match tuples.binary_search_by_key(&y, |(id, _)| *id) {
                Ok(at) => tuples_equal(values, &tuples[at].1),
                Err(_) => graph.holds_unique_tuple(key, y, values),
            };
            if holds {
                smallest = Some(smallest.map_or(y, |s| s.min(y)));
            }
        }
        Ok(smallest)
    }

    /// Full re-validation over every live entity of the label/type in
    /// ascending id order, first failure wins (ADR-0172 §5). Uniqueness
    /// buckets tuples by key; a tuple conflicts only with an earlier tuple
    /// of its own bucket that is `eq_non_null` on every component.
    /// Answers the first rule failure with the element it failed at;
    /// the scan's control errors (cancellation, the workspace charge)
    /// return through `Err`.
    fn first_failure(&self, graph: &ExecGraph<'_>) -> Result<Option<(i64, RuleFailure)>> {
        let ids = match self.target {
            Target::Node { .. } => graph.live_node_ids_with_label(&self.def.label),
            Target::Rel { .. } => graph.live_rel_ids_of_type(&self.def.label),
        };
        // The id list is owned workspace proportional to the constrained
        // label's or type's cardinality: charged to the statement's (or the
        // commit's) ledger for the scan's duration, so a small pool refuses
        // the scan with the resource error instead of holding it
        // unmetered (ADR-0463, ADR-0555). A no-op while admission is off.
        let _ids_charge = relate_core::tokens::WorkspaceCharge::retain_with(|| {
            (ids.len() as u64).saturating_mul(std::mem::size_of::<i64>() as u64)
        })?;
        let mut buckets: HashMap<Vec<GroupKey>, Vec<Vec<Value>>> = HashMap::new();
        for id in ids {
            graph.cancel_tick()?;
            let values = match self.visit(graph, id) {
                Visit::Skip => continue,
                Visit::Fail(error) => return Ok(Some((id, error))),
                Visit::Pass(values) => values,
            };
            if !self.unique_tuple(&values) {
                continue;
            }
            // A NaN-bearing tuple has no key: it equals nothing.
            let Some(key) = tuple_key(&values) else {
                continue;
            };
            // A bucket holds key-equal tuples only: past its first entry,
            // only tuples with nulls inside lists or maps (key-equal but
            // never `eq_non_null`) can join it, so this is no label scan.
            let bucket = buckets.entry(key).or_default();
            if bucket.iter().any(|earlier| tuples_equal(earlier, &values)) {
                return Ok(Some((id, RuleFailure::unique(self.def))));
            }
            bucket.push(values);
        }
        Ok(None)
    }

    /// The plain full re-validation: rule failures returned as raised.
    fn recheck(&self, graph: &ExecGraph<'_>) -> Result<()> {
        match self.first_failure(graph)? {
            Some((_, failure)) => Err(failure.into_error()),
            None => Ok(()),
        }
    }
}

/// Parse a constraint's stored property-type rendering (the canonical
/// `render_canon` string persisted on the constraint definition) back into
/// the structured type, once per constraint validation. Values are matched
/// against the result typed, via `eval::value_matches_type` — never with
/// string heuristics. An unparseable string yields `None`; callers fail
/// closed.
fn parse_constraint_type(ty: &str) -> Option<TypeExpr> {
    relate_parser::type_normalize::parse_canon_type_str(constraint_type_text(ty))
        .map(|ty| relate_front::lower_type_expr(&ty))
}

/// The type part of a stored property-type string. A graph-type-derived
/// string carries its `DEFAULT ON COMMIT <value>` suffix after the type; the
/// check validates the type prefix and ignores the suffix (the default is
/// applied before this check ever runs), and so does the message that names
/// the required type.
fn constraint_type_text(ty: &str) -> &str {
    ty.split_once(crate::graph_type::DEFAULT_ON_COMMIT_SEPARATOR)
        .map_or(ty, |(ty, _)| ty)
        .trim()
}

/// The property-index keys of a constrained tuple; `None` when a value
/// contains a NaN, so the tuple can equal nothing.
fn tuple_key(values: &[Value]) -> Option<Vec<GroupKey>> {
    values.iter().map(GroupKey::for_property_index).collect()
}

/// Where the full scan raises `x`'s uniqueness conflict: at the later id of
/// a conflicting pair — `x` itself when a partner precedes it, otherwise
/// its smallest partner (ADR-0172 §6).
fn conflict_position(x: i64, smallest_partner: Option<i64>) -> Option<i64> {
    smallest_partner.map(|y| y.max(x))
}

// The validation errors, byte-identical to the full scan's (ADR-0172 §6).
// The uniqueness violation is the typed `Error::UniquenessViolation`
// variant, constructed via `Error::uniqueness_violation` at the raise
// sites: the violated constraint's name travels as data, never as text to
// parse back — consumers match the variant, never the rendered message.

fn requires_error(name: &str) -> RuleFailure {
    RuleFailure::Semantic(format!(
        "ConstraintValidationFailed: `{name}` requires properties"
    ))
}

/// `def`'s property type rejecting `value` on entity `id`. `def` always
/// carries the type here: the check only runs when the stored type parsed.
fn property_type_error(
    def: &ConstraintDef,
    entity: EntityKind,
    id: i64,
    value: &Value,
) -> RuleFailure {
    RuleFailure::Semantic(
        PropertyTypeViolation {
            constraint: def.name.clone(),
            entity,
            id,
            label: def.label.clone(),
            property: def
                .properties
                .first()
                .expect("a property type constraint names a property")
                .clone(),
            required: constraint_type_text(
                def.property_type
                    .as_deref()
                    .expect("a property type failure has a declared type"),
            )
            .to_string(),
            actual: relate_core::property_value_type_name(value),
        }
        .message(),
    )
}

/// A stored property-type rendering that no longer parses: the constraint
/// cannot be checked, so validation fails closed.
fn unparseable_property_type_error(name: &str) -> RuleFailure {
    RuleFailure::Semantic(format!(
        "ConstraintValidationFailed: `{name}` property type"
    ))
}

fn node_label_error(label: &str, enforced: &str) -> RuleFailure {
    RuleFailure::Execution(format!(
        "ConstraintValidationFailed: node with label {label} must also have label {enforced}"
    ))
}

/// The endpoint-label failure's message: the relationship type, which end
/// lacks the enforced label, the relationship's id and the labels the
/// endpoint node does carry — enough to find the offending edge. The one
/// spelling both the validator and its full-scan oracle raise.
fn endpoint_label_message(
    rel_type: &str,
    end: Endpoint,
    enforced: &str,
    rel_id: RelId,
    found: &[String],
) -> String {
    let found = if found.is_empty() {
        "no labels".to_string()
    } else {
        format!("labels {}", found.join(", "))
    };
    format!(
        "ConstraintValidationFailed: endpoint label presence verification failed: expected {enforced} \
         on the {} node of relationship type {rel_type} (relationship id {rel_id}; the node has {found})",
        end.noun()
    )
}

fn endpoint_label_error(
    rel_type: &str,
    end: Endpoint,
    enforced: &str,
    rel_id: RelId,
    found: &[String],
) -> RuleFailure {
    RuleFailure::Execution(endpoint_label_message(
        rel_type, end, enforced, rel_id, found,
    ))
}

/// A stored kind tag `ConstraintType::from_str` rejects fails closed
/// rather than leaving the constraint neither required nor unique.
fn unknown_kind_error(name: &str, reason: &str) -> Error {
    Error::semantic(ConstraintType::unknown_kind_message(name, reason))
}

#[cfg(test)]
mod tests;
