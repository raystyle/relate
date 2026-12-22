//! The implicit key constraints of a file-backed store whose codec names
//! every node file by a per-label key property (the markdown vault,
//! ADR-0406 §2): the redo group that installs one node key constraint
//! (unique and non-null, ADR-0852) per learned `(label, key)` pair, so the
//! write-time check refuses a second node holding a key a vault file name
//! already carries and a node that lacks the key — neither ever commits,
//! instead of failing every later checkpoint.

use std::collections::{BTreeMap, HashSet};

use relate_catalog::{ConstraintDef, IndexDef};
use relate_core::Result;

use crate::redo::RedoOp;

/// The name prefix every implicit key constraint carries.
const IMPLICIT_KEY_PREFIX: &str = "markdown_key_";

/// The name of the implicit constraint over `label`'s `key` property —
/// the key is part of the name, so a label whose learned key changes
/// installs a new row beside the stale one the retirement below drops,
/// never a second row under the same name.
fn implicit_key_name(label: &str, key: &str) -> String {
    format!("{IMPLICIT_KEY_PREFIX}{label}_{key}")
}

/// The redo ops that install the implicit key constraints of `keys`
/// (label → key property) over the catalog the caller holds. A label
/// whose key an existing uniqueness constraint already covers — the
/// vault's committed ontology declares it, or an earlier open installed
/// this one — adds nothing, so every open re-applies the group
/// idempotently. An implicit row of an older kind (the uniqueness
/// constraint of ADR-0841) is replaced by the node key, index included. Each constraint is followed by its backing index the way
/// `CREATE CONSTRAINT` records it. An implicit row whose label no longer
/// learns that key is dropped with its backing index first.
pub fn implicit_key_constraint_ops(
    held_constraints: &[ConstraintDef],
    held_indexes: &[IndexDef],
    keys: &BTreeMap<String, String>,
) -> Result<Vec<RedoOp>> {
    let key_kind = relate_model::ConstraintType::Key.as_str();
    let is_old_implicit =
        |def: &ConstraintDef| def.name.starts_with(IMPLICIT_KEY_PREFIX) && def.kind != key_kind;
    let covered: HashSet<(&str, &str)> = held_constraints
        .iter()
        .filter(|def| !def.relationship && def.is_index_backed() && !is_old_implicit(def))
        .filter_map(|def| match def.properties.as_slice() {
            [property] => Some((def.label.as_str(), property.as_str())),
            _ => None,
        })
        .collect();
    let wanted: HashSet<String> = keys
        .iter()
        .map(|(label, key)| implicit_key_name(label, key))
        .collect();
    let stale_rows: Vec<&ConstraintDef> = held_constraints
        .iter()
        .filter(|def| {
            def.name.starts_with(IMPLICIT_KEY_PREFIX)
                && (!wanted.contains(&def.name) || is_old_implicit(def))
        })
        .collect();
    let held_index_names: HashSet<&str> = held_indexes
        .iter()
        .map(|ix| ix.name.as_str())
        .filter(|name| !stale_rows.iter().any(|stale| stale.name == *name))
        .collect();
    let mut ops = Vec::new();
    for stale in stale_rows {
        let had_index = held_indexes.iter().any(|ix| ix.name == stale.name);
        ops.push(RedoOp::DropConstraint {
            name: stale.name.clone(),
        });
        if had_index {
            ops.push(RedoOp::DropIndex {
                name: stale.name.clone(),
            });
        }
    }
    for (label, key) in keys {
        let name = implicit_key_name(label, key);
        if covered.contains(&(label.as_str(), key.as_str())) {
            continue;
        }
        let def = ConstraintDef {
            name,
            relationship: false,
            label: label.clone(),
            properties: vec![key.clone()],
            kind: key_kind.to_string(),
            property_type: None,
            enforced_label: None,
        };
        let backing = crate::redo::constraint_backing_pair(&def)?;
        ops.push(RedoOp::create_constraint(def));
        if let Some((row, detail)) = backing {
            if !held_index_names.contains(row.name.as_str()) {
                ops.push(crate::exec::ddl::index_detail_op(
                    &row.name,
                    detail,
                    &BTreeMap::new(),
                ));
                ops.push(RedoOp::CreateIndex {
                    name: row.name,
                    label: row.label,
                    property: row.property,
                });
            }
        }
    }
    Ok(ops)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys() -> BTreeMap<String, String> {
        BTreeMap::from([("Person".to_string(), "name".to_string())])
    }

    #[test]
    fn a_learned_key_installs_the_constraint_its_backing_index_and_detail() {
        let ops = implicit_key_constraint_ops(&[], &[], &keys()).unwrap();
        assert_eq!(ops.len(), 3, "{ops:?}");
        assert!(
            matches!(&ops[0], RedoOp::CreateConstraint { name, kind, .. }
            if name == "markdown_key_Person_name" && kind == "key")
        );
        assert!(matches!(&ops[1], RedoOp::CatalogIndexDetail { .. }));
        assert!(matches!(&ops[2], RedoOp::CreateIndex { .. }));
    }

    #[test]
    fn a_key_the_catalog_already_constrains_adds_nothing() {
        let held = ConstraintDef {
            name: "person_name_key".into(),
            relationship: false,
            label: "Person".into(),
            properties: vec!["name".into()],
            kind: "key".into(),
            property_type: None,
            enforced_label: None,
        };
        assert!(implicit_key_constraint_ops(&[held], &[], &keys())
            .unwrap()
            .is_empty());
    }

    #[test]
    fn re_applying_over_its_own_rows_adds_nothing() {
        let ops = implicit_key_constraint_ops(&[], &[], &keys()).unwrap();
        let Some(def) = ops.first().and_then(RedoOp::constraint_def) else {
            panic!("no constraint op: {ops:?}");
        };
        assert!(implicit_key_constraint_ops(&[def], &[], &keys())
            .unwrap()
            .is_empty());
    }

    #[test]
    fn a_changed_key_drops_the_stale_row_and_installs_the_new_one() {
        let stale = implicit_key_constraint_ops(&[], &[], &keys()).unwrap();
        let held = stale[0].constraint_def().unwrap();
        let held_index = IndexDef {
            name: held.name.clone(),
            label: "Person".into(),
            property: "name".into(),
        };
        let renamed = BTreeMap::from([("Person".to_string(), "title".to_string())]);
        let ops = implicit_key_constraint_ops(&[held], &[held_index], &renamed).unwrap();
        assert!(
            matches!(&ops[0], RedoOp::DropConstraint { name } if name == "markdown_key_Person_name")
        );
        assert!(matches!(&ops[1], RedoOp::DropIndex { .. }));
        assert!(
            matches!(&ops[2], RedoOp::CreateConstraint { name, .. } if name == "markdown_key_Person_title")
        );
    }

    #[test]
    fn an_old_unique_implicit_row_is_replaced_by_the_node_key_with_its_index() {
        let mut old = implicit_key_constraint_ops(&[], &[], &keys()).unwrap()[0]
            .constraint_def()
            .unwrap();
        old.kind = "unique".into();
        let held_index = IndexDef {
            name: old.name.clone(),
            label: "Person".into(),
            property: "name".into(),
        };
        let ops = implicit_key_constraint_ops(&[old], &[held_index], &keys()).unwrap();
        assert!(
            matches!(&ops[0], RedoOp::DropConstraint { name } if name == "markdown_key_Person_name")
        );
        assert!(matches!(&ops[1], RedoOp::DropIndex { .. }));
        assert!(
            matches!(&ops[2], RedoOp::CreateConstraint { name, kind, .. }
            if name == "markdown_key_Person_name" && kind == "key")
        );
        assert!(ops
            .iter()
            .any(|op| matches!(op, RedoOp::CreateIndex { .. })));
    }
}
