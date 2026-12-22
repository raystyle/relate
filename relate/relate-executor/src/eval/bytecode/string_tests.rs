//! String predicates (`=`, `<>`, `STARTS WITH`, `CONTAINS`) over packed
//! records: the batch read answers what the `Value` evaluator answers, and
//! a scan allocates nothing per row.

use std::collections::BTreeMap;

use relate_core::{NodeId, Value};
use relate_ir::{BinaryOp, Expr};
use relate_names::SmallName;

use crate::ctx::ExecCtx;
use crate::eval::{binary_pure, predicate_value_holds, ValueScope};
use crate::exec::test_support::Builder;
use crate::graph::Graph;
use crate::overlay::ExecGraph;
use crate::test_support::allocations;

use super::*;

const OPS: [BinaryOp; 4] = [
    BinaryOp::Contains,
    BinaryOp::Eq,
    BinaryOp::Neq,
    BinaryOp::StartsWith,
];

fn text(s: &str) -> Value {
    Value::String(s.into())
}

/// One `P` node per entry, `s` set when the entry is `Some`.
fn graph_of(values: &[Option<Value>]) -> (Graph, Vec<NodeId>) {
    let builder = Builder::new();
    let ids = values
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let props: Vec<(&str, Value)> = v.iter().map(|v| ("s", v.clone())).collect();
            builder.prop_node(&format!("n{i}"), &["P"], &props)
        })
        .collect();
    (builder.done(), ids)
}

fn compile(op: BinaryOp, lit: &str) -> NodeBytecode {
    let var = SmallName::from("n");
    let pred = Expr::Binary {
        op,
        left: Box::new(Expr::Property {
            expr: Box::new(Expr::Variable(var.clone())),
            key: "s".into(),
            key_id: relate_names::Token::Unresolved,
        }),
        right: Box::new(Expr::String(lit.into())),
    };
    NodeBytecode::compile_entries_and_exprs_in_scope(
        Some(&var),
        std::iter::empty(),
        std::iter::once(&pred),
        ValueScope::none(),
    )
    .expect("a string predicate compiles")
}

/// The `Value` evaluator's verdict on `value op lit`.
fn reference(op: BinaryOp, value: Option<&Value>, lit: &str) -> bool {
    let lhs = value.cloned().unwrap_or(Value::Null);
    predicate_value_holds(&binary_pure(None, op, lhs, text(lit)).unwrap()).unwrap()
}

#[test]
fn string_predicates_answer_like_the_value_evaluator() {
    let values: Vec<Option<Value>> = [
        Some(text("héllo wörld")),
        Some(text("日本語テキスト")),
        Some(text("e\u{301}")),
        Some(text("\u{e9}")),
        Some(text("")),
        Some(text("2010-03-13")),
        Some(text("2010-03-13T07:37:21.5")),
        Some(text("2010-03-13 07:37:21-05:30")),
        Some(text("2010-03-13T07:37:21.718+0000")),
        Some(text("plain")),
        Some(Value::Int(5)),
        None,
    ]
    .into();
    let (g, ids) = graph_of(&values);
    let lits = [
        "",
        "llo",
        "wörld",
        "\u{e9}",
        "e\u{301}",
        "日本",
        "テキスト",
        "2010-03",
        "2010-03-13",
        "07:37:21",
        "-05:30",
        "+0000",
        "plain",
        "absent",
    ];
    let view = ExecGraph::read(&g);
    let params = BTreeMap::new();
    let ctx = ExecCtx::new(&view, &params);
    for op in OPS {
        for lit in lits {
            let code = compile(op, lit);
            let mut prepared = code.prepare(ctx).unwrap();
            let mut mask = SelectionMask::all_set(ids.len());
            prepared.eval_batch(ctx, &ids, &mut mask).unwrap();
            for (i, value) in values.iter().enumerate() {
                assert_eq!(
                    mask.is_set(i),
                    reference(op, value.as_ref(), lit),
                    "{op:?} {lit:?} on {value:?}"
                );
            }
        }
    }
}

/// Allocations of scanning `rows` rows of `op` against `lit`, in batches.
fn scan_allocations(op: BinaryOp, lit: &str, g: &Graph, ids: &[NodeId]) -> (usize, u64) {
    let view = ExecGraph::read(g);
    let params = BTreeMap::new();
    let ctx = ExecCtx::new(&view, &params);
    let code = compile(op, lit);
    let mut prepared = code.prepare(ctx).unwrap();
    let (kept, allocs, _) = allocations(|| {
        let mut kept = 0;
        for batch in ids.chunks(BATCH_ROWS) {
            let mut mask = SelectionMask::all_set(batch.len());
            prepared.eval_batch(ctx, batch, &mut mask).unwrap();
            kept += mask.count_ones(batch.len());
        }
        kept
    });
    (kept, allocs)
}

#[test]
fn a_string_scan_allocates_nothing_per_row() {
    // A third of the rows are civil strings, which decode through the
    // inline buffer.
    let values: Vec<Option<Value>> = (0..10_240)
        .map(|i| {
            Some(match i % 3 {
                0 => text(&format!("2010-03-13T07:37:{:02}", i % 60)),
                1 => text(&format!("héllo wörld number {i}")),
                _ => text(&format!("row-{i}")),
            })
        })
        .collect();
    let (g, ids) = graph_of(&values);
    for (op, lit) in [
        (BinaryOp::Contains, "wörld"),
        (BinaryOp::Eq, "row-5"),
        (BinaryOp::Neq, "row-5"),
        (BinaryOp::StartsWith, "2010-03"),
    ] {
        let (_, small) = scan_allocations(op, lit, &g, &ids[..2048]);
        let (kept, large) = scan_allocations(op, lit, &g, &ids);
        assert!(kept > 0, "{op:?} keeps rows");
        assert!(large < 64, "{op:?}: {large} allocations over 10240 rows");
        assert_eq!(small, large, "{op:?}: allocations grew with the row count");
    }
}
