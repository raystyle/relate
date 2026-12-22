//! The public result's retention walk: the ownership rule that charges a
//! fully materialized result's payload by allocation identity, each shared
//! `Arc` once — split from `workspace.rs` beside `retained.rs`, one module
//! per ownership policy. The identity set is keyed by allocation addresses
//! no client chooses, so it uses the id policy ([`IdSet`]).

use std::mem::size_of;
use std::sync::Arc;

use relate_core::{str_logical_bytes, Node, Relationship, Value};

use crate::hash_seed::IdSet;
use crate::memory::OVERHEAD_MAP_ENTRY;

use super::{buffer_bytes, created_label_bytes, property_container_bytes};

/// Retained heap of a fully materialized public result. Shared payloads are
/// counted once by allocation identity, including payloads referenced by
/// more than one output row.
pub fn result_rows_bytes(rows: &[Vec<Value>]) -> u64 {
    ResultRowsMeter::default().add(rows)
}

/// [`result_rows_bytes`] over a result that arrives in batches (ADR-0682):
/// the identity set lives across calls, so a payload shared by rows of
/// different batches is charged once, as the materialized walk charges it,
/// and each call returns only the bytes its batch adds. The caller must keep
/// every counted row alive while it keeps the meter — a freed allocation's
/// address could be reused and mistaken for a counted one.
#[derive(Default)]
pub struct ResultRowsMeter {
    seen: IdSet<usize>,
    rows: usize,
}

impl ResultRowsMeter {
    /// The bytes `rows` add to what the meter has already counted.
    pub fn add(&mut self, rows: &[Vec<Value>]) -> u64 {
        // The outer row buffer grows as one vector: charge its growth, not a
        // fresh buffer per batch.
        let before = buffer_bytes(self.rows, size_of::<Vec<Value>>() as u64);
        self.rows += rows.len();
        let mut bytes = buffer_bytes(self.rows, size_of::<Vec<Value>>() as u64) - before;
        for row in rows {
            bytes += buffer_bytes(row.len(), size_of::<Value>() as u64);
            for value in row {
                bytes += result_value_heap(value, &mut self.seen);
            }
        }
        bytes
    }
}

fn mark_arc<T: ?Sized>(value: &Arc<T>, seen: &mut IdSet<usize>) -> bool {
    mark_ptr(Arc::as_ptr(value) as *const u8, seen)
}

/// Mark an allocation by its address — the family-agnostic twin the
/// packed-vector arm uses through [`VectorCoords::arc_id`].
fn mark_ptr(addr: *const u8, seen: &mut IdSet<usize>) -> bool {
    seen.insert(addr as usize)
}

fn result_value_heap(value: &Value, seen: &mut IdSet<usize>) -> u64 {
    match value {
        Value::Null | Value::Bool(_) | Value::Int(_) | Value::Float(_) | Value::Uuid(_) => 0,
        // The boxed payloads (ADR-0904) are one allocation each, uniquely
        // owned by the value — marked by address like every other
        // allocation, at the sizing policy's one figure.
        Value::Temporal(t) => {
            if mark_ptr(&**t as *const relate_core::Temporal as *const u8, seen) {
                crate::memory::temporal_heap(t)
            } else {
                0
            }
        }
        Value::Point(p) => {
            if mark_ptr(&**p as *const relate_core::PointValue as *const u8, seen) {
                crate::memory::point_heap()
            } else {
                0
            }
        }
        Value::String(text) => {
            if mark_arc(text, seen) {
                str_logical_bytes(text)
            } else {
                0
            }
        }
        Value::Bytes(bytes) => {
            if mark_arc(bytes, seen) {
                relate_core::bytes_logical_bytes(bytes)
            } else {
                0
            }
        }
        Value::List(items) => {
            if !mark_arc(items, seen) {
                return 0;
            }
            buffer_bytes(items.len(), size_of::<Value>() as u64)
                + items
                    .iter()
                    .map(|item| result_value_heap(item, seen))
                    .sum::<u64>()
        }
        // The packed coordinates are one immutable numeric slice
        // (ADR-0706): mark the family buffer once by its address and
        // charge the family's slice bytes — the width from the one
        // table, the identity from the one accessor, no child Values.
        Value::Vector { coords, .. } => {
            if !mark_ptr(coords.arc_id(), seen) {
                return 0;
            }
            coords.byte_len()
        }
        Value::Map(entries) => {
            if !mark_arc(entries, seen) {
                return 0;
            }
            entries
                .iter()
                .map(|(key, value)| {
                    OVERHEAD_MAP_ENTRY + str_logical_bytes(key) + result_value_heap(value, seen)
                })
                .sum()
        }
        Value::Node(node) => {
            if !mark_arc(node, seen) {
                return 0;
            }
            size_of::<Node>() as u64 + result_node_heap(node, seen)
        }
        Value::Relationship(rel) => {
            if !mark_arc(rel, seen) {
                return 0;
            }
            size_of::<Relationship>() as u64 + result_rel_heap(rel, seen)
        }
        Value::Path(path) => {
            if !mark_arc(path, seen) {
                return 0;
            }
            size_of::<relate_core::Path>() as u64
                + buffer_bytes(path.nodes.len(), size_of::<Node>() as u64)
                + buffer_bytes(path.rels.len(), size_of::<Relationship>() as u64)
                + path
                    .nodes
                    .iter()
                    .map(|node| result_node_heap(node, seen))
                    .sum::<u64>()
                + path
                    .rels
                    .iter()
                    .map(|rel| result_rel_heap(rel, seen))
                    .sum::<u64>()
        }
    }
}

fn result_node_heap(node: &Node, seen: &mut IdSet<usize>) -> u64 {
    let labels = if mark_arc(node.labels_arc(), seen) {
        created_label_bytes(node.labels())
    } else {
        0
    };
    labels + result_property_heap(node.properties_arc(), seen)
}

fn result_rel_heap(rel: &Relationship, seen: &mut IdSet<usize>) -> u64 {
    str_logical_bytes(rel.rel_type()) + result_property_heap(rel.properties_arc(), seen)
}

fn result_property_heap(entries: &Arc<relate_core::PropertyMap>, seen: &mut IdSet<usize>) -> u64 {
    if !mark_arc(entries, seen) {
        return 0;
    }
    let mut bytes = property_container_bytes(entries);
    for (key, value) in entries.iter() {
        bytes += str_logical_bytes(key);
        bytes += result_value_heap(value, seen);
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_meter_over_batches_counts_a_shared_payload_once_like_the_whole_walk() {
        let shared: Arc<str> = Arc::from("a payload shared by rows of different batches");
        let row = || vec![Value::String(Arc::clone(&shared))];
        let (first, second) = (vec![row(), row()], vec![row(), row()]);
        let whole: Vec<Vec<Value>> = first.iter().chain(&second).cloned().collect();

        let mut meter = ResultRowsMeter::default();
        let (a, b) = (meter.add(&first), meter.add(&second));

        // The second batch never charges the payload again.
        assert!(a > str_logical_bytes(&shared));
        assert!(b < a);
        // A fresh walk per batch charges the payload twice.
        assert!(result_rows_bytes(&first) + result_rows_bytes(&second) > a + b);
        // The batches together are what the one-shot walk of the whole result is.
        assert_eq!(a + b, result_rows_bytes(&whole));
    }
}
