//! The spill-backed graph the checkpoint codec dumps (ADR-0724). Nodes get
//! dense ids in input order; a fixed-width index record per row points at
//! its property bytes in an append-only file, so a row read is one window
//! hit. Catalog state (theater, indexes) is delegated to an empty engine
//! graph, so the checkpoint image is exactly what the engine writes.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use relate_catalog::{ConstraintDef, IndexDef};
use relate_core::{Error, Node, NodeId, PropertyMap, RelId, Relationship, Result, Value};
use relate_engine_api::redo::constraint_backing_pair;
use relate_engine_api::{
    legacy_property_encoding, props_json, CheckpointDirty, CheckpointDirtyMarks, CheckpointTheater,
    GlobalCounts, GraphExport, IndexDetailSpec, IndexKindSpec, RedoOp,
};
use relate_executor::Graph;
use relate_model::{ConstraintType, EntityKind};
use rustc_hash::FxHashMap;

use crate::codec::{decode, encode, to_u32, Cursor};
use crate::spill::{SpillReader, SpillWriter};
use crate::stats::TableCounts;

/// The one commit the import's store carries: the schema entries and the
/// checkpoint are written at it.
const IMPORT_COMMIT_TS: u64 = 1;
const NO_PROPS: u64 = u64::MAX;
const NODE_REC: usize = 16;
const REL_REC: usize = 32;

#[derive(Default)]
struct Interner {
    ids: FxHashMap<String, u32>,
    names: Vec<String>,
}

impl Interner {
    fn id(&mut self, name: &str) -> u32 {
        if let Some(id) = self.ids.get(name) {
            return *id;
        }
        let id = to_u32(self.names.len());
        self.ids.insert(name.to_string(), id);
        self.names.push(name.to_string());
        id
    }
}

pub struct GraphBuilder {
    keys: Interner,
    label_sets: FxHashMap<Vec<String>, u32>,
    label_list: Vec<Arc<Vec<String>>>,
    types: Interner,
    nodes: TableSpill,
    rels: TableSpill,
}

/// One entity table's spill while rows arrive: the fixed-size index records,
/// the property records they point at, and the counts of what the rows carry
/// (ADR-0864).
struct TableSpill {
    idx: SpillWriter,
    props: SpillWriter,
    counts: TableCounts,
    /// The property record being framed, and the interned key ids of the
    /// row being written, reused across rows.
    scratch: Vec<u8>,
    key_ids: Vec<u32>,
}

impl TableSpill {
    fn new() -> Result<Self> {
        Ok(Self {
            idx: SpillWriter::new().map_err(io)?,
            props: SpillWriter::new().map_err(io)?,
            counts: TableCounts::default(),
            scratch: Vec::new(),
            key_ids: Vec::new(),
        })
    }

    /// The rows appended so far: `append_props` counts each one, so the
    /// table's count has this one home.
    fn row_count(&self) -> i64 {
        i64::try_from(self.counts.rows()).expect("a table's row count fits an i64")
    }

    /// Append the table's index record for the row `append_props` just
    /// counted and return the row's dense id.
    fn push(&mut self, rec: &[u8]) -> Result<i64> {
        self.idx.append(rec).map_err(io)?;
        Ok(self.row_count() - 1)
    }

    /// Encode `props` (a length prefix, the count, then an interned key id and
    /// the value per property) through `scratch` and append the record to
    /// the table's property spill, returning its offset, or `NO_PROPS` for an empty slice. The one
    /// home of the property-record framing for nodes and relationships.
    fn append_props(&mut self, keys: &mut Interner, props: &[(&str, Value)]) -> Result<u64> {
        let (scratch, key_ids) = (&mut self.scratch, &mut self.key_ids);
        scratch.clear();
        key_ids.clear();
        let off = if props.is_empty() {
            NO_PROPS
        } else {
            scratch.extend_from_slice(&0u32.to_le_bytes());
            scratch.extend_from_slice(&to_u32(props.len()).to_le_bytes());
            for (key, value) in props {
                let id = keys.id(key);
                key_ids.push(id);
                scratch.extend_from_slice(&id.to_le_bytes());
                encode(value, scratch);
            }
            let len = to_u32(scratch.len() - 4);
            scratch[..4].copy_from_slice(&len.to_le_bytes());
            self.props.append(scratch).map_err(io)?
        };
        // The row is observed here with its values, whether or not it has any:
        // one fact, one place.
        self.counts.row(
            key_ids
                .iter()
                .copied()
                .zip(props.iter().map(|(_, value)| value)),
        );
        Ok(off)
    }
}

fn io(e: std::io::Error) -> Error {
    Error::storage(format!("import spill failed: {e}"))
}

impl GraphBuilder {
    pub fn new() -> Result<Self> {
        Ok(Self {
            keys: Interner::default(),
            label_sets: FxHashMap::default(),
            label_list: Vec::new(),
            types: Interner::default(),
            nodes: TableSpill::new()?,
            rels: TableSpill::new()?,
        })
    }

    /// Add a node, returning its dense id.
    pub fn add_node(&mut self, labels: &[String], props: &[(&str, Value)]) -> Result<NodeId> {
        let set = match self.label_sets.get(labels) {
            Some(id) => *id,
            None => {
                let id = to_u32(self.label_list.len());
                self.label_list.push(Arc::new(labels.to_vec()));
                self.label_sets.insert(labels.to_vec(), id);
                id
            }
        };
        let off = self.nodes.append_props(&mut self.keys, props)?;
        let mut rec = [0u8; NODE_REC];
        rec[..4].copy_from_slice(&set.to_le_bytes());
        rec[8..].copy_from_slice(&off.to_le_bytes());
        self.nodes.push(&rec)
    }

    pub fn add_rel(
        &mut self,
        start: NodeId,
        end: NodeId,
        rel_type: &str,
        props: &[(&str, Value)],
    ) -> Result<RelId> {
        let ty = self.types.id(rel_type);
        let off = self.rels.append_props(&mut self.keys, props)?;
        let mut rec = [0u8; REL_REC];
        rec[..8].copy_from_slice(&start.to_le_bytes());
        rec[8..16].copy_from_slice(&end.to_le_bytes());
        rec[16..20].copy_from_slice(&ty.to_le_bytes());
        rec[24..].copy_from_slice(&off.to_le_bytes());
        self.rels.push(&rec)
    }

    /// Seal the spill files and attach the schema entries (ADR-0724).
    ///
    /// `graph_type` is installed first, without validating rows: the run has
    /// already made every one conform (ADR-0751).
    pub fn finish(self, schema: SchemaEntries, graph_type: Option<&str>) -> Result<ImportGraph> {
        let catalog = install_schema(schema, graph_type)?;
        let key_rank = key_ranks(&self.keys.names);
        let node_counts = self.nodes.counts.global(&self.keys.names);
        let rel_counts = self.rels.counts.global(&self.keys.names);
        let (nodes, rels) = (self.nodes.row_count(), self.rels.row_count());
        Ok(ImportGraph {
            keys: self.keys.names,
            key_rank,
            label_list: self.label_list,
            types: self.types.names,
            node_idx: self.nodes.idx.finish().map_err(io)?,
            node_props: self.nodes.props.finish().map_err(io)?,
            rel_idx: self.rels.idx.finish().map_err(io)?,
            rel_props: self.rels.props.finish().map_err(io)?,
            nodes,
            rels,
            node_counts,
            rel_counts,
            catalog,
            fault: Mutex::new(None),
        })
    }
}

pub struct ImportGraph {
    keys: Vec<String>,
    /// Each interned key's position among all keys by name.
    key_rank: Vec<u32>,
    label_list: Vec<Arc<Vec<String>>>,
    types: Vec<String>,
    node_idx: SpillReader,
    node_props: SpillReader,
    rel_idx: SpillReader,
    rel_props: SpillReader,
    nodes: i64,
    rels: i64,
    /// The tables' counts under their key names, converted once at finish.
    node_counts: GlobalCounts,
    rel_counts: GlobalCounts,
    catalog: Graph,
    /// The first spill read or decode failure: the export trait answers
    /// `Option`, so a failure is latched here and the publish step fails the
    /// run on it instead of the checkpoint silently skipping the record.
    fault: Mutex<Option<String>>,
}

/// Each name's position in the sorted order of `names`.
fn key_ranks(names: &[String]) -> Vec<u32> {
    let mut order: Vec<usize> = (0..names.len()).collect();
    order.sort_by(|a, b| names[*a].cmp(&names[*b]));
    let mut rank = vec![0; names.len()];
    for (position, key) in order.into_iter().enumerate() {
        rank[key] = to_u32(position);
    }
    rank
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().expect("4 bytes"))
}
fn u64_at(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().expect("8 bytes"))
}
fn i64_at(b: &[u8], at: usize) -> i64 {
    i64::from_le_bytes(b[at..at + 8].try_into().expect("8 bytes"))
}

impl ImportGraph {
    /// Latch the first failure and answer `None`.
    fn fail<T>(&self, what: String) -> Option<T> {
        self.fault
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get_or_insert(what);
        None
    }

    /// The first spill failure seen while the checkpoint read the graph.
    pub fn fault(&self) -> Option<String> {
        self.fault.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    fn read(&self, reader: &SpillReader, off: u64, buf: &mut [u8], what: &str) -> Option<()> {
        reader
            .read(off, buf)
            .map_err(|e| self.fail::<()>(format!("{what}: {e}")))
            .ok()
    }

    fn decode_props(&self, reader: &SpillReader, off: u64) -> Option<Arc<PropertyMap>> {
        // (key rank, name, value): the rank is the key's position among all
        // keys by name, so the record sorts by an integer compare, not a
        // string one; a repeated key stays adjacent in its original order
        // (the sort is stable), which `from_entries` resolves last-wins.
        let mut ranked: Vec<(u32, String, Value)> = Vec::new();
        if off != NO_PROPS {
            let mut len = [0u8; 4];
            self.read(reader, off, &mut len, "property record length")?;
            let mut body = vec![0u8; u32::from_le_bytes(len) as usize];
            self.read(reader, off + 4, &mut body, "property record")?;
            let mut cur = Cursor::new(&body);
            let Some(n) = cur.u32() else {
                return self.fail("a truncated property record".into());
            };
            for _ in 0..n {
                let Some(id) = cur.u32() else {
                    return self.fail("a truncated property record".into());
                };
                let Some(key) = self.keys.get(id as usize).cloned() else {
                    return self.fail("a property record names an unknown key".into());
                };
                let Some(value) = decode(&mut cur) else {
                    return self.fail(format!("a truncated or unknown value for '{key}'"));
                };
                ranked.push((self.key_rank[id as usize], key, value));
            }
        }
        ranked.sort_by_key(|(rank, _, _)| *rank);
        // Sized to the slot count the map fits to, so building it from the
        // vector does not reallocate (ADR-0534's fitted capacity).
        // A property-less row reserves nothing (`next_power_of_two(0)` is 1).
        let slots = if ranked.is_empty() {
            0
        } else {
            ranked.len().next_power_of_two()
        };
        let mut entries = Vec::with_capacity(slots);
        entries.extend(ranked.into_iter().map(|(_, key, value)| (key, value)));
        Some(Arc::new(PropertyMap::from_entries(entries)))
    }
}

impl GraphExport for ImportGraph {
    fn commit_ts(&self) -> u64 {
        IMPORT_COMMIT_TS
    }
    fn next_node_id(&self) -> i64 {
        self.nodes
    }
    fn next_rel_id(&self) -> i64 {
        self.rels
    }
    fn live_node_count(&self) -> usize {
        self.nodes as usize
    }
    fn checkpoint_dirty(&self) -> CheckpointDirty {
        CheckpointDirty::default()
    }
    fn all_node_ids_at(&self, _ts: u64) -> Vec<NodeId> {
        (0..self.nodes).collect()
    }
    fn all_rel_ids_at(&self, _ts: u64) -> Vec<RelId> {
        (0..self.rels).collect()
    }
    fn node_at(&self, id: NodeId, _ts: u64) -> Option<Node> {
        if !(0..self.nodes).contains(&id) {
            return None;
        }
        let mut rec = [0u8; NODE_REC];
        self.read(
            &self.node_idx,
            id as u64 * NODE_REC as u64,
            &mut rec,
            "node record",
        )?;
        let Some(labels) = self.label_list.get(u32_at(&rec, 0) as usize) else {
            return self.fail(format!("node {id} names an unknown label set"));
        };
        let labels = Arc::clone(labels);
        let properties = self.decode_props(&self.node_props, u64_at(&rec, 8))?;
        Some(Node::new(id, labels, properties))
    }
    fn rel_at(&self, id: RelId, _ts: u64) -> Option<Relationship> {
        if !(0..self.rels).contains(&id) {
            return None;
        }
        let mut rec = [0u8; REL_REC];
        self.read(
            &self.rel_idx,
            id as u64 * REL_REC as u64,
            &mut rec,
            "relationship record",
        )?;
        let Some(rel_type) = self.types.get(u32_at(&rec, 16) as usize).cloned() else {
            return self.fail(format!("relationship {id} names an unknown type"));
        };
        let properties = self.decode_props(&self.rel_props, u64_at(&rec, 24))?;
        Some(Relationship::new(
            id,
            i64_at(&rec, 0),
            i64_at(&rec, 8),
            rel_type,
            properties,
        ))
    }
    fn node_checkpoint_bytes(&self, _id: NodeId, _ts: u64) -> Result<Option<u64>> {
        Ok(None)
    }
    fn rel_checkpoint_bytes(&self, _id: RelId, _ts: u64) -> Result<Option<u64>> {
        Ok(None)
    }
    fn named_indexes(&self) -> Vec<IndexDef> {
        self.catalog.named_indexes()
    }
    fn named_constraints(&self) -> Vec<ConstraintDef> {
        self.catalog.named_constraints()
    }
    fn checkpoint_theater_for_write(&self) -> Result<CheckpointTheater> {
        self.catalog.checkpoint_theater_for_write()
    }
    fn graph_type_spec(&self) -> Result<Option<String>> {
        GraphExport::graph_type_spec(&self.catalog)
    }
    fn catalog_ddl(&self) -> Vec<String> {
        GraphExport::catalog_ddl(&self.catalog)
    }
    fn global_property_counts(&self, kind: EntityKind) -> Option<GlobalCounts> {
        Some(match kind {
            EntityKind::Node => self.node_counts.clone(),
            EntityKind::Relationship => self.rel_counts.clone(),
        })
    }
}

impl CheckpointDirtyMarks for ImportGraph {
    fn take_checkpoint_dirty(&self) -> CheckpointDirty {
        CheckpointDirty::default()
    }
    fn merge_checkpoint_dirty(&self, _dirty: &CheckpointDirty) {}
}

/// The id-column schema entries an import declares (ADR-0724, ADR-0940): the
/// plain range indexes, and the indexes that are the owned backing of a
/// uniqueness constraint (one entry per `(label, id property)`, the entry's
/// name naming both).
#[derive(Debug, Default)]
pub struct SchemaEntries {
    pub indexes: Vec<IndexDef>,
    pub unique: Vec<IndexDef>,
}

/// The catalog the import commits: `graph_type` installed first, without
/// validating rows (the run already made every one conform, ADR-0751), then
/// each index as the pair `CREATE INDEX` records (`CreateIndex` plus
/// `CatalogIndexDetail`) — a bare catalog row is ignored by the planner — and
/// each uniqueness constraint as its owned index plus the `CreateConstraint`
/// row. Rows are not re-checked: the run rejected every duplicate id.
fn install_schema(schema: SchemaEntries, graph_type: Option<&str>) -> Result<Graph> {
    let catalog = Graph::default();
    if let Some(spec) = graph_type {
        catalog.install_graph_type(spec)?;
    }
    let SchemaEntries { indexes, unique } = schema;
    let mut ops: Vec<RedoOp> = indexes.into_iter().flat_map(index_ops).collect();
    for def in unique {
        let constraint = ConstraintDef {
            name: def.name,
            relationship: false,
            label: def.label,
            properties: vec![def.property],
            kind: ConstraintType::Unique.as_str().into(),
            property_type: None,
            enforced_label: None,
        };
        // the one construction of an index-backed constraint's backing rows
        let (row, detail) = constraint_backing_pair(&constraint)?
            .expect("a uniqueness constraint owns a backing index");
        ops.push(RedoOp::CreateIndex {
            property: row.property,
            name: row.name,
            label: row.label,
        });
        ops.push(RedoOp::CatalogIndexDetail {
            name: constraint.name.clone(),
            detail,
            options: props_json(&BTreeMap::new()),
        });
        ops.push(RedoOp::create_constraint(constraint));
    }
    catalog.apply_redo(ops, IMPORT_COMMIT_TS)?;
    Ok(catalog)
}

/// The two redo ops that register one range index.
fn index_ops(def: IndexDef) -> [RedoOp; 2] {
    let detail = IndexDetailSpec {
        kind: IndexKindSpec::Range,
        relationship: false,
        labels: vec![def.label.clone()],
        properties: vec![def.property.clone()],
        with_properties: Vec::new(),
    };
    [
        RedoOp::CreateIndex {
            property: legacy_property_encoding(&def.property, IndexKindSpec::Range, &def.name),
            name: def.name.clone(),
            label: def.label,
        },
        RedoOp::CatalogIndexDetail {
            name: def.name,
            detail,
            options: props_json(&BTreeMap::new()),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_spill_read_failure_is_latched_not_skipped() {
        let mut b = GraphBuilder::new().unwrap();
        b.add_node(&["P".to_string()], &[("n", Value::Int(1))])
            .unwrap();
        let g = b.finish(SchemaEntries::default(), None).unwrap();
        assert!(g.node_at(0, 0).is_some() && g.fault().is_none());
        // a property offset past the end of the spill: unreadable
        assert!(g.decode_props(&g.node_props, 1 << 40).is_none());
        assert!(g.fault().is_some_and(|f| f.contains("property record")));
    }

    /// The oracle: the writer's own row-walk fold over every row.
    fn walked(g: &ImportGraph, kind: EntityKind, count: i64) -> GlobalCounts {
        let mut out = GlobalCounts::default();
        for id in 0..count {
            let props = match kind {
                EntityKind::Node => g.node_at(id, 0).map(|n| n.into_properties()),
                EntityKind::Relationship => g.rel_at(id, 0).map(|r| r.into_properties()),
            };
            if let Some(props) = props {
                out.observe_row(props.iter());
            }
        }
        out
    }

    #[test]
    fn global_property_counts_equal_a_walk_over_every_row() {
        use relate_core::VectorCoordKind;
        use relate_model::VectorCoords;
        let mut b = GraphBuilder::new().unwrap();
        let rows = 2 * 1024 + 37;
        for i in 0..rows {
            let mut props: Vec<(&str, Value)> = vec![("always", Value::Int(i))];
            if i % 3 == 0 {
                props.push(("third", Value::String("x".into())));
            }
            if i % 5 == 0 {
                props.push(("mixed", Value::Int(i)));
            } else if i % 5 == 1 {
                props.push(("mixed", Value::String("s".into())));
            }
            if i % 11 == 0 {
                props.push(("listy", Value::List(Arc::new(vec![Value::Int(1)]))));
            }
            if i % 13 == 0 {
                // a key named twice in a row: the last value is the row's
                props.push(("dup", Value::Int(i)));
                props.push(("dup", Value::String("last".into())));
            }
            if i % 7 == 0 {
                // A vector counts by kind, family and dimension, as the
                // writer's own walk classifies it.
                props.push((
                    "emb",
                    Value::vector(
                        VectorCoordKind::Float32,
                        VectorCoords::F32(Arc::from(vec![0.5f32, i as f32])),
                    ),
                ));
            }
            b.add_node(&["P".to_string()], &props).unwrap();
        }
        for i in 0..rows - 1 {
            b.add_rel(i, i + 1, "R", &[("w", Value::Float(i as f64))])
                .unwrap();
        }
        let g = b.finish(SchemaEntries::default(), None).unwrap();
        for (kind, count) in [
            (EntityKind::Node, rows),
            (EntityKind::Relationship, rows - 1),
        ] {
            assert_eq!(
                g.global_property_counts(kind).unwrap(),
                walked(&g, kind, count),
                "{kind:?}"
            );
        }
    }
}
