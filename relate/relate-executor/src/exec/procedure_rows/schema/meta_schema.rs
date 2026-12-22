//! `apoc.meta.schema` (ADR-0846): the APOC meta-schema map Neo4j's MCP
//! server (`mcp-neo4j-cypher`) reads for `get_neo4j_schema`
//! (relatedb/relate#1500). One map keyed by label and relationship type,
//! built from the ADR-0112 inferred-schema scan plus the catalog's
//! index/constraint facts. The `config` argument is accepted and ignored —
//! every count is exact (upstream's sampled per-direction counts are an
//! artifact the consumer never reads).

use std::collections::{BTreeMap, BTreeSet};

use relate_core::{bare_type_name, Result, Value};
use relate_model::EntityKind;

use crate::exec::catalog::{constraint_kind_and_entity, count_value, string_list};
use crate::overlay::ExecGraph;

/// One property's inferred facts within its category: the distinct bare
/// type names observed and whether any observation was a list.
#[derive(Default)]
struct MetaProperty {
    type_names: BTreeSet<String>,
    array: bool,
}

/// The catalog's schema flags for one `(entity, property)` pair — one
/// entry per pair, the entity kind encoded in the map key so a node flag
/// can never leak onto a relationship entry.
#[derive(Default, Clone, Copy)]
struct PropertyFlags {
    indexed: bool,
    unique: bool,
    exists: bool,
}

/// The catalog's schema flags, keyed by `(entity kind, label-or-type,
/// property)`. The key's one construction and the absent-entry default
/// live on the two methods, so no caller re-spells the tuple.
#[derive(Default)]
struct CatalogFlags(BTreeMap<(EntityKind, String, String), PropertyFlags>);

impl CatalogFlags {
    /// The mutable flags entry for one pair, created on first write.
    fn entry(&mut self, entity: EntityKind, name: &str, property: &str) -> &mut PropertyFlags {
        self.0
            .entry((entity, name.to_string(), property.to_string()))
            .or_default()
    }

    /// The pair's flags, the zero value when the catalog says nothing.
    fn flags_for(&self, entity: EntityKind, name: &str, property: &str) -> PropertyFlags {
        self.0
            .get(&(entity, name.to_string(), property.to_string()))
            .copied()
            .unwrap_or_default()
    }
}

impl MetaProperty {
    fn observe(&mut self, value: &Value) {
        // A list-typed property reports upstream's `type: "LIST"` with
        // `array: true`; the element type is not part of the contract.
        // List-ness is the typed variant (a byte array renders as a list
        // of integers, ADR-0327), never the rendered name's prefix.
        if matches!(value, Value::List(_) | Value::Bytes(_)) {
            self.array = true;
            self.type_names.insert("LIST".into());
        } else {
            self.type_names.insert(bare_type_name(value));
        }
    }

    /// The shared core of both entry-point renderings: the fields every
    /// property map carries.
    fn base_value(&self, flags: &PropertyFlags) -> BTreeMap<String, Value> {
        let type_name = self
            .type_names
            .iter()
            .cloned()
            .collect::<Vec<_>>()
            .join(" | ");
        BTreeMap::from([
            ("type".into(), Value::String(type_name.into())),
            ("array".into(), Value::Bool(self.array)),
            ("existence".into(), Value::Bool(flags.exists)),
            ("indexed".into(), Value::Bool(flags.indexed)),
        ])
    }

    /// A node entry's property map: the shared fields plus `unique`
    /// (upstream's node entries carry it).
    fn node_value(&self, flags: &PropertyFlags) -> Value {
        let mut map = self.base_value(flags);
        map.insert("unique".into(), Value::Bool(flags.unique));
        Value::map(map)
    }

    /// A relationship entry's property map: the shared fields only —
    /// upstream's relationship entries omit `unique`, so the renderer,
    /// not the capture, decides which keys the output shape carries.
    fn relationship_value(&self, flags: &PropertyFlags) -> Value {
        Value::map(self.base_value(flags))
    }
}

/// One label's accumulated entry: entity count, inferred properties, and
/// the per-relationship-type adjacency the `relationships` block renders.
#[derive(Default)]
struct LabelEntry {
    count: u64,
    properties: BTreeMap<String, MetaProperty>,
    /// Per relationship type: the outgoing and incoming halves. A type
    /// the label carries in both directions (a self-loop such as
    /// `(:Person)-[:FOLLOWS]->(:Person)`) renders its `out` half —
    /// upstream's choice on the recorded contract graph.
    relationships: BTreeMap<String, LabelRelAdjacency>,
}

/// One relationship type's accumulated entry: entity count and inferred
/// properties.
#[derive(Default)]
struct RelTypeEntry {
    count: u64,
    properties: BTreeMap<String, MetaProperty>,
}

/// A label's adjacency in one relationship type: the two directions.
#[derive(Default)]
struct LabelRelAdjacency {
    out: DirectionHalf,
    incoming: DirectionHalf,
}

/// One direction of a label's adjacency: the count and the other end's
/// labels.
#[derive(Default)]
struct DirectionHalf {
    count: u64,
    other_labels: BTreeSet<String>,
}

impl DirectionHalf {
    /// Record one relationship touching the label in this direction.
    fn record(&mut self, other_labels: &[String]) {
        self.count += 1;
        self.other_labels.extend(other_labels.iter().cloned());
    }
}

/// Read the flags from the view's catalog: the resolved index facts
/// (constraint-backed indexes included) and the named constraints, both
/// classified through the catalog's canonical kind/entity binding.
fn capture_catalog_flags(graph: &ExecGraph<'_>) -> Result<CatalogFlags> {
    let mut flags = CatalogFlags::default();
    for index in graph.index_facts()? {
        let entity = EntityKind::from_relationship_flag(index.relationship);
        for label in &index.labels {
            for property in &index.properties {
                flags.entry(entity, label, property).indexed = true;
            }
        }
    }
    for constraint in graph.named_constraints() {
        // An unparseable kind tag carries no flag (fail closed, the
        // catalog's own policy).
        let (Some(kind), entity) = constraint_kind_and_entity(&constraint) else {
            continue;
        };
        for property in &constraint.properties {
            let entry = flags.entry(entity, &constraint.label, property);
            entry.unique |= kind.enforces_uniqueness();
            entry.exists |= kind.enforces_property_presence();
        }
    }
    Ok(flags)
}

/// Phase 1: the per-label node entries. Upstream keys the map by single
/// label, so a multi-label node contributes to each of its labels'
/// entries.
fn label_entries(graph: &ExecGraph<'_>) -> BTreeMap<String, LabelEntry> {
    let mut labels: BTreeMap<String, LabelEntry> = BTreeMap::new();
    for id in graph.all_node_ids() {
        let Some(node) = graph.node(id) else {
            continue;
        };
        for label in node.labels().iter() {
            let entry = labels.entry(label.clone()).or_default();
            entry.count += 1;
            for (key, value) in node.properties().iter() {
                entry
                    .properties
                    .entry(key.clone())
                    .or_default()
                    .observe(value);
            }
        }
    }
    labels
}

/// Phase 2: the per-type relationship entries, plus the adjacency halves
/// recorded on the endpoint labels' entries.
fn rel_type_entries(
    graph: &ExecGraph<'_>,
    labels: &mut BTreeMap<String, LabelEntry>,
) -> BTreeMap<String, RelTypeEntry> {
    let mut rel_types: BTreeMap<String, RelTypeEntry> = BTreeMap::new();
    for id in graph.all_rel_ids() {
        let Some(rel) = graph.rel(id) else {
            continue;
        };
        let type_entry = rel_types.entry(rel.rel_type().to_string()).or_default();
        type_entry.count += 1;
        for (key, value) in rel.properties().iter() {
            type_entry
                .properties
                .entry(key.clone())
                .or_default()
                .observe(value);
        }
        let start_labels = graph.node_labels(rel.start).unwrap_or_default();
        let end_labels = graph.node_labels(rel.end).unwrap_or_default();
        for label in &start_labels {
            labels
                .entry(label.clone())
                .or_default()
                .relationships
                .entry(rel.rel_type().to_string())
                .or_default()
                .out
                .record(&end_labels);
        }
        for label in &end_labels {
            labels
                .entry(label.clone())
                .or_default()
                .relationships
                .entry(rel.rel_type().to_string())
                .or_default()
                .incoming
                .record(&start_labels);
        }
    }
    rel_types
}

/// Phase 3: render the accumulated entries into the contract map. Each
/// relationship type's property map is rendered once and shared by the
/// type's top-level entry and every adjacency block that repeats it.
fn meta_schema_value(
    labels: BTreeMap<String, LabelEntry>,
    rel_types: BTreeMap<String, RelTypeEntry>,
    flags: &CatalogFlags,
) -> Value {
    let rel_properties: BTreeMap<String, Value> = rel_types
        .iter()
        .map(|(rel_type, entry)| {
            (
                rel_type.clone(),
                rel_properties_value(rel_type, entry, flags),
            )
        })
        .collect();
    let mut value = BTreeMap::new();
    for (label, entry) in labels {
        value.insert(
            label.clone(),
            node_entry_value(&label, entry, flags, &rel_properties),
        );
    }
    for (rel_type, entry) in &rel_types {
        let properties = rel_properties
            .get(rel_type)
            .expect("every relationship type's property map is rendered above")
            .clone();
        value.insert(rel_type.clone(), rel_entry_value(entry.count, properties));
    }
    Value::map(value)
}

/// Rows for `apoc.meta.schema`: exactly one row, its `value` the
/// meta-schema map (empty on an empty graph).
pub(crate) fn apoc_meta_schema_rows(graph: &ExecGraph<'_>) -> Result<Vec<BTreeMap<String, Value>>> {
    let flags = capture_catalog_flags(graph)?;
    let mut labels = label_entries(graph);
    let rel_types = rel_type_entries(graph, &mut labels);
    Ok(vec![BTreeMap::from([(
        "value".into(),
        meta_schema_value(labels, rel_types, &flags),
    )])])
}

/// One label's node entry: `{type: "node", count, labels, properties,
/// relationships}`.
fn node_entry_value(
    label: &str,
    entry: LabelEntry,
    flags: &CatalogFlags,
    rel_properties: &BTreeMap<String, Value>,
) -> Value {
    let properties: BTreeMap<String, Value> = entry
        .properties
        .into_iter()
        .map(|(name, property)| {
            let flags = flags.flags_for(EntityKind::Node, label, &name);
            (name, property.node_value(&flags))
        })
        .collect();
    Value::map(BTreeMap::from([
        ("type".into(), Value::String("node".into())),
        ("count".into(), count_value(entry.count)),
        // Upstream fills `labels` with co-occurring labels; the inferred
        // scan does not track co-occurrence and the consumer does not
        // read it (ADR-0846).
        ("labels".into(), Value::List(Vec::new().into())),
        ("properties".into(), Value::map(properties)),
        (
            "relationships".into(),
            relationships_value(entry.relationships, rel_properties),
        ),
    ]))
}

/// A label entry's `relationships` block: one adjacency value per
/// relationship type, each repeating the type's pre-rendered property
/// map (upstream's shape; the recorded contract carries it).
fn relationships_value(
    relationships: BTreeMap<String, LabelRelAdjacency>,
    rel_properties: &BTreeMap<String, Value>,
) -> Value {
    Value::map(
        relationships
            .into_iter()
            .map(|(rel_type, adjacency)| {
                // Every adjacency type has a rendered property map: the
                // same relationship walk records both.
                let properties = rel_properties
                    .get(&rel_type)
                    .expect("every adjacency relationship type has a rendered property map")
                    .clone();
                (rel_type, adjacency_value(adjacency, properties))
            })
            .collect::<BTreeMap<String, Value>>(),
    )
}

/// One relationship type's adjacency block within a label's
/// `relationships` map: the `out` half when the label carries the type in
/// both directions.
fn adjacency_value(adjacency: LabelRelAdjacency, properties: Value) -> Value {
    let (direction, half) = if adjacency.out.count > 0 {
        ("out", adjacency.out)
    } else {
        ("in", adjacency.incoming)
    };
    Value::map(BTreeMap::from([
        ("count".into(), count_value(half.count)),
        ("direction".into(), Value::String(direction.into())),
        ("labels".into(), string_list(half.other_labels)),
        ("properties".into(), properties),
    ]))
}

/// A relationship type's property map: the shared fields per key, flags
/// from the catalog's relationship side.
fn rel_properties_value(rel_type: &str, entry: &RelTypeEntry, flags: &CatalogFlags) -> Value {
    Value::map(
        entry
            .properties
            .iter()
            .map(|(name, property)| {
                let flags = flags.flags_for(EntityKind::Relationship, rel_type, name);
                (name.clone(), property.relationship_value(&flags))
            })
            .collect::<BTreeMap<String, Value>>(),
    )
}

/// One relationship type's entry: `{type: "relationship", count,
/// properties}`.
fn rel_entry_value(count: u64, properties: Value) -> Value {
    Value::map(BTreeMap::from([
        ("type".into(), Value::String("relationship".into())),
        ("count".into(), count_value(count)),
        ("properties".into(), properties),
    ]))
}

#[cfg(test)]
mod tests {
    use super::super::super::test_helpers::{rows, string};
    use super::*;
    use crate::graph::Graph;
    use crate::test_support::map;

    /// The one-row map of a fixture graph: two `:Person` nodes (one with
    /// an optional `born`), a `KNOWS` self-loop with `since`.
    fn fixture() -> Graph {
        let graph = Graph::default();
        let a = graph
            .create_node(
                vec!["Person".into()],
                map(&[("name", string("a")), ("born", Value::Int(1970))]),
            )
            .unwrap();
        let b = graph
            .create_node(vec!["Person".into()], map(&[("name", string("b"))]))
            .unwrap();
        graph
            .create_rel(a, b, "KNOWS".into(), map(&[("since", Value::Int(2020))]))
            .unwrap();
        graph
    }

    /// The `value` map of the fixture's one row.
    fn value_map(graph: &Graph) -> Value {
        let rows = rows(graph, "apoc.meta.schema");
        assert_eq!(rows.len(), 1, "apoc.meta.schema yields exactly one row");
        rows.into_iter().next().unwrap()["value"].clone()
    }

    fn map_get<'v>(value: &'v Value, key: &str) -> &'v Value {
        match value {
            Value::Map(map) => &map[key],
            // The type name, not the value: a value can carry a Uuid, and
            // debug-printing it trips the cleartext-logging scan.
            other => panic!("expected a map, got {}", bare_type_name(other)),
        }
    }

    #[test]
    fn node_and_relationship_entries_follow_the_recorded_contract() {
        let value = value_map(&fixture());

        let person = map_get(&value, "Person");
        assert_eq!(map_get(person, "type"), &string("node"));
        assert_eq!(map_get(person, "count"), &Value::Int(2));
        assert_eq!(map_get(person, "labels"), &Value::List(Vec::new().into()));
        let properties = map_get(person, "properties");
        let name = map_get(properties, "name");
        assert_eq!(map_get(name, "type"), &string("STRING"));
        assert_eq!(map_get(name, "array"), &Value::Bool(false));
        assert_eq!(map_get(name, "existence"), &Value::Bool(false));
        assert_eq!(map_get(name, "unique"), &Value::Bool(false));
        // `born` sits on one of the two nodes; the entry still reports it.
        assert_eq!(
            map_get(map_get(properties, "born"), "type"),
            &string("INTEGER")
        );

        // The self-loop renders its `out` half, other end `:Person`.
        let knows = map_get(map_get(person, "relationships"), "KNOWS");
        assert_eq!(map_get(knows, "direction"), &string("out"));
        assert_eq!(map_get(knows, "count"), &Value::Int(1));
        assert_eq!(
            map_get(knows, "labels"),
            &Value::List(vec![string("Person")].into())
        );
        // The adjacency block repeats the type's property map.
        assert_eq!(
            map_get(map_get(knows, "properties"), "since"),
            map_get(map_get(map_get(&value, "KNOWS"), "properties"), "since")
        );

        let rel = map_get(&value, "KNOWS");
        assert_eq!(map_get(rel, "type"), &string("relationship"));
        assert_eq!(map_get(rel, "count"), &Value::Int(1));
        let since = map_get(map_get(rel, "properties"), "since");
        assert_eq!(map_get(since, "type"), &string("INTEGER"));
        // Relationship property entries omit `unique` (upstream's shape).
        assert!(!matches!(map_get(rel, "properties"), Value::Map(m)
                if matches!(&m["since"], Value::Map(p) if p.contains_key("unique"))));
    }

    #[test]
    fn list_property_reports_list_type_with_array_flag() {
        let graph = Graph::default();
        graph
            .create_node(
                vec!["Act".into()],
                map(&[(
                    "roles",
                    Value::List(vec![string("Dom"), string("Cobb")].into()),
                )]),
            )
            .unwrap();
        let value = value_map(&graph);
        let roles = map_get(map_get(map_get(&value, "Act"), "properties"), "roles");
        assert_eq!(map_get(roles, "type"), &string("LIST"));
        assert_eq!(map_get(roles, "array"), &Value::Bool(true));
    }

    #[test]
    fn multi_label_node_contributes_to_each_label() {
        let graph = Graph::default();
        graph
            .create_node(vec!["A".into(), "B".into()], map(&[("x", Value::Int(1))]))
            .unwrap();
        let value = value_map(&graph);
        for label in ["A", "B"] {
            let entry = map_get(&value, label);
            assert_eq!(map_get(entry, "count"), &Value::Int(1), "{label}");
            assert!(
                matches!(map_get(entry, "properties"), Value::Map(m) if m.contains_key("x")),
                "{label}"
            );
        }
    }

    #[test]
    fn catalog_flags_mark_indexed_unique_and_existence() {
        let graph = Graph::default();
        let run = crate::exec::test_support::exec_autocommit;
        run(
            &graph,
            "CREATE (:Person {name: 'a', born: 1970})-[:KNOWS {since: 2020}]->(:Person {name: 'b'})",
        )
        .unwrap();
        run(
            &graph,
            "CREATE CONSTRAINT person_name FOR (n:Person) REQUIRE n.name IS UNIQUE",
        )
        .unwrap();
        run(
            &graph,
            "CREATE INDEX person_born FOR (n:Person) ON (n.born)",
        )
        .unwrap();
        run(
            &graph,
            "CREATE CONSTRAINT knows_since FOR ()-[r:KNOWS]-() REQUIRE r.since IS NOT NULL",
        )
        .unwrap();

        let value = value_map(&graph);
        let properties = map_get(map_get(&value, "Person"), "properties");
        let name = map_get(properties, "name");
        assert_eq!(map_get(name, "unique"), &Value::Bool(true));
        // The uniqueness constraint's backing index marks it indexed.
        assert_eq!(map_get(name, "indexed"), &Value::Bool(true));
        let born = map_get(properties, "born");
        assert_eq!(map_get(born, "indexed"), &Value::Bool(true));
        assert_eq!(map_get(born, "unique"), &Value::Bool(false));
        let since = map_get(map_get(map_get(&value, "KNOWS"), "properties"), "since");
        assert_eq!(map_get(since, "existence"), &Value::Bool(true));
    }

    #[test]
    fn empty_graph_yields_one_empty_map() {
        let value = value_map(&Graph::default());
        assert!(matches!(&value, Value::Map(m) if m.is_empty()));
    }

    /// The mcp-neo4j-cypher call shape: a config map is accepted and
    /// ignored, and the zero-arg form answers the same row.
    #[test]
    fn config_is_accepted_and_ignored() {
        let graph = fixture();
        for query in [
            "CALL apoc.meta.schema()",
            "CALL apoc.meta.schema({sample: 1000})",
            "CALL apoc.meta.schema(null)",
        ] {
            let result = crate::exec::test_support::exec_cypher(&graph, query);
            assert_eq!(result.rows.len(), 1, "{query}");
            assert_eq!(result.rows[0].len(), 1, "{query}");
        }
    }
}
