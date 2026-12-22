use std::collections::BTreeMap;
use std::sync::Arc;

use relate_core::{NodeId, Value};
use relate_ir::{BinaryOp, Expr, UnaryOp};
use relate_names::{NamedToken, PropKeyId, SmallName};

use crate::ctx::ExecCtx;
use crate::graph::Graph;
use crate::overlay::ExecGraph;

use super::*;

#[test]
fn selection_mask_empty_and_all_set() {
    let empty = SelectionMask::empty();
    assert_eq!(empty.count_ones(BATCH_ROWS), 0);
    assert_eq!(empty.count_ones(10), 0);
    for i in 0..BATCH_ROWS {
        assert!(!empty.is_set(i));
    }

    for len in [0, 1, 10, 63, 64, 65, 127, 128, 512, 1023, 1024] {
        let mask = SelectionMask::all_set(len);
        assert_eq!(mask.count_ones(len), len);
        assert_eq!(mask.count_ones(BATCH_ROWS), len);
        for i in 0..len {
            assert!(mask.is_set(i), "bit {i} should be set for len {len}");
        }
        for i in len..BATCH_ROWS {
            assert!(!mask.is_set(i), "bit {i} should not be set for len {len}");
        }
    }
}

#[test]
fn selection_mask_set_clear_and_iter() {
    let mut mask = SelectionMask::empty();
    let indices = [0, 1, 63, 64, 65, 127, 128, 255, 256, 511, 512, 1023];
    for &idx in &indices {
        mask.set(idx);
    }
    assert_eq!(mask.count_ones(BATCH_ROWS), indices.len());
    for &idx in &indices {
        assert!(mask.is_set(idx));
    }
    assert!(!mask.is_set(2));
    assert!(!mask.is_set(62));
    assert!(!mask.is_set(66));

    let collected: Vec<usize> = mask.iter_set(BATCH_ROWS).collect();
    assert_eq!(collected, indices);

    // Clear some bits
    mask.clear(0);
    mask.clear(64);
    mask.clear(1023);
    assert_eq!(mask.count_ones(BATCH_ROWS), indices.len() - 3);
    assert!(!mask.is_set(0));
    assert!(!mask.is_set(64));
    assert!(!mask.is_set(1023));

    let remaining: Vec<usize> = mask.iter_set(BATCH_ROWS).collect();
    assert_eq!(remaining, vec![1, 63, 65, 127, 128, 255, 256, 511, 512]);
}

fn make_test_graph() -> (Graph, Vec<NodeId>) {
    let g = Graph::default();
    let mut ids = Vec::new();
    g.begin_write().unwrap();

    // 0: Full record
    let mut p0 = BTreeMap::new();
    p0.insert("age".into(), Value::Int(25));
    p0.insert("score".into(), Value::Int(10));
    p0.insert("min_score".into(), Value::Int(5));
    p0.insert("tag".into(), Value::String(Arc::from("alpha")));
    p0.insert("active".into(), Value::Bool(true));
    ids.push(g.create_node(vec!["Person".into()], p0).unwrap());

    // 1: Lower score
    let mut p1 = BTreeMap::new();
    p1.insert("age".into(), Value::Int(15));
    p1.insert("score".into(), Value::Int(2));
    p1.insert("min_score".into(), Value::Int(8));
    p1.insert("tag".into(), Value::String(Arc::from("beta")));
    p1.insert("active".into(), Value::Bool(false));
    ids.push(g.create_node(vec!["Person".into()], p1).unwrap());

    // 2: Negative numbers
    let mut p2 = BTreeMap::new();
    p2.insert("age".into(), Value::Int(-5));
    p2.insert("score".into(), Value::Int(-10));
    p2.insert("min_score".into(), Value::Int(0));
    p2.insert("tag".into(), Value::String(Arc::from("gamma")));
    p2.insert("active".into(), Value::Bool(true));
    ids.push(g.create_node(vec!["Person".into()], p2).unwrap());

    // 3: Missing tag
    let mut p3 = BTreeMap::new();
    p3.insert("age".into(), Value::Int(30));
    p3.insert("score".into(), Value::Int(5));
    p3.insert("min_score".into(), Value::Int(5));
    p3.insert("active".into(), Value::Bool(true));
    ids.push(g.create_node(vec!["Person".into()], p3).unwrap());

    // 4: Sparse properties
    let mut p4 = BTreeMap::new();
    p4.insert("score".into(), Value::Int(20));
    ids.push(g.create_node(vec!["Person".into()], p4).unwrap());

    // 5: Mixed type: age is string
    let mut p5 = BTreeMap::new();
    p5.insert("age".into(), Value::String(Arc::from("twenty")));
    p5.insert("score".into(), Value::Int(10));
    ids.push(g.create_node(vec!["Person".into()], p5).unwrap());

    g.commit_write();
    (g, ids)
}

fn var_prop(var: &str, prop: &str) -> Expr {
    Expr::Property {
        expr: Box::new(Expr::Variable(var.into())),
        key: prop.into(),
        key_id: relate_names::Token::Unresolved,
    }
}

fn var_tok(var: &str) -> SmallName {
    SmallName::from(var)
}

fn named_tok(key: &str) -> NamedToken<PropKeyId> {
    (SmallName::from(key), relate_names::Token::Unresolved)
}

fn check_differential(
    g: &Graph,
    ids: &[NodeId],
    code: &NodeBytecode,
    params: &BTreeMap<String, Value>,
) {
    let graph = ExecGraph::read(g);
    let ctx = ExecCtx::new(&graph, params);
    let mut prepared = code.prepare(ctx).unwrap();

    // Scalar evaluation ground truth
    let mut scalar_expected = Vec::with_capacity(ids.len());
    for &id in ids {
        let admits = prepared.admits(ctx, id).unwrap();
        scalar_expected.push(admits);
    }

    // Batch evaluation
    let mut mask = SelectionMask::all_set(ids.len());
    prepared.eval_batch(ctx, ids, &mut mask).unwrap();

    for (i, &expected) in scalar_expected.iter().enumerate() {
        assert_eq!(
            mask.is_set(i),
            expected,
            "differential divergence at node index {i} (id={}): expected {expected}, got {}",
            ids[i],
            mask.is_set(i)
        );
    }
}

#[test]
fn eval_batch_differential_against_scalar_admits() {
    let (g, ids) = make_test_graph();
    let v = var_tok("n");
    let mut params = BTreeMap::new();
    params.insert("thresh".into(), Value::Int(18));

    // One table: every predicate shape the batch path must answer
    // exactly as the scalar `admits` walk does — a compile that declines
    // and a divergence at a node index both report the shape's name.
    let preds: Vec<(&str, Expr)> = vec![
        (
            "single property comparison: n.age > 20",
            Expr::Binary {
                op: BinaryOp::Gt,
                left: Box::new(var_prop("n", "age")),
                right: Box::new(Expr::Int(20)),
            },
        ),
        (
            "negative numbers: n.age < 0",
            Expr::Binary {
                op: BinaryOp::Lt,
                left: Box::new(var_prop("n", "age")),
                right: Box::new(Expr::Int(0)),
            },
        ),
        (
            "mirrored comparison: 20 < n.age",
            Expr::Binary {
                op: BinaryOp::Lt,
                left: Box::new(Expr::Int(20)),
                right: Box::new(var_prop("n", "age")),
            },
        ),
        (
            "string comparison: n.tag = 'alpha'",
            Expr::Binary {
                op: BinaryOp::Eq,
                left: Box::new(var_prop("n", "tag")),
                right: Box::new(Expr::String("alpha".into())),
            },
        ),
        (
            "two-property comparison on same node: n.score > n.min_score",
            Expr::Binary {
                op: BinaryOp::Gt,
                left: Box::new(var_prop("n", "score")),
                right: Box::new(var_prop("n", "min_score")),
            },
        ),
        (
            "boolean OR: n.age > 20 OR n.score < 5",
            Expr::Binary {
                op: BinaryOp::Or,
                left: Box::new(Expr::Binary {
                    op: BinaryOp::Gt,
                    left: Box::new(var_prop("n", "age")),
                    right: Box::new(Expr::Int(20)),
                }),
                right: Box::new(Expr::Binary {
                    op: BinaryOp::Lt,
                    left: Box::new(var_prop("n", "score")),
                    right: Box::new(Expr::Int(5)),
                }),
            },
        ),
        (
            "boolean NOT: NOT (n.age <= 20)",
            Expr::Unary {
                op: UnaryOp::Not,
                expr: Box::new(Expr::Binary {
                    op: BinaryOp::Lte,
                    left: Box::new(var_prop("n", "age")),
                    right: Box::new(Expr::Int(20)),
                }),
            },
        ),
        (
            "parameter comparison: n.age > $thresh",
            Expr::Binary {
                op: BinaryOp::Gt,
                left: Box::new(var_prop("n", "age")),
                right: Box::new(Expr::Parameter("thresh".into())),
            },
        ),
        (
            "regex (ADR-0763): `=~` declines the store's vectorized filter — its per-value \
             evaluation can run a bounded backtracking match, and the store's row loop has \
             no cancellation cadence — so the batch path evaluates it per row through the \
             bytecode, and the differential pins that the per-row answers equal the scalar ones",
            Expr::Binary {
                op: BinaryOp::Regex,
                left: Box::new(var_prop("n", "tag")),
                right: Box::new(Expr::String("al.*|be.*".into())),
            },
        ),
        (
            "regex over a non-string property: `=~` is null for the row, never an error",
            Expr::Binary {
                op: BinaryOp::Regex,
                left: Box::new(var_prop("n", "age")),
                right: Box::new(Expr::String("a.*".into())),
            },
        ),
    ];
    for (name, pred) in preds {
        let code = NodeBytecode::compile_entries_and_exprs_in_scope(
            Some(&v),
            std::iter::empty(),
            std::slice::from_ref(&pred),
            crate::eval::ValueScope::none(),
        )
        .unwrap_or_else(|| panic!("{name}: the predicate must compile"));
        check_differential(&g, &ids, &code, &params);
    }

    // Multi-property map entries ({age: 25, score: 10}) are a second
    // compile shape (the entries path, not the conjunct path): one
    // differential over it beside the table.
    let code = NodeBytecode::compile_entries_and_exprs_in_scope(
        Some(&v),
        vec![
            (named_tok("age"), &Expr::Int(25)),
            (named_tok("score"), &Expr::Int(10)),
        ],
        std::iter::empty(),
        crate::eval::ValueScope::none(),
    )
    .expect("the map entries must compile");
    check_differential(&g, &ids, &code, &params);
}

/// ADR-0763: a cancelled statement refuses a batch regex predicate
/// before any match attempt runs — the per-row bytecode carries the
/// statement's bare cancel handle, and each row's `=~` polls it, so the
/// batch's row loop observes a cancellation at its first candidate
/// instead of after the whole survivor set (one bounded backtracking
/// attempt per row would otherwise amortize any sampled cadence into a
/// late observation).
#[test]
fn a_cancelled_batch_regex_refuses_before_the_match() {
    let (g, ids) = make_test_graph();
    let v = var_tok("n");
    let pred = Expr::Binary {
        op: BinaryOp::Regex,
        left: Box::new(var_prop("n", "tag")),
        right: Box::new(Expr::String("(?=a)al.*".into())),
    };
    let code = NodeBytecode::compile_entries_and_exprs_in_scope(
        Some(&v),
        std::iter::empty(),
        std::slice::from_ref(&pred),
        crate::eval::ValueScope::none(),
    )
    .unwrap();
    let token = relate_core::CancelToken::new();
    token.cancel();
    let graph = ExecGraph::read(&g).with_cancel(Some(&token));
    let no_params = BTreeMap::new();
    let ctx = ExecCtx::new(&graph, &no_params);
    let mut prepared = code.prepare(ctx).unwrap();
    let mut mask = SelectionMask::all_set(ids.len());
    let error = prepared.eval_batch(ctx, &ids, &mut mask).unwrap_err();
    assert!(matches!(error, relate_core::Error::Cancelled), "{error}");
    // The single-candidate path polls the same handle.
    let error = prepared.admits(ctx, ids[0]).unwrap_err();
    assert!(matches!(error, relate_core::Error::Cancelled), "{error}");
    // The control: the same program on a live statement answers — the
    // first node's tag (`alpha`) matches the lookahead pattern.
    let live = ExecGraph::read(&g);
    let no_params = BTreeMap::new();
    let ctx = ExecCtx::new(&live, &no_params);
    let mut prepared = code.prepare(ctx).unwrap();
    let mut mask = SelectionMask::all_set(ids.len());
    prepared.eval_batch(ctx, &ids, &mut mask).unwrap();
    assert!(mask.is_set(0), "alpha matches (?=a)al.*");
}

#[test]
fn eval_batch_respects_uncommitted_write_overlay() {
    let (g, mut ids) = make_test_graph();
    let v = var_tok("n");
    let params = BTreeMap::new();

    // Start a transaction with uncommitted writes
    let scratch = crate::exec::test_support::write_scratch(&g);
    let write_graph = ExecGraph::write(&g, &scratch);

    // Node 0 updated: age 25 -> 5 (no longer > 20)
    write_graph.set_property_node(ids[0], "age", Value::Int(5));

    // Node 1 deleted in write overlay
    write_graph.delete_node(ids[1], false);

    // Node 6 created in write overlay: age 50 (> 20)
    let mut p6 = BTreeMap::new();
    p6.insert("age".into(), Value::Int(50));
    p6.insert("tag".into(), Value::String(Arc::from("delta")));
    let id6 = write_graph.create_node(vec!["Person".into()], p6).unwrap();
    ids.push(id6);

    let pred = Expr::Binary {
        op: BinaryOp::Gt,
        left: Box::new(var_prop("n", "age")),
        right: Box::new(Expr::Int(20)),
    };
    let code = NodeBytecode::compile_entries_and_exprs_in_scope(
        Some(&v),
        std::iter::empty(),
        std::slice::from_ref(&pred),
        crate::eval::ValueScope::none(),
    )
    .unwrap();

    let ctx = ExecCtx::new(&write_graph, &params);
    let mut prepared = code.prepare(ctx).unwrap();

    let mut scalar_expected = Vec::with_capacity(ids.len());
    for &id in &ids {
        scalar_expected.push(prepared.admits(ctx, id).unwrap());
    }

    let mut mask = SelectionMask::all_set(ids.len());
    prepared.eval_batch(ctx, &ids, &mut mask).unwrap();

    for (i, &expected) in scalar_expected.iter().enumerate() {
        assert_eq!(
            mask.is_set(i),
            expected,
            "write overlay divergence at index {i}"
        );
    }

    // Explicit assertions on uncommitted effects:
    // id 0 (updated to age 5) should NOT match > 20
    assert!(!mask.is_set(0));
    // id 1 (deleted in overlay) should NOT match
    assert!(!mask.is_set(1));
    // id 6 (created with age 50 in overlay) SHOULD match > 20
    assert!(mask.is_set(ids.len() - 1));
}

/// Two nodes for the short-circuit tests: `bad` (ok = false) holds a map
/// where `x IN v` needs a list, so evaluating that `IN` raises; `good`
/// (ok = true) holds a list containing `x`.
fn guarded_graph() -> (Graph, NodeId, NodeId) {
    let g = Graph::default();
    g.begin_write().unwrap();
    let node = |ok: bool, v: Value| {
        let mut p = BTreeMap::new();
        p.insert("ok".into(), Value::Bool(ok));
        p.insert("x".into(), Value::Int(1));
        p.insert("v".into(), v);
        g.create_node(vec!["P".into()], p).unwrap()
    };
    let bad = node(false, Value::Map(Default::default()));
    let good = node(true, Value::List(vec![Value::Int(1)].into()));
    g.commit_write();
    (g, bad, good)
}

/// `n.x IN n.v`: the right operand that raises on the `bad` node.
fn x_in_v() -> Expr {
    Expr::Binary {
        op: BinaryOp::In,
        left: Box::new(var_prop("n", "x")),
        right: Box::new(var_prop("n", "v")),
    }
}

/// `AND`/`OR` short-circuit in the compiled program: a decided left operand
/// skips the right, so the `IN` over a non-list never runs for the rows its
/// guard decides.
#[test]
fn and_or_jump_past_a_right_operand_the_left_decides() {
    let (g, bad_id, good_id) = guarded_graph();
    let v = var_tok("n");
    let params = BTreeMap::new();
    let graph = ExecGraph::read(&g);
    let ctx = ExecCtx::new(&graph, &params);
    for op in [BinaryOp::And, BinaryOp::Or] {
        // The guard decides on the `bad` node: false AND <error> is false,
        // true OR <error> is true.
        let decisive = op.decisive_value().unwrap();
        let pred = Expr::Binary {
            op,
            left: Box::new(flag_is("n", !decisive)),
            right: Box::new(x_in_v()),
        };
        let code = NodeBytecode::compile_entries_and_exprs_in_scope(
            Some(&v),
            std::iter::empty(),
            std::slice::from_ref(&pred),
            crate::eval::ValueScope::none(),
        )
        .unwrap();
        let mut prepared = code.prepare(ctx).unwrap();
        assert_eq!(prepared.admits(ctx, bad_id).unwrap(), decisive);
        // The undecided row still evaluates the right operand: it holds.
        assert!(prepared.admits(ctx, good_id).unwrap());
        check_differential(&g, &[bad_id, good_id], &code, &params);
    }
}

/// A flattened conjunct chain — property-map entries then `WHERE` terms —
/// guards its later conjuncts the way an explicit `AND` does.
#[test]
fn a_conjunct_chain_skips_later_conjuncts_once_one_is_false() {
    let (g, bad_id, good_id) = guarded_graph();
    let v = var_tok("n");
    let params = BTreeMap::new();
    let graph = ExecGraph::read(&g);
    let ctx = ExecCtx::new(&graph, &params);
    let ok = Expr::Bool(true);
    let conjuncts = [x_in_v()];
    let code = NodeBytecode::compile_entries_and_exprs_in_scope(
        Some(&v),
        [(named_tok("ok"), &ok)],
        conjuncts.iter(),
        crate::eval::ValueScope::none(),
    )
    .unwrap();
    let mut prepared = code.prepare(ctx).unwrap();
    assert!(!prepared.admits(ctx, bad_id).unwrap());
    assert!(prepared.admits(ctx, good_id).unwrap());
    check_differential(&g, &[bad_id, good_id], &code, &params);
}

fn flag_is(var: &str, want: bool) -> Expr {
    Expr::Binary {
        op: BinaryOp::Eq,
        left: Box::new(var_prop(var, "ok")),
        right: Box::new(Expr::Bool(want)),
    }
}

/// A row-invariant bound that raises (`1 / $p` with `$p = 0`) is evaluated
/// only when a row reaches it: a left operand that decides every row keeps
/// the program from ever raising, as the scalar evaluator does.
#[test]
fn a_raising_bound_is_evaluated_only_when_a_row_reaches_it() {
    let (g, bad_id, good_id) = guarded_graph();
    let v = var_tok("n");
    let mut params = BTreeMap::new();
    params.insert("p".to_string(), Value::Int(0));
    let graph = ExecGraph::read(&g);
    let ctx = ExecCtx::new(&graph, &params);
    let raising_cmp = Expr::Binary {
        op: BinaryOp::Gt,
        left: Box::new(var_prop("n", "x")),
        right: Box::new(Expr::Binary {
            op: BinaryOp::Div,
            left: Box::new(Expr::Int(1)),
            right: Box::new(Expr::Parameter("p".into())),
        }),
    };
    for op in [BinaryOp::And, BinaryOp::Or] {
        let decisive = op.decisive_value().unwrap();
        let pred = Expr::Binary {
            op,
            left: Box::new(flag_is("n", !decisive)),
            right: Box::new(raising_cmp.clone()),
        };
        let code = NodeBytecode::compile_entries_and_exprs_in_scope(
            Some(&v),
            std::iter::empty(),
            std::slice::from_ref(&pred),
            crate::eval::ValueScope::none(),
        )
        .unwrap();
        let mut prepared = code.prepare(ctx).expect("prepare evaluates no bound");
        assert_eq!(prepared.admits(ctx, bad_id).unwrap(), decisive);
        let mut mask = SelectionMask::all_set(1);
        prepared.eval_batch(ctx, &[bad_id], &mut mask).unwrap();
        assert_eq!(mask.is_set(0), decisive);
        // A row the left leaves undecided reaches the bound and raises.
        assert!(prepared.admits(ctx, good_id).is_err());
    }
}

fn fn_call(name: &str, arg: Expr) -> Expr {
    Expr::Function {
        name: name.into(),
        distinct: false,
        args: vec![arg],
    }
}

#[test]
fn case_fold_predicates_compile_and_match_scalar_evaluator() {
    let g = Graph::default();
    g.begin_write().unwrap();
    let mut ids = Vec::new();
    for (name, alt) in [
        ("Berlin", "berlin"),
        ("BERLIN", "HAMBURG"),
        ("München", "münchen"),
        ("straße", "STRASSE"),
        ("alpha", "ALPHA"),
    ] {
        let mut props = BTreeMap::new();
        props.insert("name".into(), Value::String(Arc::from(name)));
        props.insert("alt".into(), Value::String(Arc::from(alt)));
        ids.push(g.create_node(vec!["City".into()], props).unwrap());
    }
    // Node with missing name (null)
    ids.push(g.create_node(vec!["City".into()], BTreeMap::new()).unwrap());
    g.commit_write();

    let v = var_tok("n");
    let mut params = BTreeMap::new();
    params.insert("q".to_string(), Value::String(Arc::from("Berlin")));
    params.insert("sub".to_string(), Value::String(Arc::from("ERL")));

    let preds = vec![
        // toLower(n.name) = 'berlin'
        Expr::Binary {
            op: BinaryOp::Eq,
            left: Box::new(fn_call("toLower", var_prop("n", "name"))),
            right: Box::new(Expr::String("berlin".into())),
        },
        // toLower(n.name) = 'Berlin' (case mismatch -> always false on ASCII)
        Expr::Binary {
            op: BinaryOp::Eq,
            left: Box::new(fn_call("toLower", var_prop("n", "name"))),
            right: Box::new(Expr::String("Berlin".into())),
        },
        // toLower(n.name) = toLower($q)
        Expr::Binary {
            op: BinaryOp::Eq,
            left: Box::new(fn_call("toLower", var_prop("n", "name"))),
            right: Box::new(fn_call("toLower", Expr::Parameter("q".into()))),
        },
        // Mirrored: 'berlin' = toLower(n.name)
        Expr::Binary {
            op: BinaryOp::Eq,
            left: Box::new(Expr::String("berlin".into())),
            right: Box::new(fn_call("toLower", var_prop("n", "name"))),
        },
        // Non-flippable mirrored: 'Berlin' STARTS WITH toLower(n.alt)
        Expr::Binary {
            op: BinaryOp::StartsWith,
            left: Box::new(Expr::String("Berlin".into())),
            right: Box::new(fn_call("toLower", var_prop("n", "alt"))),
        },
        // toUpper(n.name) CONTAINS toUpper($sub)
        Expr::Binary {
            op: BinaryOp::Contains,
            left: Box::new(fn_call("toUpper", var_prop("n", "name"))),
            right: Box::new(fn_call("toUpper", Expr::Parameter("sub".into()))),
        },
        // Both properties folded: toLower(n.name) = toLower(n.alt)
        Expr::Binary {
            op: BinaryOp::Eq,
            left: Box::new(fn_call("toLower", var_prop("n", "name"))),
            right: Box::new(fn_call("toLower", var_prop("n", "alt"))),
        },
        // Unicode expansion: toUpper(n.name) = n.alt ('straße' -> 'STRASSE')
        Expr::Binary {
            op: BinaryOp::Eq,
            left: Box::new(fn_call("toUpper", var_prop("n", "name"))),
            right: Box::new(var_prop("n", "alt")),
        },
        // Ordering operator (<) and IS NOT NULL on toLower(n.name)
        Expr::Binary {
            op: BinaryOp::And,
            left: Box::new(Expr::Unary {
                op: UnaryOp::IsNotNull,
                expr: Box::new(fn_call("toLower", var_prop("n", "name"))),
            }),
            right: Box::new(Expr::Binary {
                op: BinaryOp::Lt,
                left: Box::new(fn_call("toLower", var_prop("n", "name"))),
                right: Box::new(Expr::String("m".into())),
            }),
        },
    ];

    for pred in &preds {
        let code = NodeBytecode::compile_entries_and_exprs_in_scope(
            Some(&v),
            std::iter::empty(),
            std::slice::from_ref(pred),
            crate::eval::ValueScope::none(),
        )
        .unwrap_or_else(|| panic!("case-fold predicate must compile to NodeBytecode: {pred:?}"));
        check_differential(&g, &ids, &code, &params);
    }
}

#[test]
fn case_fold_left_type_error_precedes_right_raising_bound() {
    let g = Graph::default();
    g.begin_write().unwrap();
    let mut props = BTreeMap::new();
    props.insert("x".into(), Value::Int(123));
    let id = g.create_node(vec!["N".into()], props).unwrap();
    g.commit_write();

    let v = var_tok("n");
    let mut params = BTreeMap::new();
    params.insert("z".to_string(), Value::Int(0));
    let pred = Expr::Binary {
        op: BinaryOp::Eq,
        left: Box::new(fn_call("toLower", var_prop("n", "x"))),
        right: Box::new(Expr::Binary {
            op: BinaryOp::Div,
            left: Box::new(Expr::Int(1)),
            right: Box::new(Expr::Parameter("z".into())),
        }),
    };
    let code = NodeBytecode::compile_entries_and_exprs_in_scope(
        Some(&v),
        std::iter::empty(),
        std::slice::from_ref(&pred),
        crate::eval::ValueScope::none(),
    )
    .expect("must compile to NodeBytecode");

    let graph = ExecGraph::read(&g);
    let ctx = ExecCtx::new(&graph, &params);
    let mut prepared = code.prepare(ctx).unwrap();
    let err = prepared.admits(ctx, id).unwrap_err();
    assert!(
        matches!(err, relate_core::Error::Type { .. }),
        "expected TypeError before 1/0 ArithmeticError, got {err:?}"
    );
}
