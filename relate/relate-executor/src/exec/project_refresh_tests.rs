//! The projection's inflate sweep ([`super::Refresh`]), a child of
//! `project.rs` so the private policy stays in scope.

use super::*;
use crate::graph::Graph;
use crate::row::{interned_schema_calls, RowNames};

/// The inflate sweep updates each visible column in place: the row keeps
/// its schema, so a sweep over wide rows interns no schema (a
/// remove-and-reinsert rebuilt and re-interned one per column per row —
/// quadratic in the column count), and the column order and the parked
/// `__ord*` key survive untouched.
#[test]
fn the_inflate_sweep_keeps_each_rows_schema() {
    let names: Vec<String> = ["a", "b", "c", "d", "e", "f", "g", "h", "__ord0"]
        .map(String::from)
        .to_vec();
    let schema = RowNames::new(&names);
    let mut rows: Vec<Row> = (0..1000)
        .map(|i| Row::from_names(&schema, (0..9).map(|c| Value::Int(i + c)).collect()))
        .collect();
    let graph = Graph::default();
    let view = ExecGraph::read(&graph);
    let mut cache = MaterializeCache::default();
    let before = interned_schema_calls();
    let snapshot = rows.clone();
    let ptrs: Vec<_> = rows.iter().map(Row::schema_ptr).collect();
    Refresh::Materialize(&mut cache).rows(&view, &mut rows);
    assert_eq!(interned_schema_calls() - before, 0);
    // `Row` equality compares schema names by value; the pointers pin
    // that no row swapped its shared schema for an equal copy.
    assert_eq!(
        rows.iter().map(Row::schema_ptr).collect::<Vec<_>>(),
        ptrs,
        "the sweep replaced a row's shared schema"
    );
    assert_eq!(rows, snapshot);
}
