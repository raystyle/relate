//! The plan-table presentation's own pins (LABS-449): the descriptor
//! list's drift-proof properties (headers and cells walk one list, the
//! extremes pinned by concrete names) and the moved model-side pins —
//! the never-executed derivation, the ratio cell, the footer line.

use std::collections::BTreeSet;

use super::super::plan_table::{
    memo_cell, never_executed, plan_columns, plan_row_cells, ratio_cell, warnings_footer_line,
    PlanColumn, PlanColumnFlags, PlanRow,
};
use relate_model::wire::{
    PlanInTxWire, PlanMemoWire, PlanMetricsWire, PlanPhasesWire, PlanProfiledFacts, PlanReadsWire,
};

/// One hand-built row facts bundle: a profiled node's metrics and
/// total, an estimate, and no warnings.
fn facts() -> PlanRow {
    PlanRow {
        operator: "+ ProduceResults".to_string(),
        id: 0,
        details: "1 item(s)".to_string(),
        estimated: Some(25),
        metrics: Some(PlanProfiledFacts {
            metrics: PlanMetricsWire {
                rows: Some(1),
                time_ns: 1_000,
                db_hits: 51,
                memory_bytes: 40,
                reads: PlanReadsWire {
                    hops: 51,
                    neighbor_walks: 3,
                    node_reads: 2,
                },
                phases: PlanPhasesWire {
                    seek_ns: 1,
                    walk_ns: 2,
                },
                ..Default::default()
            },
            total_time_ns: 2_000,
        }),
        input_rows: Some(1),
        is_root: true,
        warnings: vec![],
    }
}

/// The descriptor list's drift-proof properties (LABS-449): for every
/// flag bundle the header assembly and the cell assembly walk the one
/// filtered list — counts and orders match — and the two extremes are
/// pinned against concrete names, so a variant missing from the
/// hand-maintained render list (or a reordered one) fails loudly
/// instead of silently never rendering.
#[test]
fn header_and_cells_walk_the_same_descriptor_list() {
    assert_eq!(
        plan_columns(&PlanColumnFlags::default()),
        ["Operator", "Id", "Details"]
    );
    let all = plan_columns(&PlanColumnFlags {
        estimate: true,
        metrics: Some(BTreeSet::from([
            PlanColumn::Executed,
            PlanColumn::Nodes,
            PlanColumn::Rels,
            PlanColumn::Degree,
            PlanColumn::PeakWorkingSetBytes,
            PlanColumn::Memo,
        ])),
        warnings: true,
    });
    assert_eq!(
        all,
        [
            "Operator",
            "Id",
            "Details",
            "Executed",
            "Estimated Rows",
            "Rows",
            "Time (ms)",
            "Total (ms)",
            "Db Hits",
            "Nodes",
            "Rels",
            "Degree",
            "Memory (Bytes)",
            "Expression Built (Bytes)",
            "Peak Working Set (Bytes)",
            "Memo",
            "Est/Actual",
            "Warnings",
        ]
    );
    let bundles = [
        PlanColumnFlags {
            estimate: true,
            ..Default::default()
        },
        PlanColumnFlags {
            metrics: Some(BTreeSet::new()),
            ..Default::default()
        },
        PlanColumnFlags {
            estimate: true,
            metrics: Some(BTreeSet::from([PlanColumn::Executed])),
            warnings: true,
        },
        PlanColumnFlags {
            metrics: Some(BTreeSet::from([
                PlanColumn::Nodes,
                PlanColumn::Rels,
                PlanColumn::Degree,
                PlanColumn::PeakWorkingSetBytes,
                PlanColumn::Memo,
            ])),
            ..Default::default()
        },
    ];
    for flags in &bundles {
        let headers = plan_columns(flags);
        let cells = plan_row_cells(&facts(), flags);
        assert_eq!(
            headers.len(),
            cells.len(),
            "the header and the cells walk one list: {headers:?}"
        );
    }
}
/// An operator whose rows the engine did not count (ADR-0866) renders the
/// unavailable `-` in its `Rows` and `Est/Actual` cells — never a number and
/// never a ratio — and is not marked never-executed even when its input
/// clause produced no rows: it ran, it just did not count.
#[test]
fn an_uncounted_rows_renders_the_unavailable_cell_and_no_ratio() {
    let flags = PlanColumnFlags {
        estimate: true,
        metrics: Some(BTreeSet::from([PlanColumn::Executed])),
        warnings: false,
    };
    let headers = plan_columns(&flags);
    let cell = |row: &PlanRow, header: &str| {
        let at = headers
            .iter()
            .position(|h| *h == header)
            .unwrap_or_else(|| panic!("a {header} column in {headers:?}"));
        plan_row_cells(row, &flags)[at].clone()
    };
    let mut uncounted = facts();
    uncounted.is_root = false;
    uncounted.input_rows = Some(0);
    uncounted
        .metrics
        .as_mut()
        .expect("a profiled row")
        .metrics
        .rows = None;
    assert_eq!(cell(&uncounted, "Rows"), "-");
    assert_eq!(cell(&uncounted, "Est/Actual"), "-");
    assert_ne!(
        cell(&uncounted, "Time (ms)"),
        "(never executed)",
        "an uncounted operator ran"
    );
    // The counted row keeps its number and its ratio.
    let counted = facts();
    assert_eq!(cell(&counted, "Rows"), "1");
    assert_eq!(cell(&counted, "Est/Actual"), "25.0x !");
}

/// The `Memo` cell (ADR-0654 §5): `hits/probes`, `*` when any memo of the
/// operator gave up, empty where the operator has no group; and the column
/// renders only when some operator carries the group.
#[test]
fn memo_cell_reads_hits_over_probes_with_a_disabled_marker() {
    let memo = |hits, probes, disabled_count| PlanMemoWire {
        probes,
        hits,
        disabled_count,
        ..Default::default()
    };
    assert_eq!(memo_cell(None), "");
    assert_eq!(memo_cell(Some(memo(90, 100, 0))), "90/100");
    assert_eq!(memo_cell(Some(memo(1, 2_000_000, 2))), "1/2000000*");
    let mut with = facts();
    with.metrics.as_mut().unwrap().metrics.memo = Some(memo(7, 8, 0));
    let flags = {
        let mut flags = PlanColumnFlags::default();
        flags.fold_row(&facts());
        assert!(
            !flags.metrics.as_ref().unwrap().contains(&PlanColumn::Memo),
            "a memo-free plan: no column"
        );
        flags.fold_row(&with);
        flags
    };
    assert!(
        flags.metrics.as_ref().unwrap().contains(&PlanColumn::Memo),
        "a memo anywhere opens it"
    );
    let headers = plan_columns(&flags);
    let cells = plan_row_cells(&with, &flags);
    let at = headers.iter().position(|h| *h == "Memo").unwrap();
    assert_eq!(cells[at], "7/8");
    let cells = plan_row_cells(&facts(), &flags);
    assert_eq!(cells[at], "", "empty where the node has none");
}

/// The never-executed derivation policy: zero rows in and zero rows out —
/// the input fact arrives as the input clause's produced rows, `None`
/// when the operator starts from the statement's seed row.
#[test]
fn never_executed_derives_from_zero_rows_in_and_out() {
    assert!(
        never_executed(0, Some(0), false),
        "starved: zero in, zero out"
    );
    assert!(
        !never_executed(0, Some(1), false),
        "an input row means work"
    );
    assert!(
        !never_executed(0, None, false),
        "no input clause: the seed row"
    );
    assert!(
        !never_executed(1, Some(0), false),
        "producing rows from nothing is execution"
    );
    assert!(
        !never_executed(0, Some(0), true),
        "the root always executes: its zeros are the answer"
    );
}

/// The estimated-vs-actual ratio cell policy: the ratio renders `{n.n}x`,
/// the warning marker rides it at a 10x overshoot, and an undefined
/// ratio (no actual rows) renders nothing rather than a fabricated
/// number.
#[test]
fn ratio_cell_flags_a_ten_x_overshoot() {
    assert_eq!(ratio_cell(25, 1).as_deref(), Some("25.0x !"));
    assert_eq!(
        ratio_cell(10, 1).as_deref(),
        Some("10.0x !"),
        "10x or greater"
    );
    assert_eq!(
        ratio_cell(9, 1).as_deref(),
        Some("9.0x"),
        "under the marker"
    );
    assert_eq!(
        ratio_cell(25, 25).as_deref(),
        Some("1.0x"),
        "matching estimate"
    );
    assert_eq!(ratio_cell(25, 0), None, "undefined: no actual rows");
}

/// The one footer-line policy: one `Id <id>: <message>` entry per warning,
/// `; `-joined after the `Warnings` header.
#[test]
fn warnings_footer_line_joins_ids_and_messages() {
    assert_eq!(
        warnings_footer_line(&[(2, "the MATCH patterns share no join anchor")]),
        "Warnings: Id 2: the MATCH patterns share no join anchor"
    );
    assert_eq!(
        warnings_footer_line(&[
            (1, "estimated rows 10x or more above the actual rows"),
            (3, "the scan matches every node; add a label to narrow it"),
        ]),
        "Warnings: Id 1: estimated rows 10x or more above the actual rows; \
     Id 3: the scan matches every node; add a label to narrow it"
    );
}

/// REL8-2047: the `CALL { … } IN TRANSACTIONS` batch facts' two `Details`
/// marks — the counters, then the per-batch maxima — render only when the
/// arm ran batches; a zeroed group renders neither.
#[test]
fn in_tx_marks_render_behind_the_details() {
    let flags = {
        let mut flags = PlanColumnFlags::default();
        flags.fold_row(&facts());
        flags
    };
    let mut with = facts();
    with.metrics.as_mut().unwrap().metrics.intx = PlanInTxWire {
        batches: 4,
        committed: 3,
        rolled_back: 1,
        peak_input_rows_bytes: 900,
        peak_output_rows_bytes: 800,
        peak_scratch_bytes: 700,
        peak_wal_bytes: 600,
    };
    let details = &plan_row_cells(&with, &flags)[2];
    assert!(
        details.contains("in-tx batches=4 committed=3 rolled-back=1"),
        "the counters mark the cell: {details}"
    );
    assert!(
        details.contains("in-tx-peak input-rows=900 output-rows=800 scratch=700 wal=600"),
        "the maxima mark the cell: {details}"
    );
    let plain = &plan_row_cells(&facts(), &flags)[2];
    assert!(
        !plain.contains("in-tx"),
        "a zeroed group marks nothing: {plain}"
    );
}

/// ADR-0871: `Peak Working Set (Bytes)` appears only when at least one
/// profiled operator retained nonzero working-set bytes, and renders an
/// empty cell on sibling operators with zero.
#[test]
fn peak_working_set_column_appears_only_when_nonzero() {
    let zero_row = facts();
    let mut zero_flags = PlanColumnFlags::default();
    zero_flags.fold_row(&zero_row);
    assert!(
        !plan_columns(&zero_flags).contains(&"Peak Working Set (Bytes)"),
        "column omitted when all operators have 0 peak working set"
    );

    let mut nonzero_row = facts();
    nonzero_row
        .metrics
        .as_mut()
        .unwrap()
        .metrics
        .peak_working_set_bytes = 8192;
    let mut flags = PlanColumnFlags::default();
    flags.fold_row(&zero_row);
    flags.fold_row(&nonzero_row);
    let headers = plan_columns(&flags);
    let col = headers
        .iter()
        .position(|h| *h == "Peak Working Set (Bytes)")
        .expect("column present when any operator is nonzero");
    assert_eq!(plan_row_cells(&nonzero_row, &flags)[col], "8192");
    assert_eq!(plan_row_cells(&zero_row, &flags)[col], "");
}

#[test]
fn fold_row_transitions_executed_only_within_profiled_metrics() {
    let mut explain_row = facts();
    explain_row.metrics = None;
    explain_row.is_root = false;
    explain_row.input_rows = Some(0);

    let mut flags = PlanColumnFlags::default();
    flags.fold_row(&explain_row);
    assert_eq!(flags.metrics, None);
    assert!(!plan_columns(&flags).contains(&"Executed"));

    let root_row = facts();
    flags.fold_row(&root_row);
    let cols = flags.metrics.as_ref().expect("profiled row opens metrics");
    assert!(!cols.contains(&PlanColumn::Executed));
    assert!(!plan_columns(&flags).contains(&"Executed"));

    let mut starved_row = facts();
    starved_row.is_root = false;
    starved_row.input_rows = Some(0);
    starved_row
        .metrics
        .as_mut()
        .expect("profiled row")
        .metrics
        .rows = Some(0);
    flags.fold_row(&starved_row);
    let cols = flags.metrics.as_ref().expect("metrics stay open");
    assert!(cols.contains(&PlanColumn::Executed));
    assert!(plan_columns(&flags).contains(&"Executed"));

    flags.fold_row(&explain_row);
    assert!(flags
        .metrics
        .as_ref()
        .expect("metrics preserved")
        .contains(&PlanColumn::Executed));
}
