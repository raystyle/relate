use std::collections::BTreeMap;
use std::num::NonZeroUsize;

use relate_core::Value;
use relate_ir::OrderItem;

use super::super::order::{park_order_keys, OrderKeys};
use super::WindowState;
use crate::eval::eval;
use crate::graph::Graph;
use crate::overlay::ExecGraph;
use crate::row::Row;

#[test]
fn window_state_fresh_jumps_skip_and_locks_once_active() {
    let graph = Graph::default();
    let view = ExecGraph::read(&graph);
    let params = BTreeMap::new();
    let items = [OrderItem {
        expr: relate_ir::Expr::Variable(relate_names::SmallName::from("x")),
        ascending: true,
    }];
    let cols = ["x".to_string()];
    let keys = OrderKeys::over_columns(&view, &items, &cols);
    let mut state = WindowState::new(&keys, NonZeroUsize::new(5).unwrap(), 3);
    assert!(matches!(state, WindowState::Fresh { skip_left: 3, .. }));
    assert_eq!(state.skip_budget(), 3);
    assert!(!state.is_full());
    assert_eq!(state.retained_bytes(), 0);

    assert_eq!(state.jump_skip(2), 2);
    assert_eq!(state.skip_budget(), 1);
    assert_eq!(state.skip_left(), 1);

    let mut row = Row::from([("x".to_string(), Value::Int(10))]);
    park_order_keys(&keys, &mut row, |expr, scope| {
        eval(&view, scope, expr, &params)
    })
    .unwrap();
    state.land(&view, row).unwrap();
    assert!(matches!(state, WindowState::Active { skip_left: 1, .. }));
    assert_eq!(state.skip_budget(), 0);
    assert_eq!(state.jump_skip(5), 0);

    let rows = state.finish();
    assert_eq!(rows.len(), 1);

    let fresh_empty = WindowState::new(&keys, NonZeroUsize::new(2).unwrap(), 1);
    assert!(fresh_empty.finish().is_empty());
}
