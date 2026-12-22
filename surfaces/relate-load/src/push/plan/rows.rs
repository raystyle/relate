//! The plan's row vocabulary (ADR-0401 §2): the one row shape every
//! entity kind carries, and the identity-column layout the pre-read and
//! the row identity encoder share.

use std::collections::BTreeMap;

use relate::Value;

use crate::LoadError;

pub(crate) type PropMap = BTreeMap<String, Value>;

#[derive(Debug, Clone)]
pub(crate) enum PlanRow {
    KeyedNode {
        key: PropMap,
        props: PropMap,
    },
    CreatedNode {
        props: PropMap,
    },
    KeyedRel {
        start: PropMap,
        end: PropMap,
        key: PropMap,
        props: PropMap,
    },
    PairRel {
        start: PropMap,
        end: PropMap,
        props: PropMap,
    },
}

impl PlanRow {
    pub(crate) fn props(&self) -> &PropMap {
        match self {
            PlanRow::KeyedNode { props, .. }
            | PlanRow::CreatedNode { props }
            | PlanRow::KeyedRel { props, .. }
            | PlanRow::PairRel { props, .. } => props,
        }
    }

    pub(crate) fn identity_map(&self, field: IdentityField) -> Option<&PropMap> {
        match (self, field) {
            (PlanRow::KeyedNode { key, .. }, IdentityField::Key) => Some(key),
            (PlanRow::KeyedNode { .. }, IdentityField::Start | IdentityField::End) => None,
            (PlanRow::CreatedNode { .. }, _) => None,
            (PlanRow::KeyedRel { start, .. }, IdentityField::Start) => Some(start),
            (PlanRow::KeyedRel { end, .. }, IdentityField::End) => Some(end),
            (PlanRow::KeyedRel { key, .. }, IdentityField::Key) => Some(key),
            (PlanRow::PairRel { start, .. }, IdentityField::Start) => Some(start),
            (PlanRow::PairRel { end, .. }, IdentityField::End) => Some(end),
            (PlanRow::PairRel { .. }, IdentityField::Key) => None,
        }
    }
}

/// Which key-carrying map of a row an identity column reads.
#[derive(Debug, Clone, Copy)]
pub(crate) enum IdentityField {
    Key,
    Start,
    End,
}

impl IdentityField {
    /// Every identity field, in the row body's wire order — the one
    /// enumeration of the vocabulary, so no consumer re-spells the
    /// variant list beside the enum itself.
    pub(crate) const ALL: [IdentityField; 3] =
        [IdentityField::Start, IdentityField::End, IdentityField::Key];
}

/// One run of identity columns: every property of `props`, read from one
/// row field.
#[derive(Debug, Clone, Copy)]
pub(crate) struct IdentityRun<'a> {
    pub field: IdentityField,
    pub props: &'a [String],
}

/// A keyed group's identity-column derivation (start keys, end keys, rel
/// keys, in that order) — the ONE source of the pre-read's RETURN items,
/// its cell boundary, and the row identity encoder, so the remote side
/// and the local side cannot disagree. Unkeyed kinds have none.
#[derive(Debug, Clone)]
pub(crate) struct IdentityLayout<'a> {
    pub runs: Vec<IdentityRun<'a>>,
}

impl IdentityLayout<'_> {
    /// The number of identity columns.
    pub(crate) fn column_count(&self) -> usize {
        self.runs.iter().map(|run| run.props.len()).sum()
    }

    /// The identity values of one row, in column order, read through the
    /// canonical keyed extraction.
    pub(crate) fn row_values<'r>(
        &self,
        entity: &str,
        row: &'r PlanRow,
    ) -> Result<Vec<&'r Value>, LoadError> {
        let mut values = Vec::with_capacity(self.column_count());
        for run in &self.runs {
            let map = row.identity_map(run.field).ok_or_else(|| {
                LoadError::Push(format!(
                    "entity {entity}: a row shape without the {:?} identity field",
                    run.field
                ))
            })?;
            values.extend(keyed_values(entity, map, run.props)?);
        }
        Ok(values)
    }
}

/// The values of one element's key properties, read in the merge key's
/// order — the one keyed extraction: [`keyed_props`] (the row's key map)
/// and the identity encoder both consume it. A missing key property
/// fails closed naming the entity and the property (a merge key the data
/// does not satisfy is a local integrity error, not a silent partial
/// push).
pub(super) fn keyed_values<'a>(
    entity: &str,
    props: &'a PropMap,
    key: &[String],
) -> Result<Vec<&'a Value>, LoadError> {
    key.iter()
        .map(|prop| {
            props
                .get(prop)
                .ok_or_else(|| missing_key_prop(entity, prop))
        })
        .collect()
}

pub(super) fn keyed_props(
    entity: &str,
    props: &PropMap,
    key: &[String],
) -> Result<PropMap, LoadError> {
    let values = keyed_values(entity, props, key)?;
    Ok(key
        .iter()
        .cloned()
        .zip(values.into_iter().cloned())
        .collect())
}

/// The merge-key-missing refusal, naming the entity and the property.
fn missing_key_prop(entity: &str, prop: &str) -> LoadError {
    LoadError::Push(format!(
        "merge-key property {prop:?} is missing on a {entity} entity in the local scope"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(k: &str, v: i64) -> PropMap {
        BTreeMap::from([(k.to_string(), Value::Int(v))])
    }

    #[test]
    fn plan_row_exposes_only_its_variant_identity_maps() {
        let keyed_node = PlanRow::KeyedNode {
            key: map("id", 1),
            props: map("p", 2),
        };
        assert_eq!(
            keyed_node.identity_map(IdentityField::Key),
            Some(&map("id", 1))
        );
        assert_eq!(keyed_node.identity_map(IdentityField::Start), None);
        assert_eq!(keyed_node.identity_map(IdentityField::End), None);
        assert_eq!(keyed_node.props(), &map("p", 2));

        let created_node = PlanRow::CreatedNode { props: map("p", 3) };
        for field in IdentityField::ALL {
            assert_eq!(created_node.identity_map(field), None);
        }
        assert_eq!(created_node.props(), &map("p", 3));

        let pair_rel = PlanRow::PairRel {
            start: map("a", 4),
            end: map("b", 5),
            props: map("p", 6),
        };
        assert_eq!(
            pair_rel.identity_map(IdentityField::Start),
            Some(&map("a", 4))
        );
        assert_eq!(
            pair_rel.identity_map(IdentityField::End),
            Some(&map("b", 5))
        );
        assert_eq!(pair_rel.identity_map(IdentityField::Key), None);
        assert_eq!(pair_rel.props(), &map("p", 6));

        let keyed_rel = PlanRow::KeyedRel {
            start: map("a", 7),
            end: map("b", 8),
            key: map("k", 9),
            props: map("p", 10),
        };
        assert_eq!(
            keyed_rel.identity_map(IdentityField::Start),
            Some(&map("a", 7))
        );
        assert_eq!(
            keyed_rel.identity_map(IdentityField::End),
            Some(&map("b", 8))
        );
        assert_eq!(
            keyed_rel.identity_map(IdentityField::Key),
            Some(&map("k", 9))
        );
        assert_eq!(keyed_rel.props(), &map("p", 10));
    }

    #[test]
    fn row_values_rejects_mismatched_row_variant_and_missing_key_prop() {
        let start_key = vec!["a".to_string()];
        let end_key = vec!["b".to_string()];
        let rel_key = vec!["k".to_string()];
        let layout = IdentityLayout {
            runs: vec![
                IdentityRun {
                    field: IdentityField::Start,
                    props: &start_key,
                },
                IdentityRun {
                    field: IdentityField::End,
                    props: &end_key,
                },
                IdentityRun {
                    field: IdentityField::Key,
                    props: &rel_key,
                },
            ],
        };

        let pair = PlanRow::PairRel {
            start: map("a", 1),
            end: map("b", 2),
            props: BTreeMap::new(),
        };
        let err = layout.row_values("REL", &pair).unwrap_err().to_string();
        assert!(err.contains("Key"), "{err}");

        let missing = PlanRow::KeyedRel {
            start: map("a", 1),
            end: map("b", 2),
            key: map("other", 3),
            props: BTreeMap::new(),
        };
        let err = layout.row_values("REL", &missing).unwrap_err().to_string();
        assert!(err.contains("merge-key property"), "{err}");
    }
}
