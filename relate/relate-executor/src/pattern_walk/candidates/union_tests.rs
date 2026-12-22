//! Funnel-level tests for plain-cap gating in `candidates::union::seek_union`.

use std::collections::BTreeMap;

use relate_ir::{BinaryOp, Expr};
use relate_test_support::fold_shapes::{comparison, or_node};

use crate::graph::test_support::{mixed_crossover_store, seed_id_nodes};
use crate::overlay::ExecGraph;
use crate::row::Row;

use super::node_candidates_for_want;

/// 2x2 matrix for `seek_union` under `plain_want`:
/// 1. Uncapped mixed-crossover -> keeps `seek_union` (Post range seek excludes
///    out-of-window Post).
/// 2. Small `plain_want` on dense mixed-crossover store -> declines `seek_union`
///    upfront (falls through to all-nodes scan so the walker halts at `want`).
/// 3. Selective disjunction + small `plain_want` -> zero declined arms, stays
///    index-served.
/// 4. Unrelated-label-heavy store + small `plain_want` -> keeps `seek_union`
///    rather than scanning unrelated labels.
#[test]
fn mixed_crossover_seek_union_respects_plain_want_matrix() {
    let fixture = mixed_crossover_store();
    let g = &fixture.graph;

    let either = or_node(Some("n"), &["Person", "Post"]);
    let mixed = [comparison("n", "id", BinaryOp::Lt, Expr::Int(300))];
    let selective = [comparison("n", "id", BinaryOp::Gt, Expr::Int(1294))];

    let view = ExecGraph::read(g);
    let empty = Row::new();
    let params = BTreeMap::new();

    // 1. Uncapped mixed-crossover: Post stays range-seeked (far_post excluded).
    let uncapped = node_candidates_for_want(&view, &either, &empty, &params, &mixed, None).unwrap();
    assert!(!uncapped.contains(&fixture.far_post));
    assert_eq!(uncapped.len(), 800);

    // 2. Small plain_want on dense mixed-crossover store: declines seek_union
    //    (all-nodes fallback includes far_post).
    let capped_dense =
        node_candidates_for_want(&view, &either, &empty, &params, &mixed, Some(5)).unwrap();
    assert!(capped_dense.contains(&fixture.far_post));
    assert_eq!(capped_dense.len(), 1800);

    // 3. Selective disjunction + small plain_want: zero declined arms -> stays indexed.
    let capped_selective =
        node_candidates_for_want(&view, &either, &empty, &params, &selective, Some(5)).unwrap();
    assert!(capped_selective.contains(&fixture.far_post));
    assert_eq!(capped_selective.len(), 5);

    // 4. Add 1000 unrelated :Comment nodes -> 2800 total > 4*500: mixed-crossover
    //    + plain_want(5) keeps seek_union (far_post excluded).
    g.begin_write().unwrap();
    seed_id_nodes(g, &["Comment"], 0..1000, &[]);
    g.commit_write();
    let view_heavy = ExecGraph::read(g);
    let capped_heavy =
        node_candidates_for_want(&view_heavy, &either, &empty, &params, &mixed, Some(5)).unwrap();
    assert!(!capped_heavy.contains(&fixture.far_post));
    assert_eq!(capped_heavy.len(), 800);
}
