#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::str::FromStr;

use relate_core::{Error, Result};
use serde::{Deserialize, Serialize};

/// Named `(label, property)` catalog entry (ADR-0040).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexDef {
    pub name: String,
    pub label: String,
    pub property: String,
}

/// The `:Label(property)` schema text of one index pair — the one
/// spelling every render of an index target reads (the store-info
/// table's index lines, the `LabelDisjunctionScan` warning's per-label
/// pairs), never a per-site `format!`. The property renders bare: a
/// caller hands in the head of the one legacy-encoding decode
/// (`IndexKindSpec::from_legacy_property`), never the encoded
/// `IndexDef.property` string itself.
pub fn index_schema_text(label: &str, property: &str) -> String {
    format!(":{label}({property})")
}

/// Named uniqueness / existence constraint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConstraintDef {
    pub name: String,
    #[serde(default)]
    pub relationship: bool,
    pub label: String,
    pub properties: Vec<String>,
    pub kind: String,
    #[serde(default)]
    pub property_type: Option<String>,
    /// The label a `labelExistence`/`sourceLabel`/`targetLabel` constraint
    /// requires to be present (CIP-177, CIP-266) — part of the constraint's
    /// schema identity, the piece the theater's derived-constraint index
    /// used to hold alone. `None` for every other kind. Rows written before
    /// this field existed decode as `None` (their identity is unknown; the
    /// catalog treats them with the pre-field kind-scoped equivalence
    /// policy). `skip_serializing_if` keeps a non-enforced row's bytes
    /// identical to the pre-field shape.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enforced_label: Option<String>,
}

/// Whether a constraint kind tag is backed by a range index — the single
/// `&str`-boundary predicate for the stringly-typed kind: the tag is
/// parsed via [`relate_model::ConstraintType`] and mapped to
/// [`relate_model::ConstraintType::is_index_backed`]. An unparseable
/// tag is not index-backed (fail closed). The free-function form of
/// [`ConstraintDef::is_index_backed`], for callers holding a bare kind
/// tag rather than a stored definition.
pub fn constraint_kind_is_index_backed(kind: &str) -> bool {
    relate_model::ConstraintType::from_str(kind).is_ok_and(|kind| kind.is_index_backed())
}

impl ConstraintDef {
    /// Whether this constraint's kind is backed by a range index —
    /// delegates to [`constraint_kind_is_index_backed`], the single
    /// `&str`-boundary predicate for the stringly-typed `kind`.
    pub fn is_index_backed(&self) -> bool {
        constraint_kind_is_index_backed(&self.kind)
    }

    /// Whether this constraint enforces key uniqueness (`unique` or `key`),
    /// parsed through [`relate_model::ConstraintType::enforces_uniqueness`].
    pub fn enforces_uniqueness(&self) -> bool {
        relate_model::ConstraintType::from_str(&self.kind)
            .is_ok_and(|kind| kind.enforces_uniqueness())
    }

    /// The catalog definition a derived model constraint describes — the
    /// one model→def crossing (its inverse is [`to_model`](Self::to_model)).
    /// The caller passes the typed entity fact, so the relationship bit is
    /// derived once here.
    pub fn from_model(
        constraint: &relate_model::Constraint,
        entity: relate_model::EntityKind,
    ) -> Self {
        Self {
            name: constraint.name.clone(),
            relationship: entity.is_relationship(),
            label: constraint.label.clone(),
            properties: constraint.properties.clone(),
            kind: constraint.constraint_type.as_str().to_string(),
            property_type: constraint.property_type.clone(),
            enforced_label: constraint.enforced_label.clone(),
        }
    }

    /// The model record this definition describes — the def→model crossing,
    /// taking the already-parsed kind. The definition owns its entity side,
    /// so the record derives it here (one input per fact). The theater's
    /// derived-constraint index uses it, so the statement keeps one
    /// constraint shape (the def) and does not respell its fields.
    pub fn to_model(
        &self,
        constraint_type: relate_model::ConstraintType,
    ) -> relate_model::Constraint {
        relate_model::Constraint {
            name: self.name.clone(),
            label: self.label.clone(),
            properties: self.properties.clone(),
            constraint_type,
            property_type: self.property_type.clone(),
            entity_type: relate_model::EntityKind::from_relationship_flag(self.relationship)
                .display_name()
                .into(),
            enforced_label: self.enforced_label.clone(),
        }
    }

    /// Whether `other` names the same subject and kind with different
    /// options: the same entity side, label, property set and kind, but a
    /// different property type (for the kinds that carry one). Distinct from
    /// [`schema_equivalent`](Self::schema_equivalent), which also matches the
    /// options. Two enforced-label rules with different labels are distinct
    /// rules, not conflicts (CIP-266), so a differing enforced label takes
    /// the pair out of this predicate.
    pub fn conflicts_with(&self, other: &ConstraintDef) -> bool {
        self.schema().conflicts_with(other.schema_view())
    }

    /// Whether this definition and `existing` are both index-backed
    /// rules on the same subject (entity side, label, property set,
    /// [`ConstraintSchemaView::same_subject`]) — the *cross-kind*
    /// backing-index claim, deliberately not
    /// [`conflicts_with`](Self::conflicts_with), which also requires the
    /// same kind and the same enforced label: any index-backed
    /// constraint, whatever its kind, claims the one backing index, so a
    /// second one — even of another kind — is still a conflict, and
    /// `IF NOT EXISTS` does not suppress it.
    pub fn claims_backing_subject_of(&self, existing: &ConstraintDef) -> bool {
        self.is_index_backed()
            && existing.is_index_backed()
            && self.schema_view().same_subject(existing.schema_view())
    }

    /// The constraint's schema text — `kind node|relationship :Label(props)
    /// [:: TYPE] [=> :EnforcedLabel]` — the one spelling the store
    /// manifest's constraint line renders (the [`index_schema_text`]
    /// twin). Presentation sanitization stays with the caller.
    pub fn schema_text(&self) -> String {
        let target = if self.relationship {
            "relationship"
        } else {
            "node"
        };
        let mut text = format!(
            "{} {} :{}({})",
            self.kind,
            target,
            self.label,
            self.properties.join(", ")
        );
        if let Some(property_type) = &self.property_type {
            text.push_str(" :: ");
            text.push_str(property_type);
        }
        if let Some(enforced_label) = &self.enforced_label {
            text.push_str(" => :");
            text.push_str(enforced_label);
        }
        text
    }

    /// The constraint-equivalence predicate: same entity kind
    /// (node/relationship), label, property set, constraint kind, property
    /// type, and enforced label. The one place this six-field rule lives;
    /// the constraint's own name is not part of it.
    pub fn schema_equivalent(&self, other: &ConstraintDef) -> bool {
        self.schema_view() == other.schema_view()
    }

    /// This constraint's name-free identity — the six fields
    /// [`schema_equivalent`](Self::schema_equivalent) compares. An unnamed
    /// `CREATE CONSTRAINT` declaration (whose name the engine generates) can
    /// be asked the same questions without fabricating a sentinel name.
    pub fn schema(&self) -> ConstraintSchema {
        ConstraintSchema {
            relationship: self.relationship,
            label: self.label.clone(),
            properties: self.properties.clone(),
            kind: self.kind.clone(),
            property_type: self.property_type.clone(),
            enforced_label: self.enforced_label.clone(),
        }
    }

    /// [`schema`](Self::schema) borrowed rather than cloned: the same six
    /// fields, so a rule-identity probe over a whole constraint set costs no
    /// allocation per candidate.
    pub fn schema_view(&self) -> ConstraintSchemaView<'_> {
        ConstraintSchemaView {
            relationship: self.relationship,
            label: &self.label,
            properties: &self.properties,
            kind: &self.kind,
            property_type: self.property_type.as_deref(),
            enforced_label: self.enforced_label.as_deref(),
        }
    }
}

/// The name-free identity of a constraint — exactly the fields
/// [`ConstraintDef::schema_equivalent`] compares. Every rule-identity
/// question reads this view, so a declaration is asked the same question as
/// a stored rule and a name is never part of the answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConstraintSchema {
    pub relationship: bool,
    pub label: String,
    pub properties: Vec<String>,
    pub kind: String,
    pub property_type: Option<String>,
    pub enforced_label: Option<String>,
}

/// A borrowing view of [`ConstraintSchema`]'s six identity fields — the one
/// field list the rule-identity comparators read, with no per-candidate
/// allocation (a probe over a whole constraint set borrows each rule).
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ConstraintSchemaView<'a> {
    pub relationship: bool,
    pub label: &'a str,
    pub properties: &'a [String],
    pub kind: &'a str,
    pub property_type: Option<&'a str>,
    pub enforced_label: Option<&'a str>,
}

impl ConstraintSchema {
    /// This schema borrowed as a [`ConstraintSchemaView`].
    pub fn view(&self) -> ConstraintSchemaView<'_> {
        ConstraintSchemaView {
            relationship: self.relationship,
            label: &self.label,
            properties: &self.properties,
            kind: &self.kind,
            property_type: self.property_type.as_deref(),
            enforced_label: self.enforced_label.as_deref(),
        }
    }

    /// Whether `other` has exactly this schema (its name is ignored).
    pub fn matches(&self, other: ConstraintSchemaView<'_>) -> bool {
        self.view() == other
    }

    /// Whether `other` names the same subject and kind with a different
    /// property type — [`ConstraintDef::conflicts_with`]'s rule, asked of a
    /// declaration that carries no name.
    pub fn conflicts_with(&self, other: ConstraintSchemaView<'_>) -> bool {
        self.view().conflicts_with(other)
    }
}

impl ConstraintSchemaView<'_> {
    /// Whether `other` names the same subject and kind with a different
    /// property type — the one conflict rule, read by every owner of a
    /// schema ([`ConstraintSchema`], [`ConstraintDef`]) through its view.
    pub fn conflicts_with(self, other: ConstraintSchemaView<'_>) -> bool {
        self.relationship == other.relationship
            && self.label == other.label
            && self.properties == other.properties
            && self.kind == other.kind
            && self.enforced_label == other.enforced_label
            && self.property_type != other.property_type
    }
}

impl<'a> From<&'a ConstraintSchema> for ConstraintSchemaView<'a> {
    fn from(schema: &'a ConstraintSchema) -> Self {
        schema.view()
    }
}

impl<'a> From<&'a ConstraintDef> for ConstraintSchemaView<'a> {
    fn from(def: &'a ConstraintDef) -> Self {
        def.schema_view()
    }
}

impl ConstraintSchemaView<'_> {
    /// Whether the two schemas name the same subject — entity side,
    /// label, property set — the subject half of the six-field identity,
    /// asked of views so neither side allocates. The one home of the
    /// subject predicate: the catalog's cross-kind backing-index claim
    /// and the executor's graph-type replacement gate both consult it
    /// here, never a per-crate copy.
    pub fn same_subject(self, other: Self) -> bool {
        self.relationship == other.relationship
            && self.label == other.label
            && self.properties == other.properties
    }
}

/// How an existing constraint set receives a new declaration. One
/// computation of the equivalence-then-conflict disposition, so the
/// `CREATE CONSTRAINT` gate (`schema_conflict::constraint_create_gate`),
/// the graph-type derived-constraint paths (the statement sync and the
/// replay plan, both through
/// [`derived_install_disposition`]), and the durable catalog's own
/// insert gate cannot drift.
pub enum RuleDisposition<'a> {
    /// A schema-equivalent rule already exists; the rule itself rides out so
    /// the notification note names it instead of re-probing the catalog.
    Equivalent(&'a ConstraintDef),
    /// The same subject and kind with different options already exists.
    Conflicts,
    /// No existing rule claims the schema.
    New,
}

/// The disposition of a *derived* constraint against the rules a catalog
/// already holds — the question a graph type's derived set (and a
/// committed schema's install) asks: does an equivalent rule already own
/// the schema, does a conflicting rule or a cross-kind backing-index
/// claim refuse it, or does it install fresh. [`rule_disposition`]'s own
/// ranking (equivalence above conflict, order-independent) plus the
/// cross-kind backing claim [`rule_disposition`] cannot see (its kinds
/// differ) — the claim probed only when [`rule_disposition`] reports
/// `New`, so equivalence keeps its precedence and equivalently-held
/// rules skip the second scan. One decision, consulted by both the
/// statement-time sync and the replay-path plan, so the skip/refuse rule
/// cannot exist in one path and not the other. `live` is the caller's
/// view of the rows still held.
pub fn derived_install_disposition<'a>(
    live: impl IntoIterator<Item = &'a ConstraintDef>,
    declaration: &ConstraintDef,
) -> RuleDisposition<'a> {
    // The cross-kind backing-index claim: a KEY and a UNIQUE on the same
    // subject cannot coexist, whether the second arrives through the same
    // graph type or an independent `CREATE CONSTRAINT`. The kinds differ,
    // so `conflicts_with` misses it; `claims_backing_subject_of` is the one
    // predicate for the rule, folded into the same single pass.
    disposition(live, declaration.schema_view(), |rule| {
        declaration.schema_view().conflicts_with(rule.schema_view())
            || declaration.claims_backing_subject_of(rule)
    })
}

/// The disposition of `declaration` against `existing`: the
/// schema-equivalence probe first, then the conflict probe, in one place.
/// The declaration is its name-free schema — a [`ConstraintSchemaView`],
/// built borrowed from a [`ConstraintSchema`] or a [`ConstraintDef`] — so an
/// unnamed `CREATE CONSTRAINT` asks the same question without a sentinel
/// name and no caller allocates to ask it.
/// `existing` is an iterator (a slice, a catalog map's values) so every
/// caller hands over the constraints it already holds.
pub fn rule_disposition<'a, 'd>(
    existing: impl IntoIterator<Item = &'a ConstraintDef>,
    declaration: impl Into<ConstraintSchemaView<'d>>,
) -> RuleDisposition<'a> {
    let declaration = declaration.into();
    disposition(existing, declaration, |rule| {
        declaration.conflicts_with(rule.schema_view())
    })
}

/// The single pass behind both dispositions: equivalence outranks conflict
/// and is order-independent, so an equivalent rule returns at once and a
/// conflict (as `conflict` decides it) is only reported once the scan ends
/// without one.
fn disposition<'a>(
    existing: impl IntoIterator<Item = &'a ConstraintDef>,
    declaration: ConstraintSchemaView<'_>,
    conflict: impl Fn(&'a ConstraintDef) -> bool,
) -> RuleDisposition<'a> {
    let mut conflicts = false;
    for rule in existing {
        if declaration == rule.schema_view() {
            return RuleDisposition::Equivalent(rule);
        }
        conflicts |= conflict(rule);
    }
    if conflicts {
        RuleDisposition::Conflicts
    } else {
        RuleDisposition::New
    }
}

/// In-memory catalog of labels, relationship types, and named indexes.
#[derive(Debug, Clone, Default)]
pub struct Catalog {
    pub labels: BTreeSet<String>,
    pub rel_types: BTreeSet<String>,
    pub indexes: BTreeMap<String, IndexDef>,
    pub constraints: BTreeMap<String, ConstraintDef>,
}

impl Catalog {
    pub fn record_labels(&mut self, labels: impl IntoIterator<Item = String>) {
        self.labels.extend(labels);
    }

    pub fn record_rel_type(&mut self, t: impl Into<String>) {
        self.rel_types.insert(t.into());
    }

    /// Record one DDL-named graph catalog name in the namespace its entity
    /// kind selects (ADR-0363 decision 5): `relationship` names a
    /// relationship type, otherwise a node label. The one entity-kind split
    /// every schema-object insertion and redo replay shares.
    pub fn record_schema_name(&mut self, relationship: bool, name: String) {
        if relationship {
            self.record_rel_type(name);
        } else {
            self.record_labels([name]);
        }
    }

    pub fn index_by_schema(&self, label: &str, property: &str) -> Option<&IndexDef> {
        self.indexes
            .values()
            .find(|i| i.label == label && i.property == property)
    }

    pub fn insert_index(&mut self, def: IndexDef) -> Result<()> {
        // A named index's subject is a graph-catalog fact (ADR-0363
        // decision 5): a replaying insert records it, and the catalog's name
        // sets are monotone — a later `DROP INDEX` keeps the name, like a
        // label outlives its last node. `IndexDef` carries no entity kind, so
        // its subject is recorded as a node label here; the typed
        // `CatalogIndexDetail` additionally records a relationship index's
        // type in the relationship-type set. A rejected insert records
        // nothing.
        if let Some(existing) = self.indexes.get(&def.name) {
            if existing.label == def.label && existing.property == def.property {
                self.record_schema_name(false, def.label.clone());
                return Ok(());
            }
            return Err(Error::semantic(format!(
                "IndexAlreadyExists: `{}` already exists",
                def.name
            )));
        }
        if let Some(other) = self.index_by_schema(&def.label, &def.property) {
            return Err(Error::semantic(format!(
                "EquivalentSchemaRuleAlreadyExists: (:{} {{{}}}) already indexed as `{}`",
                def.label, def.property, other.name
            )));
        }
        self.record_schema_name(false, def.label.clone());
        self.indexes.insert(def.name.clone(), def);
        Ok(())
    }

    pub fn drop_index(&mut self, name: &str) -> bool {
        self.indexes.remove(name).is_some()
    }

    pub fn insert_constraint(&mut self, def: ConstraintDef) -> Result<()> {
        // The kind vocabulary is closed: every executor-authored definition
        // spells its kind with `ConstraintType::as_str()`. An unknown tag is
        // a corrupt durable row — reject it here rather than install a
        // constraint no validator, index, or committed tuple map can
        // maintain. The error text matches the validator's fail-closed
        // `ConstraintCheck::new` reply.
        let kind = match relate_model::ConstraintType::from_str(&def.kind) {
            Ok(kind) => kind,
            Err(reason) => {
                return Err(Error::semantic(
                    relate_model::ConstraintType::unknown_kind_message(&def.name, &reason),
                ));
            }
        };
        // A constraint's subject is a graph-catalog fact in the namespace its
        // entity kind selects (ADR-0363 decision 5), recorded by a replaying
        // identical insert too so an older store still learns it. Monotone: a
        // later `DROP CONSTRAINT` keeps the name. A rejected insert records
        // nothing.
        if let Some(existing) = self.constraints.get(&def.name) {
            if existing == &def {
                self.record_schema_name(def.relationship, def.label.clone());
                return Ok(());
            }
            return Err(Error::semantic(format!(
                "ConstraintAlreadyExists: `{}` already exists",
                def.name
            )));
        }
        // The identity is the six-field schema rule. A row written before
        // `enforced_label` existed decodes it as `None`; for an
        // enforced-label kind that leaves the identity unknown, so such a
        // row takes the pre-field kind-scoped policy (never declared
        // equivalent) — a legacy multi-parent graph type's two same-schema
        // existence constraints still load. Two current rows with different
        // enforced labels are two rules, not a duplicate (CIP-266's
        // multi-parent `(:A => :B&C)` derives two).
        let legacy_identity = kind.is_enforced_label_kind() && def.enforced_label.is_none();
        // The one equivalence-then-conflict disposition the executor's
        // `CREATE CONSTRAINT` gate and graph-type sync read too.
        match rule_disposition(self.constraints.values(), &def) {
            // The legacy row's identity is unknown, so the pre-field policy
            // applies: never declared equivalent.
            RuleDisposition::Equivalent(_) if legacy_identity => {}
            RuleDisposition::Equivalent(_) => {
                return Err(Error::semantic(
                    "EquivalentSchemaRuleAlreadyExists: equivalent constraint exists",
                ));
            }
            // Same subject and kind with different options (a property-type
            // constraint under another declared type) is a conflict, not a
            // distinct rule.
            RuleDisposition::Conflicts => return Err(Error::semantic("ConstraintConflict")),
            RuleDisposition::New => {}
        }
        self.record_schema_name(def.relationship, def.label.clone());
        self.constraints.insert(def.name.clone(), def);
        Ok(())
    }

    pub fn drop_constraint(&mut self, name: &str) -> bool {
        self.constraints.remove(name).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The canonical constraint fixture: one name/label/property, with the
    /// kind parameterized.
    fn def_of(kind: &str) -> ConstraintDef {
        ConstraintDef {
            name: "c".into(),
            relationship: false,
            label: "L".into(),
            properties: vec!["p".into()],
            kind: kind.into(),
            property_type: None,
            enforced_label: None,
        }
    }

    #[test]
    fn records() {
        let mut c = Catalog::default();
        c.record_labels(["Person".into()]);
        c.record_rel_type("KNOWS");
        assert!(c.labels.contains("Person"));
        assert!(c.rel_types.contains("KNOWS"));
    }

    #[test]
    fn constraint_def_is_index_backed_parses_kind_at_str_boundary() {
        assert!(def_of("unique").is_index_backed());
        assert!(def_of("key").is_index_backed());
        assert!(!def_of("exists").is_index_backed());
        assert!(!def_of("propertyType").is_index_backed());
        assert!(!def_of("labelExistence").is_index_backed());
        assert!(!def_of("nodeLabelExistence").is_index_backed());
        assert!(!def_of("sourceLabel").is_index_backed());
        assert!(!def_of("sourceLabelExistence").is_index_backed());
        assert!(!def_of("targetLabel").is_index_backed());
        assert!(!def_of("targetLabelExistence").is_index_backed());
        // An unparseable tag fails closed: not index-backed.
        assert!(!def_of("not-a-kind").is_index_backed());
        assert!(!def_of("").is_index_backed());
    }

    #[test]
    fn constraint_def_is_index_backed_delegates_to_the_free_fn() {
        for kind in [
            "unique",
            "key",
            "exists",
            "propertyType",
            "labelExistence",
            "nodeLabelExistence",
            "sourceLabel",
            "sourceLabelExistence",
            "targetLabel",
            "targetLabelExistence",
            "not-a-kind",
            "",
        ] {
            assert_eq!(
                def_of(kind).is_index_backed(),
                constraint_kind_is_index_backed(kind),
                "{kind}"
            );
        }
    }

    #[test]
    fn constraint_def_schema_equivalent_compares_all_six_fields() {
        let def = ConstraintDef {
            name: "c".into(),
            relationship: false,
            label: "L".into(),
            properties: vec!["p".into()],
            kind: "propertyType".into(),
            property_type: Some("STRING".into()),
            enforced_label: None,
        };
        let props = vec!["p".to_string()];
        let probe = |relationship: bool,
                     label: &str,
                     props: &[String],
                     kind: &str,
                     ty: Option<&str>,
                     enforced: Option<&str>| ConstraintDef {
            name: "probe".into(),
            relationship,
            label: label.to_string(),
            properties: props.to_vec(),
            kind: kind.to_string(),
            property_type: ty.map(str::to_owned),
            enforced_label: enforced.map(str::to_owned),
        };
        assert!(def.schema_equivalent(&probe(
            false,
            "L",
            &props,
            "propertyType",
            Some("STRING"),
            None
        )));
        // The constraint's own name is not part of the equivalence rule.
        assert!(ConstraintDef {
            name: "other".into(),
            ..def.clone()
        }
        .schema_equivalent(&probe(
            false,
            "L",
            &props,
            "propertyType",
            Some("STRING"),
            None
        )));
        // Flip each of the six fields in turn: no longer equivalent.
        assert!(!def.schema_equivalent(&probe(
            true,
            "L",
            &props,
            "propertyType",
            Some("STRING"),
            None
        )));
        assert!(!def.schema_equivalent(&probe(
            false,
            "M",
            &props,
            "propertyType",
            Some("STRING"),
            None
        )));
        assert!(!def.schema_equivalent(&probe(
            false,
            "L",
            &["q".to_string()],
            "propertyType",
            Some("STRING"),
            None
        )));
        assert!(!def.schema_equivalent(&probe(false, "L", &props, "unique", Some("STRING"), None)));
        assert!(!def.schema_equivalent(&probe(false, "L", &props, "propertyType", None, None)));
        assert!(!def.schema_equivalent(&probe(
            false,
            "L",
            &props,
            "propertyType",
            Some("INTEGER"),
            None
        )));
        assert!(!def.schema_equivalent(&probe(
            false,
            "L",
            &props,
            "propertyType",
            Some("STRING"),
            Some("Required")
        )));
        // An enforced-label identity is part of the rule: two existence
        // constraints with different enforced labels differ.
        let existence = |enforced: Option<&str>| ConstraintDef {
            name: "e".into(),
            relationship: false,
            label: "L".into(),
            properties: vec![],
            kind: "nodeLabelExistence".into(),
            property_type: None,
            enforced_label: enforced.map(str::to_owned),
        };
        assert!(existence(Some("A")).schema_equivalent(&existence(Some("A"))));
        assert!(!existence(Some("A")).schema_equivalent(&existence(Some("B"))));
        assert!(!existence(Some("A")).schema_equivalent(&existence(None)));
    }

    #[test]
    fn named_index_unique_name_and_schema() {
        let mut c = Catalog::default();
        c.insert_index(IndexDef {
            name: "person_name".into(),
            label: "Person".into(),
            property: "name".into(),
        })
        .unwrap();
        c.insert_index(IndexDef {
            name: "person_name".into(),
            label: "Person".into(),
            property: "name".into(),
        })
        .unwrap();
        assert!(c
            .insert_index(IndexDef {
                name: "person_name".into(),
                label: "Person".into(),
                property: "age".into(),
            })
            .is_err());
        assert!(c
            .insert_index(IndexDef {
                name: "other".into(),
                label: "Person".into(),
                property: "name".into(),
            })
            .is_err());
        assert!(c.drop_index("person_name"));
        assert!(!c.drop_index("person_name"));
    }

    /// The kind vocabulary is closed: an unknown tag is rejected loudly
    /// (ADR-0439) instead of installing a constraint no validator, index, or
    /// committed tuple map can maintain.
    #[test]
    fn insert_rejects_an_unknown_constraint_kind() {
        let mut c = Catalog::default();
        let def = ConstraintDef {
            name: "c".into(),
            relationship: false,
            label: "L".into(),
            properties: vec!["p".into()],
            kind: "uniqueish".into(),
            property_type: None,
            enforced_label: None,
        };
        let error = c.insert_constraint(def).unwrap_err();
        assert_eq!(
            error.to_string(),
            "semantic error: ConstraintValidationFailed: `c` unknown constraint type \"uniqueish\""
        );
        assert!(c.constraints.is_empty());
    }

    /// ADR-0363 decision 5: inserting a named schema object records its
    /// subject in the graph-catalog namespace the object's model selects — a
    /// node constraint's label or a relationship constraint's type — and a
    /// rejected insert records nothing.
    #[test]
    fn insert_records_schema_subject_names() {
        let mut c = Catalog::default();
        let constraint = |name: &str, relationship: bool, label: &str| ConstraintDef {
            name: name.into(),
            relationship,
            label: label.into(),
            properties: vec!["p".into()],
            kind: "unique".into(),
            property_type: None,
            enforced_label: None,
        };

        c.insert_index(IndexDef {
            name: "i".into(),
            label: "Indexed".into(),
            property: "k".into(),
        })
        .unwrap();
        c.insert_constraint(constraint("nc", false, "NodeC"))
            .unwrap();
        c.insert_constraint(constraint("rc", true, "RelC")).unwrap();

        assert!(c.labels.contains("Indexed"));
        assert!(c.labels.contains("NodeC"));
        assert!(c.rel_types.contains("RelC"));
        assert!(!c.labels.contains("RelC"));

        c.insert_index(IndexDef {
            name: "i".into(),
            label: "Other".into(),
            property: "k".into(),
        })
        .unwrap_err();
        c.insert_constraint(constraint("nc", false, "Other"))
            .unwrap_err();
        assert!(!c.labels.contains("Other"));
    }

    /// A same-subject, same-kind rule under a different property type is a
    /// conflict, not a distinct rule; the same type under a new name is the
    /// equivalent-schema reply.
    #[test]
    fn conflicting_property_types_are_a_conflict_not_a_distinct_rule() {
        let mut c = Catalog::default();
        let typed = |name: &str, ty: &str| ConstraintDef {
            name: name.into(),
            relationship: false,
            label: "L".into(),
            properties: vec!["p".into()],
            kind: "propertyType".into(),
            property_type: Some(ty.into()),
            enforced_label: None,
        };
        c.insert_constraint(typed("a", "INTEGER")).unwrap();
        let error = c.insert_constraint(typed("b", "STRING")).unwrap_err();
        assert_eq!(error.to_string(), "semantic error: ConstraintConflict");
        let error = c.insert_constraint(typed("c", "INTEGER")).unwrap_err();
        assert_eq!(
            error.to_string(),
            "semantic error: EquivalentSchemaRuleAlreadyExists: equivalent constraint exists"
        );
    }

    /// CIP-266: a label-existence rule's identity includes its enforced
    /// label, so a multi-parent element type's two rules on one label
    /// coexist, while a repeat of the same rule does not.
    #[test]
    fn enforced_label_joins_the_constraint_identity() {
        let mut c = Catalog::default();
        let rule = |name: &str, enforced: &str| ConstraintDef {
            name: name.into(),
            relationship: false,
            label: "P".into(),
            properties: vec![],
            kind: "nodeLabelExistence".into(),
            property_type: None,
            enforced_label: Some(enforced.into()),
        };
        c.insert_constraint(rule("q", "Q")).unwrap();
        c.insert_constraint(rule("r", "R")).unwrap();
        let error = c.insert_constraint(rule("q_again", "Q")).unwrap_err();
        assert_eq!(
            error.to_string(),
            "semantic error: EquivalentSchemaRuleAlreadyExists: equivalent constraint exists"
        );
    }

    /// A row written before `ConstraintDef` carried the enforced label
    /// decodes it as `None`; its identity is unknown, so the pre-field
    /// kind-scoped policy applies and legacy rows never block each other or
    /// a current row. This keeps a legacy multi-parent graph type loadable.
    #[test]
    fn legacy_rows_without_the_enforced_label_stay_kind_scoped() {
        let mut c = Catalog::default();
        let legacy = |name: &str| ConstraintDef {
            name: name.into(),
            relationship: false,
            label: "P".into(),
            properties: vec![],
            kind: "nodeLabelExistence".into(),
            property_type: None,
            enforced_label: None,
        };
        c.insert_constraint(legacy("a")).unwrap();
        c.insert_constraint(legacy("b")).unwrap();
        c.insert_constraint(ConstraintDef {
            name: "current".into(),
            enforced_label: Some("Q".into()),
            ..legacy("probe")
        })
        .unwrap();
    }

    /// The declaration is asked borrowed: an owned schema, a def and a
    /// view all reach the one disposition with the same answer, and the
    /// derived-install variant takes the caller's iterator directly.
    #[test]
    fn disposition_reads_a_declaration_borrowed_from_any_owner() {
        let held = [def_of("UNIQUENESS")];
        let same = ConstraintDef {
            name: "other".into(),
            ..def_of("UNIQUENESS")
        };
        let typed = |t: &str| ConstraintDef {
            kind: "PROPERTY_TYPE".into(),
            property_type: Some(t.into()),
            ..def_of("")
        };
        let owned = same.schema();
        assert!(matches!(
            rule_disposition(&held, &owned),
            RuleDisposition::Equivalent(_)
        ));
        assert!(matches!(
            rule_disposition(&held, &same),
            RuleDisposition::Equivalent(_)
        ));
        assert!(matches!(
            rule_disposition(&held, same.schema_view()),
            RuleDisposition::Equivalent(_)
        ));
        let typed_held = [typed("STRING")];
        assert!(matches!(
            rule_disposition(&typed_held, &typed("INTEGER")),
            RuleDisposition::Conflicts
        ));
        assert!(matches!(
            derived_install_disposition(held.iter(), &same),
            RuleDisposition::Equivalent(_)
        ));
        assert!(matches!(
            derived_install_disposition(held.iter().chain(&typed_held), &typed("INTEGER")),
            RuleDisposition::Conflicts
        ));
        assert!(matches!(
            derived_install_disposition(std::iter::empty(), &same),
            RuleDisposition::New
        ));
    }
}
