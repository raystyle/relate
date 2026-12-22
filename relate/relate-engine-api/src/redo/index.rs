//! The index-DDL payload family: the typed index kind, the serving-pair
//! predicates, the legacy property encoding, and the detail spec its
//! `CatalogIndexDetail` op carries. A private sibling re-exported at the
//! `redo` root (the one-public-path pattern), so callers keep using
//! `crate::redo::…`.

use std::collections::BTreeMap;

use relate_catalog::{ConstraintDef, IndexDef};
use relate_core::Value;
use relate_model::EntityKind;
use serde::{Deserialize, Serialize};

use super::RedoOp;

/// The DDL index kind carried by [`IndexDetailSpec`]: a
/// serde-serializable mirror of `relate_parser::IndexKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum IndexKindSpec {
    Range,
    Point,
    Text,
    Fulltext,
    Lookup,
    Vector,
}

impl IndexKindSpec {
    /// Every variant; derived inverses (and their tests) iterate this so
    /// the variant list is maintained in exactly one place.
    pub const ALL: [IndexKindSpec; 6] = [
        IndexKindSpec::Range,
        IndexKindSpec::Point,
        IndexKindSpec::Text,
        IndexKindSpec::Fulltext,
        IndexKindSpec::Lookup,
        IndexKindSpec::Vector,
    ];

    /// The upper-case display name Neo4j's `SHOW INDEXES` `type` column
    /// uses (same strings as `relate_parser::IndexKind::display_name`).
    /// The `SHOW INDEXES` `type` column spelling — the parser's own display
    /// name, so the six names live once in the crate that owns the dialect.
    pub fn display_name(&self) -> &'static str {
        relate_parser::IndexKind::from(*self).display_name()
    }

    /// Parse the display name back into the kind — the inverse of
    /// [`IndexKindSpec::display_name`], used to recover the kind of
    /// legacy catalog rows that predate `CatalogIndexDetail` from their
    /// `{props}#{KIND}#{name}` property encoding. Derived from the one
    /// string table in `display_name` so the two directions cannot drift.
    pub fn from_display_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.display_name() == name)
    }

    /// The Neo4j `SHOW INDEXES` `indexProvider` column value for this
    /// kind. Exhaustive on purpose: a new index kind fails to compile
    /// here instead of silently falling back to `range-1.0`.
    pub fn provider_name(&self) -> &'static str {
        match self {
            IndexKindSpec::Range => "range-1.0",
            IndexKindSpec::Point => "point-1.0",
            IndexKindSpec::Text => "text-3.0",
            IndexKindSpec::Fulltext => "fulltext-2.0",
            IndexKindSpec::Lookup => "token-lookup-1.0",
            IndexKindSpec::Vector => "vector-2026.08",
        }
    }

    /// The DDL default `indexConfig` this kind records when the statement
    /// names none — the one mutator the DDL layer applies. `None` for the
    /// kinds whose default config is the empty map: RANGE, TEXT and LOOKUP
    /// record none, and VECTOR's metric-dependent defaults are applied by
    /// `vector_config::apply_defaults` through the vector OPTIONS pipeline
    /// (`catalog_schema::create_config`), which is why this table omits it.
    /// The table lives beside [`IndexKindSpec::display_name`] and
    /// [`IndexKindSpec::provider_name`] so a new kind states its default
    /// here, never in a `_`-glued match one layer above.
    pub fn default_config(&self) -> Option<fn(&mut BTreeMap<String, Value>)> {
        match self {
            IndexKindSpec::Point => Some(apply_point_defaults),
            IndexKindSpec::Fulltext => Some(apply_fulltext_defaults),
            IndexKindSpec::Range
            | IndexKindSpec::Text
            | IndexKindSpec::Lookup
            | IndexKindSpec::Vector => None,
        }
    }

    /// The one LOOKUP discrimination: a LOOKUP index carries no
    /// label/property tokens. Every LOOKUP reader — the row's null-ed
    /// `labelsOrTypes`/`properties` cells, the createStatement's EACH form,
    /// the notification descriptor's tail — asks this, never its own
    /// `matches!`.
    pub fn is_lookup(&self) -> bool {
        matches!(self, IndexKindSpec::Lookup)
    }

    /// The `(bare property, kind)` pair one legacy `IndexDef.property`
    /// encoding holds, with the RANGE-by-history default applied — the
    /// detail-less arm of [`Self::resolve`], spelled once for the kind
    /// readers that want both halves of the one decode (the cold
    /// store-info projection's index rows). The RANGE default covers
    /// exactly the encoding's two no-kind shapes: the bare pre-encoding
    /// form (`name`, written before kinds existed — RANGE by history, the
    /// only kind that era stored) and an unparseable kind segment
    /// (`name#NOTAKIND#idx`, pinned to no kind by the redo decoder's own
    /// tests). The second cannot occur in a store this engine wrote —
    /// [`legacy_property_encoding`] only ever embeds a valid
    /// [`IndexKindSpec`] — so the default never fabricates a kind over a
    /// reachable row.
    pub fn from_legacy_property(property: &str) -> (&str, Self) {
        let (property, kind) = split_legacy_property_encoding(property);
        (property, kind.unwrap_or(Self::Range))
    }

    /// The kind of one index row, resolved once — the detail's kind when the
    /// detail join hits, else the legacy `{props}#{KIND}#{name}` encoding's
    /// kind for a detail-less legacy WAL/checkpoint row (`catalog_create_index`
    /// writes both redo ops in one statement today), else RANGE. The one
    /// resolution every kind reader consults — the kind filter, the row's
    /// type/provider columns and LOOKUP nulling, the createStatement's own
    /// `detail.kind`, and the planner-IR diagnostic table's `type` cell.
    /// The detail-less tail is [`Self::from_legacy_property`]'s kind half,
    /// where the RANGE-by-history default and its two no-kind shapes are
    /// spelled once.
    pub fn resolve(detail: Option<&IndexDetailSpec>, legacy_property: &str) -> Self {
        detail
            .map(|detail| detail.kind)
            .unwrap_or_else(|| Self::from_legacy_property(legacy_property).1)
    }
}

/// The spatial bounds Neo4j records for a `POINT` index that names none:
/// one key per coordinate reference system, each a `[min…]`/`[max…]` list.
fn apply_point_defaults(config: &mut BTreeMap<String, Value>) {
    const DEFAULTS: &[(&str, &[f64])] = &[
        ("spatial.cartesian.min", &[-1000000.0, -1000000.0]),
        ("spatial.cartesian.max", &[1000000.0, 1000000.0]),
        (
            "spatial.cartesian-3d.min",
            &[-1000000.0, -1000000.0, -1000000.0],
        ),
        (
            "spatial.cartesian-3d.max",
            &[1000000.0, 1000000.0, 1000000.0],
        ),
        ("spatial.wgs-84.min", &[-180.0, -90.0]),
        ("spatial.wgs-84.max", &[180.0, 90.0]),
        ("spatial.wgs-84-3d.min", &[-180.0, -90.0, -1000000.0]),
        ("spatial.wgs-84-3d.max", &[180.0, 90.0, 1000000.0]),
    ];
    for (key, values) in DEFAULTS {
        let coordinates = values
            .iter()
            .map(|value| Value::Float(*value))
            .collect::<Vec<_>>();
        config
            .entry((*key).to_string())
            .or_insert_with(|| Value::List(coordinates.into()));
    }
}

/// The fulltext config Neo4j records when the statement names none.
fn apply_fulltext_defaults(config: &mut BTreeMap<String, Value>) {
    config
        .entry("fulltext.analyzer".to_string())
        .or_insert_with(|| Value::String("standard-no-stop-words".into()));
    config
        .entry("fulltext.eventually_consistent".to_string())
        .or_insert(Value::Bool(false));
}

impl From<IndexKindSpec> for relate_parser::IndexKind {
    fn from(kind: IndexKindSpec) -> Self {
        match kind {
            IndexKindSpec::Range => relate_parser::IndexKind::Range,
            IndexKindSpec::Point => relate_parser::IndexKind::Point,
            IndexKindSpec::Text => relate_parser::IndexKind::Text,
            IndexKindSpec::Fulltext => relate_parser::IndexKind::Fulltext,
            IndexKindSpec::Lookup => relate_parser::IndexKind::Lookup,
            IndexKindSpec::Vector => relate_parser::IndexKind::Vector,
        }
    }
}

impl From<relate_parser::IndexKind> for IndexKindSpec {
    fn from(kind: relate_parser::IndexKind) -> Self {
        match kind {
            relate_parser::IndexKind::Range => IndexKindSpec::Range,
            relate_parser::IndexKind::Point => IndexKindSpec::Point,
            relate_parser::IndexKind::Text => IndexKindSpec::Text,
            relate_parser::IndexKind::Fulltext => IndexKindSpec::Fulltext,
            relate_parser::IndexKind::Lookup => IndexKindSpec::Lookup,
            relate_parser::IndexKind::Vector => IndexKindSpec::Vector,
        }
    }
}

/// The index side of an ADR-0372 serving-pair check: the rule's kind,
/// entity kind, labels, and properties, as the creating statement spells
/// them (or as the materialized `index_details` record them).
#[derive(Clone, Copy)]
pub struct ServingPairIndex<'a> {
    pub kind: IndexKindSpec,
    pub relationship: bool,
    pub labels: &'a [String],
    pub properties: &'a [String],
}

/// The constraint side of an ADR-0372 serving-pair check.
#[derive(Clone, Copy)]
pub struct ServingPairConstraint<'a> {
    pub backed: bool,
    pub relationship: bool,
    pub label: &'a str,
    pub properties: &'a [String],
}

/// ADR-0372's serving-pair conflict, the one canonical form, owning the
/// whole match: the pair's typed fields in, the verdict out. A schema rule
/// pair conflicts only when the index kind is RANGE — the only kind that
/// can serve a constraint's backing (ADR-0339) — and the constraint is
/// index-backed (uniqueness/key), on the same label and properties.
/// Property-type/existence constraints and FULLTEXT/VECTOR/POINT indexes
/// coexist with everything. All three creation directions consult this; a
/// change to the rule lands here once.
pub fn serving_pair_conflicts(
    index: ServingPairIndex<'_>,
    constraint: ServingPairConstraint<'_>,
) -> bool {
    index.kind == IndexKindSpec::Range
        && index.relationship == constraint.relationship
        && index.labels.len() == 1
        && constraint.label == index.labels[0]
        && constraint.properties == index.properties
        && constraint.backed
}

/// Decode a legacy `IndexDef.property` string: split the value `catalog_create_index`
/// (and the constraint-backed index
/// path) into its props head and index kind. A bare property name (no
/// `#`) is its own head with no kind. The single decoder for this
/// format — every reader of `IndexDef.property` goes through here.
pub fn split_legacy_property_encoding(property: &str) -> (&str, Option<IndexKindSpec>) {
    match property.split_once('#') {
        None => (property, None),
        Some((head, rest)) => (
            head,
            rest.split('#')
                .next()
                .and_then(IndexKindSpec::from_display_name),
        ),
    }
}

/// Encode an `IndexDef.property` in the legacy `{property}#{KIND}#{name}`
/// format — the encoder half of [`split_legacy_property_encoding`], which
/// decodes the result back to `(property, Some(kind))`.
pub fn legacy_property_encoding(property: &str, kind: IndexKindSpec, name: &str) -> String {
    format!("{property}#{}#{name}", kind.display_name())
}

/// The backing pair an index-backed constraint owns under its own name:
/// the catalog index row (the legacy-encoded first property, so a
/// constraint's backing index and a user index on the same pair coexist
/// as distinct rows) and the theater detail that materializes the row's
/// seek postings. `None` for every kind that owns no backing index. The
/// pair's one construction — the `CREATE CONSTRAINT` path and the
/// derived-migration install both build it here, so the backing rule
/// lives beside its encoding. The composite detail carries the
/// constraint's full property list (CIP-11/46/62), so an equality seek
/// on any constrained property is served; only the legacy row stays
/// first-property-only.
///
/// # Errors
///
/// [`relate_core::Error::storage`] for an index-backed definition whose
/// property list is empty — a malformed backing row no encoder can
/// spell, never a silent default.
pub fn constraint_backing_pair(
    def: &relate_catalog::ConstraintDef,
) -> relate_core::Result<Option<(relate_catalog::IndexDef, IndexDetailSpec)>> {
    if !def.is_index_backed() {
        return Ok(None);
    }
    let property = def.properties.first().ok_or_else(|| {
        relate_core::Error::storage("index-backed constraint has no property for its backing index")
    })?;
    Ok(Some((
        relate_catalog::IndexDef {
            name: def.name.clone(),
            label: def.label.clone(),
            property: legacy_property_encoding(property, IndexKindSpec::Range, &def.name),
        },
        IndexDetailSpec {
            kind: IndexKindSpec::Range,
            relationship: def.relationship,
            labels: vec![def.label.clone()],
            properties: def.properties.clone(),
            with_properties: Vec::new(),
        },
    )))
}

/// Decode a legacy `IndexDef.property` string into its property-name
/// list: the comma-join head of [`split_legacy_property_encoding`]
/// split back into names (a bare single property name is its own
/// one-element list). The list half of the format's decoder pair —
/// every reader that wants the names (not the raw head) decodes through
/// here, never an inline comma split one layer above the canonical
/// decoder.
pub fn legacy_property_names(property: &str) -> Vec<String> {
    split_legacy_property_encoding(property)
        .0
        .split(',')
        .map(str::to_string)
        .collect()
}

/// The (label, property) pair a catalog row holds, judged through the
/// legacy encoding's one decoder — the one spelling of "this row
/// indexes that pair", consulted by the by-schema probe, the DDL
/// conflict gate's legacy-duplicate arm, and the committed schema's
/// held-row retirement.
pub fn holds_index_pair(row: &IndexDef, label: &str, property: &str) -> bool {
    row.label == label && split_legacy_property_encoding(&row.property).0 == property
}

/// One index's typed facts as every reader resolves them, through the fixed
/// precedence the `SHOW INDEXES` row and the `00NA0` note share: the index's
/// [`IndexDetailSpec`], then the owning constraint (a constraint-backed
/// index), then the legacy [`IndexDef`] encoding. No reader re-spells the
/// chain, so a new detail field lands in every rendering at once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexFacts {
    /// The index's (or owning constraint's) catalog name — the one spelling
    /// every name-bearing reader of the resolved facts reports, so a reader
    /// never re-joins `named_indexes` to recover it.
    pub name: String,
    pub kind: IndexKindSpec,
    pub relationship: bool,
    pub labels: Vec<String>,
    pub properties: Vec<String>,
    /// `WITH [...]` single-stage-filtering properties (VECTOR).
    pub with_properties: Vec<String>,
}

impl IndexFacts {
    /// Resolve one index's facts. `backing` is the index's index-backed
    /// constraint of the same name, when the caller has already joined it
    /// (the SHOW row); `None` elsewhere. A detail-less, constraint-less row
    /// is the legacy encoding: a node index, its label from the
    /// [`IndexDef`] and its properties from the encoding's head.
    pub fn resolve(
        index: &IndexDef,
        detail: Option<&IndexDetailSpec>,
        backing: Option<&ConstraintDef>,
    ) -> Self {
        let kind = IndexKindSpec::resolve(detail, &index.property);
        // The one selected source answers every field — the detail, else
        // the owning constraint, else the legacy row's encoding — so one
        // fact never mixes two sources' answers.
        let (relationship, labels, properties, with_properties) = if let Some(detail) = detail {
            (
                detail.relationship,
                detail.labels.clone(),
                detail.properties.clone(),
                detail.with_properties.clone(),
            )
        } else if let Some(constraint) = backing {
            (
                constraint.relationship,
                vec![constraint.label.clone()],
                constraint.properties.clone(),
                Vec::new(),
            )
        } else {
            (
                false,
                vec![index.label.clone()],
                legacy_property_names(&index.property),
                Vec::new(),
            )
        };
        Self {
            name: index.name.clone(),
            kind,
            relationship,
            labels,
            properties,
            with_properties,
        }
    }
}

/// Resolve every named index's [`IndexFacts`] with the detail and
/// backing-constraint joins done once, in the caller's order, for the
/// statement-scoped index readers; the SHOW row resolves its own rows
/// through the same [`backing_constraint_by_name`] join this shares.
#[doc(hidden)]
pub fn resolve_index_facts(
    indexes: &[relate_catalog::IndexDef],
    details: &std::collections::BTreeMap<String, IndexDetailSpec>,
    constraints: &[relate_catalog::ConstraintDef],
) -> Vec<IndexFacts> {
    indexes
        .iter()
        .map(|index| {
            let detail = details.get(&index.name);
            let backing = backing_constraint_by_name(&index.name, constraints);
            IndexFacts::resolve(index, detail, backing)
        })
        .collect()
}

/// The index-backed constraint of the given name, when one exists — the
/// one owner-constraint join every index reader resolves through (moved
/// from `exec::catalog` beside `IndexFacts`, its every consumer: the
/// SHOW row, the graph-counts row, and [`resolve_index_facts`]).
#[doc(hidden)]
pub fn backing_constraint_by_name<'a>(
    name: &str,
    constraints: &'a [relate_catalog::ConstraintDef],
) -> Option<&'a relate_catalog::ConstraintDef> {
    constraints
        .iter()
        .find(|def| def.name == name && def.is_index_backed())
}

/// Typed payload of [`RedoOp::CatalogIndexDetail`]: the catalog facts of
/// a `CREATE INDEX`, captured once at DDL-execution time from the parsed
/// clause. `apply_redo` stores it verbatim -- it never formats a CREATE
/// INDEX string and re-parses it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IndexDetailSpec {
    pub kind: IndexKindSpec,
    /// True for a relationship (`FOR ()-[r:T]-()`) index.
    pub relationship: bool,
    /// Node labels, or (for a relationship index) relationship types;
    /// more than one entry only for the `A|B` disjunctive form, empty for
    /// a LOOKUP index.
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub properties: Vec<String>,
    /// `WITH [...]` single-stage-filtering properties (VECTOR).
    #[serde(default)]
    pub with_properties: Vec<String>,
}

impl IndexDetailSpec {
    /// The entity kind this index covers — the one derivation of the
    /// `relationship` flag, consulted by every scan, filter preparation,
    /// and procedure classification that needs it; no caller re-spells
    /// the flag's decoding beside it.
    pub fn entity_kind(&self) -> EntityKind {
        EntityKind::from_relationship_flag(self.relationship)
    }

    /// Node `(label, property)` pairs this detail materializes and charges.
    /// Relationship indexes, multi-label indexes, and kinds other than
    /// single-property TEXT, POINT or VECTOR, or RANGE, contribute nothing.
    /// VECTOR's pair is the one its lazily built cache slots (the packed
    /// matrix and the binary companion) are keyed on, so the drop path
    /// retires them with the index (ADR-0705, ADR-0424).
    pub fn covered_pairs(&self) -> Vec<(&str, &str, IndexKindSpec)> {
        if self.relationship || self.labels.len() != 1 {
            return Vec::new();
        }
        let label = self.labels[0].as_str();
        // Exhaustive over the kind vocabulary: a new kind is a compile error
        // here rather than a silent fall into "covers nothing".
        match self.kind {
            IndexKindSpec::Text | IndexKindSpec::Point | IndexKindSpec::Vector => {
                match self.properties.as_slice() {
                    [property] => vec![(label, property.as_str(), self.kind)],
                    _ => Vec::new(),
                }
            }
            IndexKindSpec::Range => self
                .properties
                .iter()
                .map(|property| (label, property.as_str(), IndexKindSpec::Range))
                .collect(),
            IndexKindSpec::Fulltext | IndexKindSpec::Lookup => Vec::new(),
        }
    }

    /// A single-label node RANGE index's label and its ordered properties: a
    /// composite index stays one index, not several single-property ones.
    /// Every gate is [`Self::covered_pairs`]'s (a relationship or multi-label
    /// index has no group; the kind is the first covered pair's).
    pub fn range_seek_group(&self) -> Option<(&str, &[String])> {
        let (label, _, kind) = self.covered_pairs().into_iter().next()?;
        (kind == IndexKindSpec::Range).then_some((label, self.properties.as_slice()))
    }
}

/// Apply the catalog index ops in `ops` to `details`. This is the speculative
/// projection `estimate_redo_delta` uses; committed replay in `apply_redo`
/// stores the same two ops.
pub fn project_index_details(details: &mut BTreeMap<String, IndexDetailSpec>, ops: &[RedoOp]) {
    for op in ops {
        match op {
            RedoOp::CatalogIndexDetail { name, detail, .. } => {
                details.insert(name.clone(), detail.clone());
            }
            RedoOp::DropIndex { name } => {
                details.remove(name);
            }
            _ => {}
        }
    }
}
