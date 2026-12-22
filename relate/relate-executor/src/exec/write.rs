//! `SET`/`REMOVE`/`DELETE` write clauses.

use std::collections::BTreeMap;
use std::sync::Arc;

use relate_core::{is_virtual_id, Error, NodeId, RelId, Result, Value};
use relate_ir::{Expr, LabelsFunctionOp, RemoveItem, SetItem};
use relate_names::SmallName;

use crate::eval::{dynamic_label_names, dynamic_property_key, eval, resolve_write_labels};
use crate::graph::EntityId;
use crate::overlay::ExecGraph;
use crate::row::Row;

use crate::props::{admit_props, prepare_property_value, NullPolicy};

/// CIP-241: SET resolves every RHS value, dynamic key, label list, and
/// target against the *pre-clause* state first, then applies the
/// assignments in order. A dynamic target must not observe an earlier
/// assignment in the same SET clause (verified on Neo4j 2026.09.0:
/// `SET n['x']=n.y, n['y']=n.x` on {x:0, y:1} yields x=1, y=0).
///
/// Within one item, the *target* resolves before the item's payload —
/// the RHS value, map source, or label list — and a null target drops
/// the item without evaluating any of it: Neo4j skips the whole
/// right-hand side of a SET on a null entity (`OPTIONAL MATCH
/// (n:Person {name:'nobody'}) SET n.age = 1/0` returns, it does not
/// divide by zero), so the payload's own errors never surface for that
/// row. A *present* target still evaluates the payload exactly as
/// before. The dynamic property key is the one payload-position
/// exception: it belongs to the target, so it resolves even on a null
/// entity and a wrong-typed key raises its type error there exactly as
/// on a present one (REL8-2780).
///
/// The resolve and apply halves are separate (and `pub(crate)`) so a
/// composing arm can patch between them — REMOVE's own resolve half
/// (`resolve_removes`) is the other producer of [`ResolvedWrite`], sharing
/// this one apply half; the merge `ON CREATE` arm is the one composer
/// (ADR-0695). `row` is read-only (stellar F-5-5): neither [`resolve_sets`]
/// nor [`apply_resolved_writes`] mutates the driving row, so this and
/// [`apply_removes`] now state the same one capability — a reader
/// comparing [`exec_set`](super::clause_arms::exec_set) and
/// [`exec_remove`](super::clause_arms::exec_remove) side by side sees
/// neither write clause can mutate the row it iterates.
pub(crate) fn apply_sets(
    graph: &ExecGraph<'_>,
    row: &Row,
    items: &[SetItem],
    params: &BTreeMap<String, Value>,
) -> Result<()> {
    let resolved = resolve_sets(graph, row, items, params)?;
    apply_resolved_writes(graph, resolved);
    Ok(())
}

/// Resolve a label-write target (via [`resolve_label_write`], the one
/// resolve step for every label arm of [`resolve_sets`] and
/// [`resolve_removes`]) to the live [`NodeId`] it names: every rejection
/// the target can earn is decided *here*, where the target's value is
/// still visible, so [`apply_label_verb`] receives a node already known
/// live and need not re-check or re-fail (REL8-2581 round-3 review, F-1-3)
/// — the same resolve/apply split [`resolve_entity`] keeps for the
/// property arms.
///
/// A value that is not a node — a relationship, a scalar, a container, a
/// path — is the one runtime rejection the reference reports per row
/// (REL8-2781; live 2026.10.1, probed: `Expected to find a node but found
/// Long(1) instead`, `Neo.ClientError.Statement.TypeError`, `REMOVE`
/// identical), the found value rendered by the canonical pretty printer
/// live's own sentence embeds ([`Value::pretty_print`] — `Long(1)`,
/// `String("s")`, `Map{a -> Long(1)}`, a relationship's bare `-[<id>]-`).
/// The resolver therefore owns the value match itself instead of reading
/// the entity half through [`resolve_entity`]: the shared resolver drops
/// the value this rejection must name, and its shape-classed policy
/// ([`TargetReject`]) is the property and map arms' — the label arms are
/// unconditionally the runtime family. The compile-time half of the
/// reference's split never reaches this resolver: a statically-known
/// non-node target (a projected literal, a typed UNWIND/FOR element, a
/// relationship, path, list or map binding) is the planner's gate
/// (REL8-2781), so what arrives here is the runtime half by construction.
/// The `SET labels(x) = …` family has no reference behavior to mirror
/// (live has no such syntax, probed), so it answers through this one
/// shared resolver like its static sibling.
///
/// The CIP-257 virtual-node guard is deliberately this resolver's own,
/// not a rule of [`resolve_entity`]: labeling needs a *live* store
/// entry, so a virtual node (negative id — `is_virtual_id`, "Write
/// behavior on virtual entities") fails with "Unable to load NODE" here,
/// while a property write to one stays the store no-op the property
/// verbs define. A node an earlier clause of the same statement deleted
/// (through any alias) fails with the same `DeletedEntityAccess` token a
/// deleted read raises (`relate_core::Error::deleted_entity_access`, also
/// used by `crate::eval::entity_access::reject_deleted_access`): live rejects a
/// label SET/REMOVE on it (EntityNotFound), unlike a property write,
/// which both engines keep accepting as a no-op — so this guard sits
/// only in the label arms, never in the property targets
/// [`resolve_entity`] resolves. A null target yields `None`, same as
/// [`resolve_entity`].
///
/// "Deleted" here is [`ExecGraph::is_deleted_node`]'s own scope: the
/// current write batch's scratch (`PerBatchState::deleted_nodes`), not
/// the whole statement — a `CALL { … } IN TRANSACTIONS` arm's batch
/// boundary commits (and clears the scratch) before its next batch runs,
/// so this guard only ever sees a delete from a clause in the *same*
/// batch.
fn resolve_label_target(
    graph: &ExecGraph<'_>,
    row: &Row,
    target: &Expr,
    params: &BTreeMap<String, Value>,
) -> Result<Option<NodeId>> {
    match eval(graph, row, target, params)? {
        Value::Null => Ok(None),
        Value::Node(n) if is_virtual_id(n.id) => Err(Error::execution("Unable to load NODE")),
        Value::Node(n) if graph.is_deleted_node(n.id) => Err(Error::deleted_entity_access(
            "cannot set or remove labels on a deleted node",
        )),
        Value::Node(n) => Ok(Some(n.id)),
        // Every other value — a relationship included — joins the one
        // runtime sentence: the same per-row rejection the reference
        // raises, the found value named in it.
        value => Err(expected_node_but_found(&value)),
    }
}

/// The label arms' one runtime rejection (REL8-2781): the reference's
/// sentence with the found value rendered by the canonical pretty
/// printer ([`Value::pretty_print`], the rendering live's own message
/// embeds), so the executor's answer and the reference's carry the same
/// class, phase and wording.
fn expected_node_but_found(value: &Value) -> Error {
    Error::ty(format!(
        "Expected to find a node but found {} instead",
        value.pretty_print()
    ))
}

/// Resolve one label write item's target into its [`ResolvedWrite`] item,
/// spelled once for the four label arms (`SET n:L`, `SET LABEL(n) = …`,
/// `REMOVE n:L`) across [`resolve_sets`] and [`resolve_removes`] (stellar
/// F-3-3): a null target drops the item — and *before* the label payload
/// resolves (`labels` runs only on a resolved target, the whole-RHS skip
/// every SET arm shares, REL8-2596) — so the caller's `extend` over the
/// `Option` is the whole push: a skipped item contributes nothing.
fn resolve_label_write(
    graph: &ExecGraph<'_>,
    row: &Row,
    target: &Expr,
    params: &BTreeMap<String, Value>,
    labels: impl FnOnce() -> Result<Vec<String>>,
    op: LabelsFunctionOp,
) -> Result<Option<ResolvedWrite>> {
    let Some(id) = resolve_label_target(graph, row, target, params)? else {
        return Ok(None);
    };
    Ok(Some(ResolvedWrite::LabelsFunction(id, labels()?, op)))
}

/// The one label-write verb dispatch, spelled once for every
/// [`ResolvedWrite::LabelsFunction`] [`apply_resolved_writes`] applies (SET's
/// three ops and REMOVE's [`LabelsFunctionOp::Remove`] alike): the node is
/// already known live by [`resolve_label_target`], so this runs the
/// labeled verb directly and cannot fail.
fn apply_label_verb(graph: &ExecGraph<'_>, id: NodeId, op: LabelsFunctionOp, labels: Vec<String>) {
    match op {
        LabelsFunctionOp::Extend => graph.add_labels(id, &labels),
        LabelsFunctionOp::Remove => graph.remove_labels(id, &labels),
        LabelsFunctionOp::Overwrite => graph.set_labels(id, &labels),
    }
}

/// The one non-entity write-target rejection of the property and map
/// arms (`SET x.p`, `REMOVE x.p`, `SET x = m`, `SET x += m`), so those
/// arms cannot answer different classes. The label arms left this family
/// (REL8-2781): their targets are the runtime `TypeError` unconditionally
/// (`resolve_label_target`), mirroring the reference's per-row rejection.
///
/// The reference engine splits by target shape: a *general target
/// expression* (`SET (CASE … END).p`) is a compile-time SyntaxError-class
/// type mismatch (live-verified 2026.09; the corpus pins it in
/// `Set.feature` "An assignment target expression that is an integer is a
/// semantic error"), while a *variable-rooted* target — a bare variable,
/// `n.k`, or a container-index chain (`SET n[x][y]`) whose inner index
/// evaluates to a non-entity — is the runtime 22G03-family type error
/// (CIP-131 [15]/[16]). The shape is decided at resolution
/// ([`TargetReject::classify`], read by [`resolve_entity`]), where the
/// target expression is still visible; the apply step carries only the
/// resolved entity.
fn non_entity_target(err: &'static str, reject: TargetReject) -> Error {
    match reject {
        TargetReject::Runtime => Error::ty(err),
        TargetReject::Static => Error::syntax(err),
    }
}

/// How a property- or map-shaped write target's non-entity rejection is
/// classed (REL8-1813). Live splits the two shapes: a *general target
/// expression* (`SET (CASE … END).p`) is the pinned compile-time
/// SyntaxError-class mismatch (`Set.feature` "An assignment target
/// expression that is an integer is a semantic error"), while a
/// *variable-rooted* target — a bare variable, `n.k`, or a container-index
/// chain like `n[x][y]` whose inner index evaluates to a non-entity — is
/// the runtime 22G03-family type error (live 2026.10: `UNWIND [42] AS x
/// SET x = {a:1}` fails per row with the 22N27 runtime family, the same
/// firing a property target gets). The shape is visible only at
/// resolution, so [`resolve_entity`] raises the rejection there and the
/// apply step receives a typed entity. The property arm
/// ([`resolve_property_target`]) and the map arms ([`resolve_map_write`])
/// read the class from the target's shape; the label arms read none of
/// it — their targets are the runtime family unconditionally (REL8-2781,
/// `resolve_label_target`), so this classification is the property and
/// map arms' own.
#[derive(Clone, Copy)]
pub(crate) enum TargetReject {
    /// A general target expression: the pinned SyntaxError class.
    Static,
    /// A variable-rooted target: the runtime type error live reports.
    Runtime,
}

impl TargetReject {
    /// The class a non-entity rejection of this target shape carries.
    fn classify(target: &Expr) -> Self {
        // The front end's one root-variable walk decides the shape: a
        // target rooted in a variable (`n`, `n.k`, `n[x][y]`) is the
        // runtime shape, a general expression (`(CASE … END).p`,
        // `(1).p`) the pinned static one.
        if relate_ir::root_variable(target).is_some() {
            TargetReject::Runtime
        } else {
            TargetReject::Static
        }
    }
}

/// The resolved form of one write item — SET's and REMOVE's shared shape
/// (stellar round-3 review, F-3-1: the two resolved enums and apply loops
/// doubled one concept — `REMOVE n.k` is `Prop(entity, key, Value::Null)`,
/// `REMOVE n:L` is `LabelsFunction(id, labels, Remove)` — so
/// [`resolve_removes`] now produces this same type and both clauses share
/// one apply half, [`apply_resolved_writes`]). The seam a composing arm (the
/// merge `ON CREATE` arm, ADR-0695) patches between the halves.
pub(crate) enum ResolvedWrite {
    /// `SET n = <map>` -- full property replacement.
    ReplaceAllProps(EntityId, BTreeMap<String, Value>),
    /// `SET n.k = v` / `SET n[expr] = v` with the key pre-resolved; also
    /// `REMOVE n.k` / `REMOVE n[expr]`, resolved with `Value::Null`.
    Prop(EntityId, String, Value),
    /// `SET n += <map>`.
    MergeMap(EntityId, BTreeMap<String, Value>),
    /// `SET LABEL(n) = ...` (CIP-162 dynamic labels) and `SET n:Label`
    /// (op [`LabelsFunctionOp::Extend`]); also `REMOVE n:Label` (op
    /// [`LabelsFunctionOp::Remove`]). The target is a [`NodeId`], not an
    /// [`EntityId`]: `resolve_label_target` has already rejected every
    /// other shape (relationship, virtual, deleted).
    LabelsFunction(NodeId, Vec<String>, LabelsFunctionOp),
}

impl ResolvedWrite {
    /// The entity a property item writes; `None` for a label item.
    fn property_target(&self) -> Option<EntityId> {
        match self {
            ResolvedWrite::ReplaceAllProps(entity, _)
            | ResolvedWrite::Prop(entity, _, _)
            | ResolvedWrite::MergeMap(entity, _) => Some(*entity),
            ResolvedWrite::LabelsFunction(..) => None,
        }
    }
}

/// Resolve a write item's target expression to the entity id it names,
/// raising the non-entity rejection *here*, where the target's shape is
/// still visible — so the class is decided once, by the shape
/// ([`TargetReject`]), and the apply step carries a typed entity and no
/// policy. A null target yields `None` (Cypher's null-tolerant write: the
/// payload is dropped), and a non-entity value fails with the caller's
/// message under the caller's class.
fn resolve_entity(
    graph: &ExecGraph<'_>,
    row: &Row,
    entity: &Expr,
    err: &'static str,
    reject: TargetReject,
    params: &BTreeMap<String, Value>,
) -> Result<Option<EntityId>> {
    match eval(graph, row, entity, params)? {
        Value::Null => Ok(None),
        Value::Node(n) => Ok(Some(EntityId::Node(n.id))),
        Value::Relationship(r) => Ok(Some(EntityId::Rel(r.id))),
        _ => Err(non_entity_target(err, reject)),
    }
}

/// Resolve one write item's `n.k` / `n[expr]` property target against the
/// pre-clause state (CIP-241). The entity is evaluated first; a null
/// entity yields no target (`None`) and the item's payload is dropped
/// with it — but the *dynamic key* still resolves: the key belongs to
/// the target, not to the skipped right-hand side, so a wrong-typed key
/// raises its type error on a null target exactly as on a present one
/// (REL8-2780, the reference engine's order). The key is the static name
/// for `n.k`, the validated runtime value for `n[expr]`. Any other target
/// shape fails with the caller's own expected-property error. Shared by
/// SET and REMOVE so both clauses observe identical target semantics.
fn resolve_property_target(
    graph: &ExecGraph<'_>,
    row: &Row,
    target: &Expr,
    err: &'static str,
    params: &BTreeMap<String, Value>,
) -> Result<Option<(EntityId, String)>> {
    /// How a property target's key resolves: the static name (`n.k`) or
    /// the runtime expression (`n[expr]`).
    enum KeySource<'a> {
        Static(&'a SmallName),
        Dynamic(&'a Expr),
    }
    let (expr, key) = match target {
        Expr::Property { expr, key, .. } => (expr, KeySource::Static(key)),
        Expr::DynamicProperty { expr, key } => (expr, KeySource::Dynamic(key)),
        _ => return Err(Error::ty(err)),
    };
    let entity = resolve_entity(
        graph,
        row,
        expr,
        err,
        TargetReject::classify(target),
        params,
    )?;
    let key = match key {
        // The property key renders once, at the write it names. A
        // dynamic key renders even when the entity resolved to null:
        // the null-entity skip drops the item's payload, never the
        // target's own key (REL8-2780).
        KeySource::Static(key) => key.to_string(),
        KeySource::Dynamic(key) => dynamic_property_key(eval(graph, row, key, params)?)?,
    };
    Ok(entity.map(|entity| (entity, key)))
}

/// An entity value's current properties: refreshed from the graph when the
/// entity is still live there, otherwise the snapshot the value carries.
/// `None` for non-entity values.
fn current_properties(graph: &ExecGraph<'_>, value: &Value) -> Option<BTreeMap<String, Value>> {
    match value {
        Value::Node(n) => Some(match graph.node(n.id) {
            // The live node is freshly built, so its property map is uniquely
            // owned and moves out. A deleted node's snapshot map is shared.
            // `SET n = map` still wants the Cypher map type.
            Some(live) => Arc::unwrap_or_clone(live.into_properties()).into(),
            None => (*n.properties()).clone().into(),
        }),
        Value::Relationship(r) => Some(match graph.rel(r.id) {
            Some(live) => Arc::unwrap_or_clone(live.into_properties()).into(),
            None => (*r.properties()).clone().into(),
        }),
        _ => None,
    }
}

/// The two SET map forms: `=` replaces every property, `+=` merges. The
/// form owns everything the arms differ by — the entry null policy
/// ([`NullPolicy`]) and the expected-map error text — one table
/// ([`SetMapForm::rules`]), so the two can never disagree.
#[derive(Clone, Copy)]
enum SetMapForm {
    Replace,
    Merge,
}

/// What one [`SetMapForm`] decides, read from the one table
/// ([`SetMapForm::rules`]): the entry null semantics
/// [`set_map_source`] applies, and the two facts [`resolve_map_write`]
/// needs once the map is admitted — the target's expected-shape error and
/// which [`ResolvedWrite`] variant the form resolves to (stellar F-5-2:
/// kept out of `resolve_sets`'s `ReplaceAll`/`MergeMap` arms, which
/// differed only by these two facts).
struct SetMapRules {
    /// The null-*entry* policy of the admission walk: `=` stores no null;
    /// `+=` keeps it — it records the key's removal (`merge_properties_*`
    /// runs it through the set verb).
    nulls: NullPolicy,
    /// The expected-map error text of the form.
    expected_map_error: &'static str,
    /// The form's target-shape error, raised when the target expression
    /// is not a node or relationship.
    target_error: &'static str,
    /// The [`ResolvedWrite`] variant the form resolves an admitted map to.
    resolved: fn(EntityId, BTreeMap<String, Value>) -> ResolvedWrite,
}

impl SetMapForm {
    /// The one match over the form vocabulary.
    fn rules(self) -> SetMapRules {
        match self {
            SetMapForm::Replace => SetMapRules {
                nulls: NullPolicy::Drop,
                expected_map_error: "SET all properties requires a map",
                target_error: "SET map target must be a node or relationship",
                resolved: ResolvedWrite::ReplaceAllProps,
            },
            SetMapForm::Merge => SetMapRules {
                nulls: NullPolicy::Keep,
                expected_map_error: "+= requires a map",
                target_error: "+= target must be a node or relationship",
                resolved: ResolvedWrite::MergeMap,
            },
        }
    }
}

/// One SET map item's source coercion and admission, spelled once for the
/// `=` and `+=` arms of [`resolve_sets`]: a Cypher map is the raw admission
/// input, an entity-shaped value re-reads its current properties as the
/// map (the openCypher TCK's `ON MATCH SET r = a` copy scenarios pin this;
/// live Neo4j 2026 rejects it, so the engine keeps the TCK floor), and
/// anything else — a null source included, for both forms — fails with
/// the form's expected-map error. The [`SetMapForm`] owns the entry null
/// semantics via the [`NullPolicy`] [`admit_props`] applies, so `=` and
/// `+=` differ by exactly the form.
fn set_map_source(
    graph: &ExecGraph<'_>,
    v: Value,
    form: SetMapForm,
) -> Result<BTreeMap<String, Value>> {
    let rules = form.rules();
    let not_a_map = || Error::ty(rules.expected_map_error);
    let raw = match v {
        // By value: a uniquely-owned map Arc unwraps into the raw map
        // (zero-copy) instead of deep-cloning through a borrowed Value.
        Value::Map(m) => BTreeMap::from(Arc::unwrap_or_clone(m)),
        v => current_properties(graph, &v).ok_or_else(not_a_map)?,
    };
    admit_props(raw, rules.nulls)
}

/// Resolve one SET map item (`SET n = <map>` / `SET n += <map>`) to its
/// [`ResolvedWrite`]: resolve the target (a null target drops the item
/// before the map expression runs — the whole-RHS skip every SET arm
/// shares, REL8-2596), evaluate the source, admit it through the form's
/// rules ([`set_map_source`]), and pair them through
/// [`SetMapRules::resolved`] — the one body [`resolve_sets`]'s
/// `ReplaceAll`/`MergeMap` arms both drove by hand (stellar F-5-2). A null
/// target yields `None`, same as every other write target.
fn resolve_map_write(
    graph: &ExecGraph<'_>,
    row: &Row,
    target: &Expr,
    form: SetMapForm,
    value: &Expr,
    params: &BTreeMap<String, Value>,
) -> Result<Option<ResolvedWrite>> {
    let rules = form.rules();
    let Some(entity) = resolve_entity(
        graph,
        row,
        target,
        rules.target_error,
        TargetReject::classify(target),
        params,
    )?
    else {
        return Ok(None);
    };
    let val = eval(graph, row, value, params)?;
    let map = set_map_source(graph, val, form)?;
    Ok(Some((rules.resolved)(entity, map)))
}

/// Resolve one `SET n.k = v` / `SET n[expr] = v` property item — the
/// property arm's own resolver, the sibling of [`resolve_map_write`] and
/// [`resolve_label_write`]: the target resolves first (entity, then key —
/// a null target drops the item before the right-hand side runs, the
/// whole-RHS skip every SET arm shares, REL8-2596), then the value is
/// evaluated, validated and normalized, and the pair wraps into the
/// [`ResolvedWrite::Prop`] the one apply half applies. The caller's
/// `extend` over the `Option` is the whole push.
fn resolve_property_write(
    graph: &ExecGraph<'_>,
    row: &Row,
    target: &Expr,
    err: &'static str,
    value: &Expr,
    params: &BTreeMap<String, Value>,
) -> Result<Option<ResolvedWrite>> {
    let Some((entity, key)) = resolve_property_target(graph, row, target, err, params)? else {
        return Ok(None);
    };
    // Every property target stores the single value (validated and
    // normalized — a mixed int/float list stores as floats). Null
    // transparency is the callee's contract (ADR-0339), so no per-site
    // null guard.
    let val = prepare_property_value(eval(graph, row, value, params)?)?;
    Ok(Some(ResolvedWrite::Prop(entity, key, val)))
}

pub(crate) fn resolve_sets(
    graph: &ExecGraph<'_>,
    row: &Row,
    items: &[SetItem],
    params: &BTreeMap<String, Value>,
) -> Result<Vec<ResolvedWrite>> {
    let mut resolved = Vec::with_capacity(items.len());
    for item in items {
        match item {
            SetItem::Property { target, value } => {
                resolved.extend(resolve_property_write(
                    graph,
                    row,
                    target,
                    "SET expected property",
                    value,
                    params,
                )?);
            }
            SetItem::ReplaceAll { target, value } => {
                // `SET n = <map>` (the front minted the variant where the
                // parser keeps the fact): a map replaces every property,
                // an entity-shaped value re-reads its current properties
                // as the replacement map, null is rejected.
                resolved.extend(resolve_map_write(
                    graph,
                    row,
                    target,
                    SetMapForm::Replace,
                    value,
                    params,
                )?);
            }
            SetItem::MergeMap { target, value } => {
                // `+=`: a null entry survives admission and records the
                // key's removal (see [`SetMapRules::nulls`]).
                resolved.extend(resolve_map_write(
                    graph,
                    row,
                    target,
                    SetMapForm::Merge,
                    value,
                    params,
                )?);
            }
            SetItem::Labels { target, labels } => {
                // `SET n :Label` is exactly LabelsFunction(Extend) — one
                // apply arm instead of two (round-3 review). The label
                // list resolves only on a non-null target (the one
                // whole-RHS order every SET arm shares, REL8-2596).
                resolved.extend(resolve_label_write(
                    graph,
                    row,
                    target,
                    params,
                    || resolve_write_labels(graph, row, params, labels),
                    LabelsFunctionOp::Extend,
                )?);
            }
            SetItem::LabelsFunction { target, value, op } => {
                // The dynamic label list is this arm's right-hand side:
                // it resolves only on a non-null target (REL8-2596).
                resolved.extend(resolve_label_write(
                    graph,
                    row,
                    target,
                    params,
                    || dynamic_label_names(graph, row, params, value),
                    *op,
                )?);
            }
        }
    }
    Ok(resolved)
}

/// Apply every resolved SET or REMOVE item: resolution ([`resolve_sets`],
/// [`resolve_removes`]) is the one fallible step — a relationship-typed
/// label target, a virtual or deleted node, a non-entity property target
/// are all rejected there — so every arm here calls an infallible graph
/// verb and the whole function cannot fail (stellar F-3-5/F-3-6).
///
/// Consecutive property items on one entity are one change of it
/// ([`ExecGraph::with_grouped_writes`], ADR-0765): `SET n.k1 = a, n.k2 = b`
/// is judged by the write-time uniqueness check once, after both land.
pub(crate) fn apply_resolved_writes(graph: &ExecGraph<'_>, resolved: Vec<ResolvedWrite>) {
    let mut items = resolved.into_iter().peekable();
    while let Some(item) = items.next() {
        match item.property_target() {
            Some(entity) => graph.with_grouped_writes(entity, || {
                apply_resolved_write(graph, item);
                while let Some(next) = items.next_if(|next| next.property_target() == Some(entity))
                {
                    apply_resolved_write(graph, next);
                }
            }),
            None => apply_resolved_write(graph, item),
        }
    }
}

/// Apply one resolved SET or REMOVE item.
fn apply_resolved_write(graph: &ExecGraph<'_>, item: ResolvedWrite) {
    match item {
        ResolvedWrite::ReplaceAllProps(entity, map) => graph.replace_properties(entity, map),
        ResolvedWrite::Prop(entity, key, val) => graph.set_property(entity, &key, val),
        ResolvedWrite::MergeMap(entity, map) => graph.merge_properties(entity, &map),
        ResolvedWrite::LabelsFunction(id, labels, op) => apply_label_verb(graph, id, op, labels),
    }
}

/// REMOVE's resolve half: both its item shapes narrow to [`ResolvedWrite`]
/// variants [`apply_resolved_writes`] already applies — `REMOVE n.k` is a
/// property write of `Value::Null`, `REMOVE n:Label` is
/// [`LabelsFunctionOp::Remove`] — so REMOVE shares SET's one resolved
/// model and apply half instead of carrying a second, parallel pair
/// (stellar F-3-1).
pub(super) fn resolve_removes(
    graph: &ExecGraph<'_>,
    row: &Row,
    items: &[RemoveItem],
    params: &BTreeMap<String, Value>,
) -> Result<Vec<ResolvedWrite>> {
    let mut resolved = Vec::with_capacity(items.len());
    for item in items {
        match item {
            RemoveItem::Property { target } => {
                let resolved_target = resolve_property_target(
                    graph,
                    row,
                    target,
                    "REMOVE expected property",
                    params,
                )?;
                if let Some((entity, key)) = resolved_target {
                    resolved.push(ResolvedWrite::Prop(entity, key, Value::Null));
                }
            }
            RemoveItem::Labels { target, labels } => {
                // The same whole-RHS order the SET label arms keep
                // (REL8-2596): the label list resolves only on a
                // non-null target, through the one shared resolver.
                resolved.extend(resolve_label_write(
                    graph,
                    row,
                    target,
                    params,
                    || resolve_write_labels(graph, row, params, labels),
                    LabelsFunctionOp::Remove,
                )?);
            }
        }
    }
    Ok(resolved)
}

/// REMOVE's one per-row entry point, the sibling of [`apply_sets`]: resolve
/// one row's items, then apply them, so a caller that already owns
/// per-row application (the bulk write driver, which runs one row of a
/// budgeted row-space per step) composes `ResolvedWrite`'s resolve/apply
/// split through one named verb instead of by hand (stellar F-4-1).
/// [`exec_remove`](super::clause_arms::exec_remove) does not call this:
/// it stays two-phase across the whole row set, resolving every row
/// before applying any, the guarantee [`apply_sets`]'s per-row loop does
/// not make and REMOVE's dynamic targets rely on (rust-review, round 5).
pub(crate) fn apply_removes(
    graph: &ExecGraph<'_>,
    row: &Row,
    items: &[RemoveItem],
    params: &BTreeMap<String, Value>,
) -> Result<()> {
    let resolved = resolve_removes(graph, row, items, params)?;
    apply_resolved_writes(graph, resolved);
    Ok(())
}

/// The DELETE clause's one delete set (LABS-819): every relationship the
/// clause's resolved values name leaves the graph before any node does,
/// and a node's connectivity is judged by the one `DeleteConnectedNode`
/// policy — [`crate::overlay::ExecGraph::delete_node`] records a node
/// still related, and the write boundary fails the statement when it is
/// still related there (ADR-0760) — with the same
/// [`crate::graph::delete_connected_node_error`] a single-node `DELETE n`
/// and the bulk preflight return, and no path-specific skip.
pub(crate) fn delete_values(graph: &ExecGraph<'_>, values: &[Value], detach: bool) -> Result<()> {
    let mut rels: Vec<RelId> = Vec::new();
    let mut nodes: Vec<NodeId> = Vec::new();
    for value in values {
        collect_delete(value, &mut rels, &mut nodes)?;
    }
    for id in rels {
        graph.delete_rel(id);
    }
    for id in nodes {
        graph.delete_node(id, detach);
    }
    Ok(())
}

/// Fold one resolved DELETE value into the clause's relationship and node
/// sets: the runtime half of the one stated DELETE-target rule
/// (`relate-front`'s `check_delete_expr` doc) — this fold is the
/// single authority on what a *resolved* DELETE value is. Nodes,
/// relationships, paths (both halves), and lists recurse; null is
/// Cypher's no-op; anything else fails with the clause's type error —
/// before anything is deleted, keeping a malformed tail atomic.
fn collect_delete(value: &Value, rels: &mut Vec<RelId>, nodes: &mut Vec<NodeId>) -> Result<()> {
    match value {
        Value::Node(n) => nodes.push(n.id),
        Value::Relationship(r) => rels.push(r.id),
        Value::Path(p) => {
            rels.extend(p.rels.iter().map(|r| r.id));
            nodes.extend(p.nodes.iter().map(|n| n.id));
        }
        Value::Null => {}
        Value::List(xs) => {
            for x in xs.iter() {
                collect_delete(x, rels, nodes)?;
            }
        }
        _ => return Err(Error::ty("DELETE requires nodes, relationships, or paths")),
    }
    Ok(())
}
