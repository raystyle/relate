//! `get_schema` backing: infer the store's schema from the catalog and a
//! sampled scan, in the reference `mcp-neo4j-cypher` server's output shape
//! (ADR-0232 §4).
//!
//! The result is a JSON object keyed by node label:
//!
//! ```json
//! {
//!   "Person": {
//!     "type": "node",
//!     "count": 2,
//!     "properties": {"name": {"type": "String"}},
//!     "relationships": {
//!       "KNOWS": {
//!         "direction": "out",
//!         "labels": ["Person"],
//!         "properties": {"since": {"type": "Integer"}}
//!       }
//!     }
//!   }
//! }
//! ```
//!
//! `count` is exact; property *types* are inferred from a sampled scan
//! (`sample_size` nodes and relationships per label, `-1` for a full scan)
//! because the property graph stores no per-label type declarations. Mixed
//! types on one key keep the first type seen. Labels come from the engine
//! catalog (`CALL db.labels()`); nodes with no label are outside the
//! per-label shape, as in the reference server's APOC-based answer.

use std::collections::{BTreeMap, BTreeSet};

use relate::{Connection, QueryResult, Value};
use relate_model::identifier::quote_identifier_always;
use serde::Serialize;

use crate::tools::ToolError;

const COL_LABEL: &str = "label";
const COL_COUNT: &str = "count";
const COL_NODE: &str = "node";
const COL_REL_TYPE: &str = "rel_type";
const COL_TARGET_LABELS: &str = "target_labels";
const COL_PROPS: &str = "props";

/// One inferred property-type entry (`{"type": "String"}`).
#[derive(Serialize)]
struct PropertySchema {
    #[serde(rename = "type")]
    kind: &'static str,
}

/// Fixed wire discriminant for node schema entries (`"node"`).
#[derive(Serialize)]
enum NodeKind {
    #[serde(rename = "node")]
    Node,
}

/// Fixed wire discriminant for outgoing relationship schema entries (`"out"`).
#[derive(Default, Serialize)]
enum Direction {
    #[default]
    #[serde(rename = "out")]
    Out,
}

/// One node-label schema entry, typed so optional empty maps omit through
/// serde instead of hand-assembled JSON plumbing.
#[derive(Serialize)]
pub struct LabelSchema {
    #[serde(rename = "type")]
    kind: NodeKind,
    count: i64,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    properties: BTreeMap<String, PropertySchema>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    relationships: BTreeMap<String, RelSchema>,
}

/// The per-relationship-type accumulation, typed so rows fold directly into
/// the wire shape and serialize once at the end.
#[derive(Default, Serialize)]
struct RelSchema {
    direction: Direction,
    /// The target labels seen, deduplicated and ordered.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    labels: BTreeSet<String>,
    /// The property-key → inferred-type entries.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    properties: BTreeMap<String, PropertySchema>,
}

/// Fold sampled `(key, value)` property entries into `properties`, skipping
/// `null` values (which say nothing about a key's type) and keeping the first
/// non-null type seen per key.
fn merge_sampled_properties<'a>(
    properties: &mut BTreeMap<String, PropertySchema>,
    entries: impl IntoIterator<Item = (&'a String, &'a Value)>,
) {
    for (key, value) in entries {
        if let Some(kind) = value_type(value) {
            properties
                .entry(key.clone())
                .or_insert(PropertySchema { kind });
        }
    }
}

/// Collect the schema map for every label on `conn` (already armed with the
/// server's statement timeout). `sample_size` is the per-label scan bound:
/// `Some(n)` samples at most n nodes and relationships, `None` is a full scan
/// (the wire/CLI edge's `-1`, already converted by the caller).
///
/// Public for the same contract embedded hosts reuse: the daemon's
/// `get_schema` IPC method renders this one shape (the reference
/// server's), never a second schema vocabulary.
pub fn collect_schema(
    conn: &mut Connection,
    sample_size: Option<u64>,
) -> Result<BTreeMap<String, LabelSchema>, ToolError> {
    let labels_result = conn.query("CALL db.labels()")?;
    // An empty store answers with no rows at all (and then the executor
    // may report no columns either), so the empty check comes first.
    if labels_result.rows.is_empty() {
        return Ok(BTreeMap::new());
    }
    let label_col = column(&labels_result, COL_LABEL)?;
    let mut schema = BTreeMap::new();
    for row in &labels_result.rows {
        let label = string_cell(row, label_col)?;
        schema.insert(label.to_string(), label_entry(conn, label, sample_size)?);
    }
    Ok(schema)
}

/// The schema entry for one label, as a readable three-step pipeline:
/// exact count, sampled property types, sampled outgoing relationships.
fn label_entry(
    conn: &mut Connection,
    label: &str,
    sample_size: Option<u64>,
) -> Result<LabelSchema, ToolError> {
    let ident = quote_identifier_always(label);
    let limit = LimitClause(sample_size);

    // `count(n)` contract: exactly one integer row. A shape violation is a
    // tool error, never a plausible-looking `"count": 0`.
    let count_result = conn.query(&format!("MATCH (n:{ident}) RETURN count(n) AS {COL_COUNT}"))?;
    let count_col = column(&count_result, COL_COUNT)?;
    let count_row = count_result
        .rows
        .first()
        .ok_or_else(|| ToolError::engine("the schema count query returned no row"))?;
    let count = read_cell(count_row, count_col, |v| v.as_int().ok_or("integer"))?;

    let mut properties = BTreeMap::new();
    let nodes = conn.query(&format!("MATCH (n:{ident}) RETURN n AS {COL_NODE}{limit}"))?;
    let node_col = column(&nodes, COL_NODE)?;
    for row in &nodes.rows {
        let node = node_cell(row, node_col)?;
        merge_sampled_properties(&mut properties, node.properties().iter());
    }

    let rels = conn.query(&format!(
        "MATCH (n:{ident})-[r]->(m) \
         RETURN type(r) AS {COL_REL_TYPE}, labels(m) AS {COL_TARGET_LABELS}, \
         properties(r) AS {COL_PROPS}{limit}"
    ))?;
    let relationships = fold_relationship_rows(&rels)?;

    Ok(LabelSchema {
        kind: NodeKind::Node,
        count,
        properties,
        relationships,
    })
}

/// Fold the relationship sample rows into the wire `relationships` map:
/// `{TYPE: {"direction": "out", "labels": […], "properties": {…}}}`.
fn fold_relationship_rows(rels: &QueryResult) -> Result<BTreeMap<String, RelSchema>, ToolError> {
    let type_col = column(rels, COL_REL_TYPE)?;
    let labels_col = column(rels, COL_TARGET_LABELS)?;
    let props_col = column(rels, COL_PROPS)?;
    let mut by_type: BTreeMap<String, RelSchema> = BTreeMap::new();
    for row in &rels.rows {
        let rel_type = string_cell(row, type_col)?;
        let targets = string_list_cell(row, labels_col)?;
        let props = map_cell(row, props_col)?;
        let entry = by_type.entry(rel_type.to_string()).or_default();
        entry.labels.extend(targets.into_iter().map(str::to_owned));
        merge_sampled_properties(&mut entry.properties, props.iter());
    }
    Ok(by_type)
}

/// The `LIMIT n` suffix for a sampling query; empty for a full scan.
struct LimitClause(Option<u64>);

impl std::fmt::Display for LimitClause {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0 {
            Some(n) => write!(f, " LIMIT {n}"),
            None => Ok(()),
        }
    }
}

/// A resolved result column handle pairing its index with its name so every
/// cell read names the column once and the pair cannot drift.
#[derive(Clone, Copy)]
struct Column {
    index: usize,
    name: &'static str,
}

/// Resolve `name` in `result`'s header into a [`Column`] handle, or fail loud.
fn column(result: &QueryResult, name: &'static str) -> Result<Column, ToolError> {
    result
        .header
        .columns
        .iter()
        .position(|c| c == name)
        .map(|index| Column { index, name })
        .ok_or_else(|| {
            ToolError::engine(format!(
                "schema query result is missing the \"{name}\" column"
            ))
        })
}

/// Read one cell from a schema query row, failing loudly when the column is
/// absent instead of silently skipping the row.
fn cell(row: &[Value], col: Column) -> Result<&Value, ToolError> {
    row.get(col.index).ok_or_else(|| {
        ToolError::engine(format!(
            "schema query row is missing the \"{}\" cell",
            col.name
        ))
    })
}

fn wrong_cell_type(col: Column, expected: &str) -> ToolError {
    ToolError::engine(format!(
        "schema query column \"{}\" returned a non-{expected} cell",
        col.name
    ))
}

fn read_cell<'a, T>(
    row: &'a [Value],
    col: Column,
    read: impl FnOnce(&'a Value) -> Result<T, &'static str>,
) -> Result<T, ToolError> {
    read(cell(row, col)?).map_err(|expected| wrong_cell_type(col, expected))
}

fn string_cell(row: &[Value], col: Column) -> Result<&str, ToolError> {
    read_cell(row, col, |value| value.as_string().ok_or("string"))
}

fn node_cell(row: &[Value], col: Column) -> Result<&relate::Node, ToolError> {
    read_cell(row, col, |value| match value {
        Value::Node(node) => Ok(node.as_ref()),
        _ => Err("node"),
    })
}

fn map_cell(row: &[Value], col: Column) -> Result<&relate::ValueMap, ToolError> {
    read_cell(row, col, |value| match value {
        Value::Map(map) => Ok(map.as_ref()),
        _ => Err("map"),
    })
}

/// Extract a list of strings from one schema query cell, failing loudly with
/// the uniform column-named refusal if the cell is not a list or any element
/// is not a string.
fn string_list_cell(row: &[Value], col: Column) -> Result<Vec<&str>, ToolError> {
    let items = read_cell(row, col, |value| match value {
        Value::List(items) => Ok(items.as_slice()),
        _ => Err("list"),
    })?;
    items
        .iter()
        .map(|item| {
            item.as_string().ok_or_else(|| {
                ToolError::engine(format!(
                    "schema query column \"{}\" returned a non-string list element",
                    col.name
                ))
            })
        })
        .collect()
}

/// The schema type name for a sampled value; `None` for `null` (a null
/// sample says nothing about the key's type).
fn value_type(value: &Value) -> Option<&'static str> {
    match value {
        Value::Null => None,
        // `get_schema` buckets all temporal kinds under `"Temporal"` rather
        // than per-kind spellings (`Date`, `DateTime`, …); every other kind
        // uses the engine's canonical CamelCase value name.
        Value::Temporal(_) => Some("Temporal"),
        other => Some(relate_core::camel_value_name(other)),
    }
}

#[cfg(test)]
mod tests {
    use relate::Database;
    use serde_json::{json, Value as Json};

    use super::*;

    fn seeded_db() -> Database {
        let db = Database::open(":memory:").unwrap();
        let mut conn = db.connect().unwrap();
        conn.query(
            "CREATE (a:Person {name: 'Ada', born: 1815})-[:KNOWS {since: 1843}]->(b:Person {name: 'Bob'})",
        )
        .unwrap();
        conn.query("CREATE (:City {name: 'Paris', lat: 48.85})")
            .unwrap();
        db
    }

    fn schema_json(db: &Database, sample_size: Option<u64>) -> Json {
        let mut conn = db.connect().unwrap();
        serde_json::to_value(collect_schema(&mut conn, sample_size).unwrap()).unwrap()
    }

    #[test]
    fn schema_matches_the_reference_output_shape() {
        let schema = schema_json(&seeded_db(), Some(1000));
        let person = &schema["Person"];
        assert_eq!(person["type"], json!("node"));
        assert_eq!(person["count"], json!(2));
        assert_eq!(person["properties"]["name"]["type"], json!("String"));
        assert_eq!(person["properties"]["born"]["type"], json!("Integer"));
        let knows = &person["relationships"]["KNOWS"];
        assert_eq!(knows["direction"], json!("out"));
        assert_eq!(knows["labels"], json!(["Person"]));
        assert_eq!(knows["properties"]["since"]["type"], json!("Integer"));
        assert_eq!(schema["City"]["properties"]["lat"]["type"], json!("Float"));
    }

    #[test]
    fn sample_size_limits_the_scan() {
        let schema = schema_json(&seeded_db(), Some(1));
        // The count is exact even when sampling sees fewer nodes.
        assert_eq!(schema["Person"]["count"], json!(2));
        // None is the full scan.
        let schema = schema_json(&seeded_db(), None);
        assert_eq!(schema["Person"]["count"], json!(2));
    }

    #[test]
    fn empty_store_has_an_empty_schema() {
        let db = Database::open(":memory:").unwrap();
        assert_eq!(schema_json(&db, Some(1000)), json!({}));
    }

    #[test]
    fn backticked_labels_round_trip_through_the_sampling_queries() {
        let db = Database::open(":memory:").unwrap();
        let mut conn = db.connect().unwrap();
        conn.query("CREATE (n:`we``ird` {name: 'x'})").unwrap();
        let schema = schema_json(&db, Some(1000));
        assert_eq!(schema["we`ird"]["count"], json!(1));
    }

    /// Plan item 1.18: `get_schema` writes each label into its sampling
    /// queries through `quote_identifier_always`; every name of the shared
    /// hostile corpus must come back as its own schema entry with the count
    /// and the sampled property key it was created with.
    #[test]
    fn every_hostile_label_round_trips_through_the_sampling_queries() {
        use relate_test_support::hostile_names::hostile_names;
        for name in hostile_names() {
            let db = Database::open(":memory:").unwrap();
            let mut conn = db.connect().unwrap();
            let id = quote_identifier_always(&name);
            conn.query(&format!("CREATE (n:{id} {{{id}: 'x'}})-[:{id}]->(m)"))
                .unwrap_or_else(|e| panic!("{name:?}: {e}"));
            let schema = schema_json(&db, Some(1000));
            assert_eq!(schema[name.as_str()]["count"], json!(1), "{name:?}");
            assert_eq!(
                schema[name.as_str()]["properties"][name.as_str()]["type"],
                json!("String"),
                "{name:?}"
            );
            assert_eq!(
                schema[name.as_str()]["relationships"][name.as_str()]["direction"],
                json!("out"),
                "{name:?}"
            );
        }
    }
}
