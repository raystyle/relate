//! The create-conflict policy of `CREATE INDEX` / `CREATE CONSTRAINT`
//! (ADR-0878): what a blocked create collided on ([`Collision`], [`Holder`])
//! and the one table naming its error class, the [`Gate`] verdict both
//! create gates return, the [`IndexFacts`] the index gate consults, and the
//! index gate itself, and the constraint gate beside it. The create
//! handlers (`catalog_schema`) and the index handlers (`ddl`) both import
//! it, so no collision is named two ways.

use std::collections::BTreeMap;

use relate_catalog::{rule_disposition, ConstraintDef, RuleDisposition};
use relate_core::{Error, Result, Value};
use relate_error::NestedErrorClass;
use relate_model::ConstraintType;
use relate_parser::IndexKind;

use crate::overlay::ExecGraph;
use crate::redo::{backing_constraint_by_name, IndexDetailSpec};

use super::ddl_options::validate_constraint_options;
use super::default_lookup::{effective_index_rules, index_rule_named, EffectiveIndexRule};

/// Append one generated-name list segment: the list's length, then each
/// entry as its byte length followed by its text. Unlike a plain `_` join,
/// this is injective — `[A, B]` and `[A_B]` cannot encode the same string —
/// and prefix-decodable, which is what makes
/// [`IndexFacts::generated_name`] a faithful rendering of the schema
/// identity.
fn push_encoded_list(name: &mut String, parts: &[String]) {
    name.push('_');
    name.push_str(&parts.len().to_string());
    for part in parts {
        name.push('_');
        name.push_str(&part.len().to_string());
        name.push('_');
        name.push_str(part);
    }
}

/// The rule that made an `IF NOT EXISTS` create a no-op, carried out of the
/// gate so the notification detectors read the gate's own verdict instead of
/// re-probing the catalog.
pub(crate) enum ExistingRule {
    /// An index the create would duplicate (by name, legacy encoding, or
    /// schema equivalence).
    Index(EffectiveIndexRule),
    /// An index-backed constraint that already owns the rule: the constraint
    /// an index create's serving pair conflicts with, or the constraint a
    /// constraint create would duplicate. Neither has an index row the
    /// `00NA0` note could render, so no note is emitted; the skip holds.
    Constraint(ConstraintDef),
}

/// The `IF NOT EXISTS` fork every existence probe shares: an existing rule
/// either satisfies the statement (the caller returns the verdict, carrying
/// the rule as evidence) or carries the probe's error.
pub(crate) fn skip_existing(if_not_exists: bool, err: Error, rule: ExistingRule) -> Result<Gate> {
    if if_not_exists {
        Ok(Gate::Skip(rule))
    } else {
        Err(err)
    }
}

/// What holds the name or schema a blocked create ran into (ADR-0878).
#[derive(Clone, Copy)]
pub(crate) enum Holder {
    Index,
    Constraint,
}

/// What a blocked create collided on (ADR-0878): the name together with an
/// equivalent rule, the name alone, or an equivalent rule under another name.
#[derive(Clone, Copy)]
pub(crate) enum Collision {
    SameNameEquivalent,
    SameNameOther,
    OtherNameEquivalent,
}

impl Collision {
    /// The collision of a rule that holds the create's own name: equivalent
    /// when it also covers the same schema, otherwise the name alone.
    pub(crate) fn same_name(equivalent: bool) -> Self {
        if equivalent {
            Self::SameNameEquivalent
        } else {
            Self::SameNameOther
        }
    }
}

/// The one table naming a blocked create's error class from what collided and
/// what holds it (ADR-0878, measured on the reference): both create gates
/// call it, so no collision is named two ways.
pub(crate) fn blocked_create_class(collision: Collision, holder: Holder) -> NestedErrorClass {
    match (collision, holder) {
        (Collision::SameNameEquivalent, _) => NestedErrorClass::EquivalentSchemaRuleAlreadyExists,
        (Collision::SameNameOther, Holder::Index) => NestedErrorClass::IndexWithNameAlreadyExists,
        (Collision::SameNameOther, Holder::Constraint) => {
            NestedErrorClass::ConstraintWithNameAlreadyExists
        }
        (Collision::OtherNameEquivalent, Holder::Index) => NestedErrorClass::IndexAlreadyExists,
        (Collision::OtherNameEquivalent, Holder::Constraint) => {
            NestedErrorClass::ConstraintAlreadyExists
        }
    }
}

/// The blocked-create error for one collision (see [`blocked_create_class`]).
pub(crate) fn blocked_create(collision: Collision, holder: Holder) -> Error {
    Error::semantic(blocked_create_class(collision, holder).as_str())
}

/// The refusal of a constraint create over an existing RANGE index on its
/// own schema: the blocked-create class (the index's own name versus another
/// name, ADR-0878) and the reference's "there already exists an index"
/// sentence, which tells the caller to drop the index first.
pub(crate) fn serving_pair_index_error(def: &ConstraintDef, index_name: &str) -> Error {
    let collision = if index_name == def.name {
        Collision::SameNameOther
    } else {
        Collision::OtherNameEquivalent
    };
    let class = blocked_create_class(collision, Holder::Index);
    let schema_text = if def.relationship {
        format!("()-[:{} {{{}}}]-()", def.label, def.properties.join(", "))
    } else {
        format!("(:{} {{{}}})", def.label, def.properties.join(", "))
    };
    Error::semantic(format!(
        "{}: there already exists an index {schema_text}. A constraint cannot \
         be created until the index has been dropped.",
        class.as_str()
    ))
}

/// Whether an effective index rule is the rule a create would add: the
/// kind-aware detail match, or — for a legacy catalog row with no detail —
/// the node-only legacy range pair. Shared by the same-name classification
/// and the other-name probes so the two cannot disagree on "equivalent".
fn is_equivalent_rule(entry: &EffectiveIndexRule, facts: &IndexFacts) -> bool {
    if entry.detail.is_none() {
        return !facts.relationship
            && matches!(facts.kind, IndexKind::Range)
            && facts.labels.len() == 1
            && crate::redo::holds_index_pair(
                &entry.index,
                &facts.labels[0],
                &facts.properties.join(","),
            );
    }
    entry.detail.as_ref() == Some(&facts.to_detail())
}

/// The create gate's verdict: creation may proceed, or an existing rule
/// satisfied the statement's `IF NOT EXISTS` and the caller returns its rows
/// unchanged. One type for the index and constraint gates; the carried rule
/// is the evidence the notification detectors read.
pub(crate) enum Gate {
    /// Creation may proceed.
    Proceed,
    /// `IF NOT EXISTS` satisfied an existing rule; return the rows unchanged.
    Skip(ExistingRule),
}

/// The `CREATE INDEX` facts the conflict gate consults, independent of the
/// clause that carried them: the catalog `CREATE INDEX` clause and the
/// legacy IR fast path ([`exec_create_index`]) are the two callers, and this
/// is the one conflict policy both obey.
pub(crate) struct IndexFacts {
    pub name: String,
    pub kind: IndexKind,
    pub relationship: bool,
    pub labels: Vec<String>,
    pub properties: Vec<String>,
    pub with_properties: Vec<String>,
    pub if_not_exists: bool,
}

impl IndexFacts {
    /// The catalog clause's facts — every field derived from the clause
    /// exactly once. The caller resolves the effective name (`name`), so the
    /// conflict gate, the creation tail, and the `EXPLAIN` note all read the
    /// same spelling.
    pub(crate) fn from_clause(c: &relate_parser::CreateIndexClause, name: String) -> Self {
        Self {
            name,
            kind: c.kind,
            relationship: c.entity_type == relate_parser::SchemaEntityType::Relationship,
            // Catalog-facing String feeds: the parsed name lists render.
            labels: c.labels.iter().map(|label| label.to_string()).collect(),
            properties: c
                .properties
                .iter()
                .map(|property| property.to_string())
                .collect(),
            with_properties: c
                .with_properties
                .iter()
                .map(|property| property.to_string())
                .collect(),
            if_not_exists: c.if_not_exists,
        }
    }

    /// The name the engine generates when the clause names none — the
    /// catalog clause's `{kind}_index_…` form, stated once for the execution
    /// handler and the `EXPLAIN` note.
    ///
    /// The identity encoded is exactly [`IndexFacts::to_detail`]'s: every
    /// schema Neo4j treats as a distinct rule — the kind, the entity type (a
    /// node and a relationship index on the same label/property are
    /// different schemas), the labels and properties in their written order,
    /// and the VECTOR `WITH` list — gets a distinct name. The `_` join alone
    /// is not injective (`[A, B] + [c]` and `[A] + [B_c]` would collide), so
    /// each list is written as its length followed by length-prefixed
    /// entries, which is prefix-decodable and therefore collision-free.
    pub(crate) fn generated_name(c: &relate_parser::CreateIndexClause) -> String {
        let detail = Self::from_clause(c, String::new()).to_detail();
        let mut name = format!(
            "{}_index_{}",
            detail.kind.display_name().to_ascii_lowercase(),
            if detail.relationship { 'r' } else { 'n' },
        );
        push_encoded_list(&mut name, &detail.labels);
        push_encoded_list(&mut name, &detail.properties);
        if !detail.with_properties.is_empty() {
            name.push_str("_with");
            push_encoded_list(&mut name, &detail.with_properties);
        }
        name
    }

    /// The legacy IR fast path's facts: the node-only, single-label RANGE
    /// index on one property that path models natively.
    pub(crate) fn legacy_range(
        name: String,
        label: String,
        property: String,
        if_not_exists: bool,
    ) -> Self {
        Self {
            name,
            kind: IndexKind::Range,
            relationship: false,
            labels: vec![label],
            properties: vec![property],
            with_properties: Vec::new(),
            if_not_exists,
        }
    }

    /// The `CatalogIndexDetail` redo's index spec — the one clause→detail
    /// derivation, so the same facts are never hand-spelled a second time.
    pub(crate) fn to_detail(&self) -> IndexDetailSpec {
        IndexDetailSpec {
            kind: self.kind.into(),
            relationship: self.relationship,
            labels: self.labels.clone(),
            properties: self.properties.clone(),
            with_properties: self.with_properties.clone(),
        }
    }
}

/// The `CREATE INDEX` conflict policy: duplicate name, the legacy-range
/// equivalence probe, schema equivalence, and the serving-pair conflict. The
/// constraint gate's twin; shape validation stays in `ddl_options`. A skip
/// carries the rule that caused it, so the notification detector reads the
/// gate's own evidence (one policy, not a mirrored probe set).
fn resolve_index_conflict(
    indexes: &[EffectiveIndexRule],
    constraints: &[ConstraintDef],
    facts: &IndexFacts,
) -> Result<Gate> {
    // Index and constraint names share one namespace in Neo4j. An
    // index-backed constraint owns an index under its own name, so
    // `IF NOT EXISTS` treats it as the existing index (a no-op); every other
    // collision -- a constraint with no backing index, or no `IF NOT EXISTS`
    // -- is rejected (live-verified 2026-11-02 on neo4j:2026.09-enterprise).
    if let Some(constraint) = constraints
        .iter()
        .find(|constraint| constraint.name == facts.name)
    {
        let err = blocked_create(Collision::SameNameOther, Holder::Constraint);
        if !constraint.is_index_backed() {
            return Err(err);
        }
        // The backing index carries the constraint's name; the note renders
        // that row when the catalog holds it.
        let existing = match index_rule_named(indexes, &facts.name) {
            Some(entry) => ExistingRule::Index(entry.clone()),
            None => ExistingRule::Constraint(constraint.clone()),
        };
        return skip_existing(facts.if_not_exists, err, existing);
    }
    if let Some(entry) = index_rule_named(indexes, &facts.name) {
        let collision = Collision::same_name(is_equivalent_rule(entry, facts));
        return skip_existing(
            facts.if_not_exists,
            blocked_create(collision, Holder::Index),
            ExistingRule::Index(entry.clone()),
        );
    }
    // An equivalent rule under another name: a legacy catalog row (a restored
    // image carries `index_details` empty, `#[serde(default)]`, and the legacy
    // table is node-only) or a kind-aware detail match — a TEXT index on the
    // same schema is not a RANGE-equivalent rule (live Neo4j allows both).
    if let Some(entry) = indexes
        .iter()
        .find(|entry| is_equivalent_rule(entry, facts))
    {
        // An index-backed constraint owns the index under its own name, so
        // that index's holder is the constraint, not an index of its own.
        let holder = if backing_constraint_by_name(&entry.index.name, constraints).is_some() {
            Holder::Constraint
        } else {
            Holder::Index
        };
        return skip_existing(
            facts.if_not_exists,
            blocked_create(Collision::OtherNameEquivalent, holder),
            ExistingRule::Index(entry.clone()),
        );
    }
    // ADR-0372: the schema-rule conflict is narrowed to serving pairs —
    // only a RANGE index can back a constraint (ADR-0339), so only a RANGE
    // index conflicts with an index-backed constraint on the same
    // entity/label/properties. FULLTEXT/VECTOR/POINT indexes coexist with
    // every constraint: they serve search, not validation, and cannot
    // serve as a backing.
    match constraints.iter().find(|constraint| {
        crate::redo::serving_pair_conflicts(
            crate::redo::ServingPairIndex {
                kind: crate::redo::IndexKindSpec::from(facts.kind),
                relationship: facts.relationship,
                labels: &facts.labels,
                properties: &facts.properties,
            },
            crate::redo::ServingPairConstraint {
                backed: constraint.is_index_backed(),
                relationship: constraint.relationship,
                label: &constraint.label,
                properties: &constraint.properties,
            },
        )
    }) {
        Some(constraint) => skip_existing(
            facts.if_not_exists,
            blocked_create(Collision::OtherNameEquivalent, Holder::Constraint),
            ExistingRule::Constraint(constraint.clone()),
        ),
        None => Ok(Gate::Proceed),
    }
}

pub(crate) fn index_conflict_gate(graph: &ExecGraph<'_>, facts: &IndexFacts) -> Result<Gate> {
    // One catalog capture shared across every probe in the gate.
    let captured = graph.capture_schema()?;
    let indexes = effective_index_rules(&captured);
    resolve_index_conflict(&indexes, &captured.constraints, facts)
}

/// The equivalent-rule skip: a schema-equivalent existing constraint is
/// accepted by `IF NOT EXISTS` and every other form gets the duplicate-schema
/// reply. The rule that caused the skip rides out, so the `00NA0` note reads
/// the gate's own verdict. (ADR-0372's serving-pair range index is *not* a
/// skip: see the unconditional rejection in [`constraint_create_gate`].)
fn equivalent_rule_skip(
    c: &relate_parser::CreateConstraintClause,
    rule: ExistingRule,
) -> Result<Gate> {
    skip_existing(
        c.if_not_exists,
        blocked_create(Collision::OtherNameEquivalent, Holder::Constraint),
        rule,
    )
}

/// The `CREATE CONSTRAINT` conflict policy: the options shape (validated
/// first, like Neo4j's compile-time rules), duplicate name, graph-type
/// dependence, schema equivalence, index-backed conflict, serving-pair
/// conflict, and duplicate index name. One place for the reply texts and
/// the `IF NOT EXISTS` outcomes. The `EXPLAIN` note calls this same gate,
/// so it can never describe a statement the gate rejects.
pub(crate) fn constraint_create_gate(
    graph: &ExecGraph<'_>,
    c: &relate_parser::CreateConstraintClause,
    def: &ConstraintDef,
    constraint_type: ConstraintType,
    params: &BTreeMap<String, Value>,
) -> Result<Gate> {
    validate_constraint_options(graph, c, constraint_type, params)?;
    // One catalog capture shared across every view this gate reads (stored
    // constraints, effective constraints, current graph type, index details,
    // and effective index rules).
    let captured = graph.capture_schema()?;
    if let Some(existing) = captured
        .constraints
        .iter()
        .find(|existing| existing.name == def.name)
    {
        let collision = Collision::same_name(existing.schema_equivalent(def));
        return skip_existing(
            c.if_not_exists,
            blocked_create(collision, Holder::Constraint),
            ExistingRule::Constraint(existing.clone()),
        );
    }
    let constraints = captured.effective_constraints();
    match rule_disposition(&constraints, &def.schema()) {
        // Two outcomes, flat: `IF NOT EXISTS` accepts the existing rule;
        // every other form gets the duplicate-schema reply. The earlier
        // `exists` coexistence exemption was unreachable — the durable
        // catalog gate (`Catalog::insert_constraint`) has always rejected an
        // equivalent schema of any kind — so the two gates now state one
        // policy. The probe runs before the graph-type-dependence rejection:
        // Neo4j treats a `CREATE CONSTRAINT IF NOT EXISTS` whose schema the
        // graph type already derives as a no-op, not a dependence error
        // (live corpus: `GraphTypeAndConstraintCommandCombinations`).
        RuleDisposition::Equivalent(rule) => {
            return equivalent_rule_skip(c, ExistingRule::Constraint(rule.clone()));
        }
        // The same subject and kind with different options (a property-type
        // constraint under another declared type, including the vector
        // forms) is a conflict, never a distinct rule — and `IF NOT EXISTS`
        // does not suppress it.
        RuleDisposition::Conflicts => return Err(Error::semantic("ConstraintConflict")),
        RuleDisposition::New => {}
    }
    if matches!(
        constraint_type,
        ConstraintType::Exists | ConstraintType::PropertyType
    ) && crate::graph_type::label_identifies_type(
        &captured.show.data.current_graph_type.to_body(),
        def.relationship,
        &def.label,
    ) {
        return Err(Error::execution(
            "IncompatibleGraphTypeDependence: dependent constraints are managed by the graph type",
        ));
    }
    let backed = constraint_type.is_index_backed();
    if constraints
        .iter()
        .any(|existing| def.claims_backing_subject_of(existing))
    {
        return Err(blocked_create(
            Collision::OtherNameEquivalent,
            Holder::Constraint,
        ));
    }
    // ADR-0372: an existing RANGE index on the constraint's own schema is a
    // hard conflict, not an `IF NOT EXISTS` no-op -- Neo4j rejects the create
    // with "There already exists an index (...)" whether or not the flag is
    // present (live corpus: `Create*ConstraintCommandsPart3`, 22N73).
    if let Some(index_name) =
        serving_pair_range_conflict(&captured.show.data.index_details, backed, def)
    {
        return Err(serving_pair_index_error(def, index_name));
    }
    let indexes = effective_index_rules(&captured);
    if index_rule_named(&indexes, &def.name).is_some() {
        return Err(blocked_create(Collision::SameNameOther, Holder::Index));
    }
    Ok(Gate::Proceed)
}

/// ADR-0372's serving-pair gate, the `CREATE CONSTRAINT` side: an
/// index-backed constraint conflicts with an existing RANGE index on the
/// same label/property — the constraint's backing (ADR-0339) would
/// duplicate it — closing the index-first order's gap (LABS-274) for the
/// serving pair. Non-serving kinds (FULLTEXT/VECTOR/POINT) coexist: they
/// serve search, not validation. The canonical
/// [`crate::redo::serving_pair_conflicts`] owns the whole match,
/// including the `backed` conjunct — this probe states that fact once,
/// through the payload. Consults the schema the gate captured.
fn serving_pair_range_conflict<'a>(
    index_details: &'a BTreeMap<String, crate::redo::IndexDetailSpec>,
    backed: bool,
    def: &ConstraintDef,
) -> Option<&'a str> {
    index_details.iter().find_map(|(name, detail)| {
        crate::redo::serving_pair_conflicts(
            crate::redo::ServingPairIndex {
                kind: detail.kind,
                relationship: detail.relationship,
                labels: &detail.labels,
                properties: &detail.properties,
            },
            crate::redo::ServingPairConstraint {
                backed,
                relationship: def.relationship,
                label: &def.label,
                properties: &def.properties,
            },
        )
        .then_some(name.as_str())
    })
}
