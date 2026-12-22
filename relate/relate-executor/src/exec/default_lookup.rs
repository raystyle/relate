//! The store's effective index-rule view: stored catalog rows plus the two
//! synthesized default lookup indexes (`index_1b9dcc97`, `index_460996c0`).
//!
//! Every store carries a default relationship lookup index and a default
//! node lookup index without a DDL statement (matching live Neo4j 2026.10.1
//! `SHOW INDEXES` on a fresh database). They ride no stored catalog —
//! `SHOW INDEXES` and the `CREATE INDEX` / `CREATE CONSTRAINT` conflict
//! gates derive this module's unified view from one [`CapturedSchema`]
//! snapshot so defaults stay absent from stored catalog rows (and therefore
//! non-droppable by `DROP INDEX`, which probes the stored catalog directly)
//! while name collisions, schema equivalence, and `SHOW` output agree by
//! construction without tearing across separate catalog reads.

use relate_model::EntityKind;

use crate::overlay::CapturedSchema;
use crate::redo::{legacy_property_encoding, IndexDetailSpec, IndexKindSpec};

/// The two synthesized default lookup indexes in Neo4j's `SHOW INDEXES`
/// order: relationship first, node second.
///
/// shortcut: a synthesized default cannot be `DROP`ped (there is no
/// catalog row to remove); seed them into the catalog if a surface ever
/// needs `DROP INDEX index_460996c0` without `IF EXISTS`.
const DEFAULT_LOOKUP_INDEXES: [(&str, EntityKind); 2] = [
    ("index_1b9dcc97", EntityKind::Relationship),
    ("index_460996c0", EntityKind::Node),
];

/// Origin of an entry in [`effective_index_rules`]: a stored catalog row
/// (carrying whether the base catalog had committed it in the capture) or
/// one of the store's synthesized default lookup indexes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum IndexRuleOrigin {
    Stored { committed: bool },
    Default,
}

/// One effective index rule in the store: the catalog row and resolved
/// detail spec paired with its [`IndexRuleOrigin`].
#[derive(Clone)]
pub(crate) struct EffectiveIndexRule {
    pub(crate) index: relate_catalog::IndexDef,
    pub(crate) detail: Option<IndexDetailSpec>,
    pub(crate) origin: IndexRuleOrigin,
}

fn default_lookup_detail(entity: EntityKind) -> IndexDetailSpec {
    IndexDetailSpec {
        kind: IndexKindSpec::Lookup,
        relationship: entity.is_relationship(),
        labels: Vec::new(),
        properties: Vec::new(),
        with_properties: Vec::new(),
    }
}

fn default_lookup_rule(name: &str, entity: EntityKind) -> EffectiveIndexRule {
    EffectiveIndexRule {
        index: relate_catalog::IndexDef {
            name: name.to_string(),
            label: String::new(),
            property: legacy_property_encoding("", IndexKindSpec::Lookup, name),
        },
        detail: Some(default_lookup_detail(entity)),
        origin: IndexRuleOrigin::Default,
    }
}

/// The store's complete index-rule set derived from one [`CapturedSchema`]
/// snapshot: the two synthesized default lookup indexes followed by the
/// snapshot's stored catalog rows.
pub(crate) fn effective_index_rules(captured: &CapturedSchema) -> Vec<EffectiveIndexRule> {
    let details = &captured.show.data.index_details;
    let defaults = DEFAULT_LOOKUP_INDEXES
        .into_iter()
        .map(|(name, entity)| default_lookup_rule(name, entity));
    let stored = captured.indexes.iter().cloned().map(|index| {
        let detail = details.get(&index.name).cloned();
        let committed = captured.committed_index_names.contains(&index.name);
        EffectiveIndexRule {
            index,
            detail,
            origin: IndexRuleOrigin::Stored { committed },
        }
    });
    defaults.chain(stored).collect()
}

/// Whether `name` is one of the two synthesized default lookup indexes —
/// the by-name probe that needs no schema capture.
pub(crate) fn is_default_lookup_index(name: &str) -> bool {
    DEFAULT_LOOKUP_INDEXES
        .iter()
        .any(|(default, _)| *default == name)
}

/// Find an effective index rule by name (stored catalog row or synthesized
/// default lookup index) within an already-derived [`effective_index_rules`]
/// slice.
pub(crate) fn index_rule_named<'a>(
    rules: &'a [EffectiveIndexRule],
    name: &str,
) -> Option<&'a EffectiveIndexRule> {
    rules.iter().find(|entry| entry.index.name == name)
}

#[cfg(test)]
mod tests {
    use crate::graph::Graph;
    use crate::overlay::ExecGraph;
    use crate::redo::{split_legacy_property_encoding, IndexKindSpec};

    use super::{effective_index_rules, index_rule_named, IndexRuleOrigin, DEFAULT_LOOKUP_INDEXES};

    /// Synthesized default lookup rows encode their legacy `property` field
    /// through the canonical encoder so every reader decodes them as
    /// `IndexKindSpec::Lookup`, and remain absent from the stored catalog so
    /// `DROP INDEX` treats them as non-droppable.
    #[test]
    fn default_lookup_rules_encode_as_lookup_and_stay_absent_from_catalog() {
        let g = Graph::default();
        let view = ExecGraph::read(&g);
        let captured = view.capture_schema().unwrap();
        let rules = effective_index_rules(&captured);
        assert_eq!(rules.len(), DEFAULT_LOOKUP_INDEXES.len());
        for (name, entity) in DEFAULT_LOOKUP_INDEXES {
            let entry = index_rule_named(&rules, name).expect("default lookup rule present");
            assert_eq!(entry.origin, IndexRuleOrigin::Default);
            assert_eq!(
                entry.detail.as_ref().map(|d| d.relationship),
                Some(entity.is_relationship())
            );
            let (prop, kind) = split_legacy_property_encoding(&entry.index.property);
            assert_eq!(prop, "");
            assert_eq!(kind, Some(IndexKindSpec::Lookup));
            assert!(view.named_index(name).is_none());
        }
    }
}
