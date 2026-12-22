//! `load_csv.rs`'s unit tests, a child of it so they keep its private
//! items in scope.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;

use relate_core::{CapacityKind, Error, Value};
use relate_ir::Expr;
use relate_names::SmallName;

use super::super::test_support::{
    column, exec_cypher_on, int_cell, profiled_write_routed, try_exec_cypher_on, value_cell,
    ClauseRecords,
};
use super::{exec_load_csv, load_csv_feed, LoadCsvSource, LoadCsvSpec};
use crate::csv::{local_file_url, test_root, CsvPolicy};
use crate::ctx::ExecCtx;
use crate::exec::feed::FeedSource;
use crate::exec::stream::RowStream;
use crate::metrics::{ParkedRecord, PlanMetricsSite};
use crate::row::Row;
use crate::{ExecGraph, Graph};

fn csv_rooted_graph(root: &std::path::Path) -> Graph {
    let mut graph = Graph::default();
    graph.configure_load_csv(CsvPolicy::new(Some(root.to_path_buf()), None).unwrap());
    graph
}

fn csv_row(value: &str) -> Vec<Value> {
    vec![Value::List(vec![Value::String(value.into())].into())]
}

#[test]
fn load_csv_rejects_multi_char_field_terminator() {
    let graph = Graph::default();
    let view = ExecGraph::read(&graph);
    let params = BTreeMap::new();
    let url = Expr::String("rows.csv".into());
    let err = exec_load_csv(
        ExecCtx::new(&view, &params),
        vec![Row::new()],
        LoadCsvSpec {
            with_headers: false,
            url: &url,
            variable: &SmallName::from_name("row"),
            field_terminator: Some("||"),
        },
    )
    .unwrap_err();
    assert_eq!(
        err,
        Error::ty("LOAD CSV FIELDTERMINATOR must be exactly one character")
    );
}

#[test]
fn one_physical_read_per_statement() {
    let dir = test_root();
    let root = dir.path();
    fs::write(root.join("rows.csv"), "a\nb\n").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("rows.csv", root.join("alias.csv")).unwrap();
    let graph = csv_rooted_graph(root);
    let view = ExecGraph::read(&graph);
    let result = exec_cypher_on(
        &view,
        "UNWIND [1,2,3] AS n LOAD CSV FROM 'rows.csv' AS row RETURN n, row",
    );
    assert_eq!(result.rows.len(), 6);
    assert_eq!(
        result.rows[0],
        vec![
            Value::Int(1),
            Value::List(vec![Value::String("a".into())].into())
        ]
    );
    assert_eq!(view.csv.read_count(), 1);
    #[cfg(unix)]
    assert_eq!(view.csv.load("alias.csv").unwrap().as_ref(), "a\nb\n");
    assert_eq!(view.csv.read_count(), 1);
    assert_eq!(
        ExecGraph::read(&graph)
            .csv
            .load("rows.csv")
            .unwrap()
            .as_ref(),
        "a\nb\n"
    );
    assert_eq!(view.csv.read_count(), 1);
    // The CIP-202 fixture resolves from canned data, never a physical
    // read, even with a local root configured.
    assert_eq!(
        view.csv
            .load("https://data.neo4j.com/bands/artists.csv")
            .unwrap()
            .as_ref(),
        "1,ABBA,1992\n2,Roxette,1986\n3,Europe,1979\n"
    );
    assert_eq!(view.csv.read_count(), 1);
}

#[test]
fn load_csv_honors_rfc4180_quoting_across_lines() {
    let dir = test_root();
    let root = dir.path();
    fs::write(
        root.join("rows.csv"),
        "id,title,owner\n1,\"Neo4j, graph\nand \"\"Cypher\"\"\",42\n2,plain,7\n",
    )
    .unwrap();
    let graph = csv_rooted_graph(root);
    let view = ExecGraph::read(&graph);
    let result = exec_cypher_on(
        &view,
        "LOAD CSV WITH HEADERS FROM 'rows.csv' AS r RETURN r.id, r.title, r.owner",
    );
    let row = |id: &str, title: &str, owner: &str| {
        vec![id, title, owner]
            .into_iter()
            .map(|s| Value::String(s.into()))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        result.rows,
        vec![
            row("1", "Neo4j, graph\nand \"Cypher\"", "42"),
            row("2", "plain", "7"),
        ]
    );
}

/// `linenumber()` is the 1-based record number: the header record is
/// line 1 under WITH HEADERS (Neo4j's rule), so the first data row is 2;
/// a headerless read starts at 1. A blank record is a line.
#[test]
fn linenumber_counts_the_header_and_blank_records() {
    let dir = test_root();
    let root = dir.path();
    fs::write(root.join("headed.csv"), "a\n1\n\n3\n").unwrap();
    fs::write(root.join("plain.csv"), "x\ny\n").unwrap();
    let graph = csv_rooted_graph(root);
    let view = ExecGraph::read(&graph);
    let lines = |query: &str| column(&exec_cypher_on(&view, query), "n", int_cell);
    assert_eq!(
        lines("LOAD CSV WITH HEADERS FROM 'headed.csv' AS r RETURN linenumber() AS n"),
        vec![2, 4]
    );
    assert_eq!(
        lines("LOAD CSV FROM 'plain.csv' AS r RETURN linenumber() AS n"),
        vec![1, 2]
    );
}

/// The charge width is the columns `pull` really adds: the record
/// column plus every hidden position column, so a new stamped column
/// that skips `POSITION_WIDTH` fails here.
#[test]
fn the_charge_width_is_the_columns_a_built_row_adds() {
    let dir = test_root();
    fs::write(dir.path().join("rows.csv"), "a\n1\n").unwrap();
    let graph = csv_rooted_graph(dir.path());
    let view = ExecGraph::read(&graph);
    let url = Expr::String("rows.csv".into());
    let variable = SmallName::from("r");
    let mut source = LoadCsvSource::new(LoadCsvSpec {
        with_headers: false,
        url: &url,
        variable: &variable,
        field_terminator: None,
    })
    .unwrap();
    let params = BTreeMap::new();
    let ctx = ExecCtx::new(&view, &params);
    assert!(source.open(ctx, Row::new()).unwrap());
    let (_, width) = source.charge_facts().unwrap();
    let built = source.pull(ctx).unwrap().unwrap();
    assert_eq!(width, built.len());
}

/// `file()` is the source as the query spelled it minus a local `file:`
/// scheme, never the resolved host path (ADR-0081, ADR-0861); both functions are `null` outside `LOAD CSV`
/// and after an aggregating `WITH`; a non-aggregating `WITH` carries
/// them (ADR-0731).
#[test]
fn file_is_the_spelled_source_and_both_are_null_outside_load_csv() {
    let dir = test_root();
    let root = dir.path();
    fs::write(root.join("rows.csv"), "a\n1\n2\n3\n").unwrap();
    let graph = csv_rooted_graph(root);
    let view = ExecGraph::read(&graph);
    // Null cells are part of the contract here, so read every cell as is.
    let cells = |query: &str| column(&exec_cypher_on(&view, query), "v", value_cell);
    assert_eq!(
        cells("LOAD CSV FROM 'rows.csv' AS r RETURN file() AS v LIMIT 1"),
        vec![Value::String("rows.csv".into())]
    );
    assert_eq!(cells("RETURN linenumber() AS v"), vec![Value::Null]);
    assert_eq!(cells("RETURN file() AS v"), vec![Value::Null]);
    // Computed in the WITH that follows the clause: kept.
    assert_eq!(
        cells("LOAD CSV WITH HEADERS FROM 'rows.csv' AS r WITH r, linenumber() AS n RETURN n AS v"),
        vec![Value::Int(2), Value::Int(3), Value::Int(4)]
    );
    // A non-aggregating projection carries the position: plain, `*`,
    // and one that drops the record variable.
    for with in ["WITH r", "WITH *", "WITH r.a AS a"] {
        assert_eq!(
            cells(&format!(
                "LOAD CSV WITH HEADERS FROM 'rows.csv' AS r {with} RETURN linenumber() AS v"
            )),
            vec![Value::Int(2), Value::Int(3), Value::Int(4)],
            "{with}"
        );
        assert_eq!(
            cells(&format!(
                "LOAD CSV WITH HEADERS FROM 'rows.csv' AS r {with} RETURN file() AS v"
            )),
            vec![Value::String("rows.csv".into()); 3],
            "{with}"
        );
    }
    // An aggregating projection ends the per-record context: null.
    assert_eq!(
        cells("LOAD CSV WITH HEADERS FROM 'rows.csv' AS r WITH count(*) AS c RETURN linenumber() AS v"),
        vec![Value::Null]
    );
}

/// The call is per row, not row-stable: a filter on a
/// value computed from it and aggregates over
/// `linenumber()` see each record's own number.
#[test]
fn linenumber_is_evaluated_per_row_in_filters_and_aggregates() {
    let dir = test_root();
    let root = dir.path();
    fs::write(root.join("rows.csv"), "a\n1\n2\n3\n").unwrap();
    let graph = csv_rooted_graph(root);
    let view = ExecGraph::read(&graph);
    let one = |query: &str| column(&exec_cypher_on(&view, query), "v", int_cell)[0];
    assert_eq!(
        one("LOAD CSV WITH HEADERS FROM 'rows.csv' AS r WITH r, linenumber() AS n WHERE n > 2 RETURN count(*) AS v"),
        2
    );
    assert_eq!(
        one("LOAD CSV WITH HEADERS FROM 'rows.csv' AS r RETURN count(DISTINCT linenumber()) AS v"),
        3
    );
    assert_eq!(
        one("LOAD CSV WITH HEADERS FROM 'rows.csv' AS r RETURN max(linenumber()) AS v"),
        4
    );
}

/// Neo4j-parity ragged-row rule: under WITH HEADERS a short record maps
/// the missing names to null, as does an empty unquoted cell; extra
/// cells past the header width are dropped; list rows keep their
/// natural width.
#[test]
fn load_csv_with_headers_maps_missing_cells_to_null() {
    let dir = test_root();
    let root = dir.path();
    fs::write(root.join("ragged.csv"), "a,b,c\n1,2\n3,4,5,6\n9,\n").unwrap();
    let graph = csv_rooted_graph(root);
    let view = ExecGraph::read(&graph);
    let result = exec_cypher_on(
        &view,
        "LOAD CSV WITH HEADERS FROM 'ragged.csv' AS r RETURN r.a, r.b, r.c",
    );
    let s = |v: &str| Value::String(v.into());
    assert_eq!(
        result.rows,
        vec![
            vec![s("1"), s("2"), Value::Null],
            vec![s("3"), s("4"), s("5")],
            vec![s("9"), Value::Null, Value::Null],
        ]
    );
    let lists = exec_cypher_on(&view, "LOAD CSV FROM 'ragged.csv' AS row RETURN row");
    assert_eq!(
        lists.rows,
        vec![
            vec![Value::List(vec![s("a"), s("b"), s("c")].into())],
            vec![Value::List(vec![s("1"), s("2")].into())],
            vec![Value::List(vec![s("3"), s("4"), s("5"), s("6")].into())],
            vec![Value::List(vec![s("9"), Value::Null].into())],
        ]
    );
}

#[test]
fn header_record_is_extracted_before_the_blank_line_policy() {
    let dir = test_root();
    let root = dir.path();
    // A blank line after the header yields no row; the header is the
    // file's first record.
    fs::write(root.join("rows.csv"), "id,name\n\n1,abba\n").unwrap();
    let graph = csv_rooted_graph(root);
    let view = ExecGraph::read(&graph);
    let result = exec_cypher_on(
        &view,
        "LOAD CSV WITH HEADERS FROM 'rows.csv' AS r RETURN r.id, r.name",
    );
    assert_eq!(
        result.rows,
        vec![vec![
            Value::String("1".into()),
            Value::String("abba".into()),
        ]]
    );
    // A leading blank line is the header record (one empty name): the
    // blank-line policy never runs ahead of header extraction, so map
    // rows cannot silently degrade to list rows.
    fs::write(root.join("leading.csv"), "\n1,2\n").unwrap();
    let result = exec_cypher_on(
        &view,
        "LOAD CSV WITH HEADERS FROM 'leading.csv' AS r RETURN keys(r), r['']",
    );
    assert_eq!(
        result.rows,
        vec![vec![
            Value::List(vec![Value::String("".into())].into()),
            Value::String("1".into()),
        ]]
    );
}

#[test]
fn reused_view_reads_edited_source_on_each_execute() {
    let dir = test_root();
    let root = dir.path();
    let path = root.join("rows.csv");
    fs::write(&path, "first\n").unwrap();
    let graph = csv_rooted_graph(root);
    let view = ExecGraph::read(&graph);
    let query = "UNWIND [1,2,3] AS n LOAD CSV FROM 'rows.csv' AS row RETURN row";

    assert_eq!(exec_cypher_on(&view, query).rows, vec![csv_row("first"); 3]);
    assert_eq!(view.csv.read_count(), 1);
    fs::write(&path, "second\n").unwrap();
    assert_eq!(
        exec_cypher_on(&view, query).rows,
        vec![csv_row("second"); 3]
    );
    assert_eq!(view.csv.read_count(), 2);
}

#[test]
fn reused_view_clears_canonical_memo_for_distinct_source_spellings() {
    let dir = test_root();
    let root = dir.path();
    let path = root.join("rows.csv");
    fs::write(&path, "first\n").unwrap();
    let graph = csv_rooted_graph(root);
    let view = ExecGraph::read(&graph);

    let relative = "LOAD CSV FROM 'rows.csv' AS row RETURN row";
    assert_eq!(exec_cypher_on(&view, relative).rows, vec![csv_row("first")]);
    fs::write(&path, "second\n").unwrap();
    let absolute = format!(
        "LOAD CSV FROM '{}' AS row RETURN row",
        local_file_url(&path)
    );
    assert_eq!(
        exec_cypher_on(&view, &absolute).rows,
        vec![csv_row("second")]
    );
    assert_eq!(view.csv.read_count(), 2);
}

#[test]
fn reused_view_reports_removed_source_on_next_execute() {
    let dir = test_root();
    let root = dir.path();
    let path = root.join("rows.csv");
    fs::write(&path, "first\n").unwrap();
    let graph = csv_rooted_graph(root);
    let view = ExecGraph::read(&graph);
    let query = "LOAD CSV FROM 'rows.csv' AS row RETURN row";

    assert_eq!(exec_cypher_on(&view, query).rows, vec![csv_row("first")]);
    fs::remove_file(path).unwrap();
    assert_eq!(
        try_exec_cypher_on(&view, query).err().unwrap(),
        Error::execution("LOAD CSV file unavailable")
    );
    assert_eq!(view.csv.read_count(), 1);
}

#[cfg(unix)]
#[test]
fn reused_view_observes_in_root_symlink_retarget_next_execute() {
    use std::os::unix::fs::symlink;

    let dir = test_root();
    let root = dir.path();
    fs::write(root.join("first.csv"), "first\n").unwrap();
    fs::write(root.join("second.csv"), "second\n").unwrap();
    let alias = root.join("alias.csv");
    symlink("first.csv", &alias).unwrap();
    let graph = csv_rooted_graph(root);
    let view = ExecGraph::read(&graph);
    let first =
        "UNWIND ['alias.csv','first.csv','alias.csv'] AS src LOAD CSV FROM src AS row RETURN row";
    assert_eq!(exec_cypher_on(&view, first).rows, vec![csv_row("first"); 3]);
    assert_eq!(view.csv.read_count(), 1);

    fs::remove_file(&alias).unwrap();
    symlink("second.csv", &alias).unwrap();
    let second = "UNWIND ['alias.csv','second.csv'] AS src LOAD CSV FROM src AS row RETURN row";
    assert_eq!(
        exec_cypher_on(&view, second).rows,
        vec![csv_row("second"); 2]
    );
    assert_eq!(view.csv.read_count(), 2);
}

/// LABS-1845: the materializing form charges each source's output
/// (records x carried width) to the running total before its first row
/// is built — the wide-row `UNWIND` charge rule, same numbers,
/// different producer. A file a plain (non-folding) projection
/// consumes must refuse at a lowered cap instead of building the rows.
#[test]
fn loading_a_plain_projection_charges_the_row_clones() {
    let dir = test_root();
    let root = dir.path();
    fs::write(root.join("many.csv"), "1\n".repeat(50_000)).unwrap();
    let mut graph = csv_rooted_graph(root);
    graph.configure_expression_memory_limit(Some(1 << 20));
    let view = ExecGraph::read(&graph);
    let error = try_exec_cypher_on(&view, "LOAD CSV FROM 'many.csv' AS row RETURN row")
        .err()
        .expect("a materialized LOAD CSV must be refused at the lowered cap");
    assert!(
        matches!(
            &error,
            Error::Capacity {
                kind: CapacityKind::Expression,
                ..
            }
        ),
        "expected the typed expression-capacity refusal, got: {error}"
    );
}

/// LABS-1845 (ADR-0555): the same file, the same lowered cap, the same
/// clause — only the consumer differs. An aggregation folds the rows as
/// the records are read, so the charge the plain projection refuses is
/// never booked and the answer is one integer however long the file is:
/// the parked feed never materializes (the distinguishing input is the
/// consumer, the file is identical to the refusing test above).
#[test]
fn a_folding_consumer_streams_the_file_whatever_the_record_count() {
    let dir = test_root();
    let root = dir.path();
    fs::write(root.join("many.csv"), "1\n".repeat(50_000)).unwrap();
    let mut graph = csv_rooted_graph(root);
    graph.configure_expression_memory_limit(Some(1 << 20));
    let view = ExecGraph::read(&graph);
    let result = exec_cypher_on(
        &view,
        "LOAD CSV FROM 'many.csv' AS row RETURN count(row) AS c",
    );
    assert_eq!(result.rows, vec![vec![Value::Int(50_000)]]);
}

/// The ordered window is a fold too (the classification's `may_cut`
/// half): `ORDER BY ... LIMIT` over the file parks the generator and the
/// bounded top-k heap folds the rows as the records are read, so the
/// plain projection's refusal at the same lowered cap never fires —
/// pinned for this producer independently of the aggregation test, so
/// a park narrowed to aggregations alone would collect the file and
/// fail here.
#[test]
fn an_ordered_window_streams_the_file_whatever_the_record_count() {
    let dir = test_root();
    let root = dir.path();
    fs::write(root.join("many.csv"), "1\n".repeat(50_000)).unwrap();
    let mut graph = csv_rooted_graph(root);
    graph.configure_expression_memory_limit(Some(1 << 20));
    let view = ExecGraph::read(&graph);
    let result = exec_cypher_on(
        &view,
        "LOAD CSV FROM 'many.csv' AS row RETURN row[0] AS v ORDER BY v LIMIT 3",
    );
    assert_eq!(
        result.rows,
        vec![vec![Value::String("1".into())]; 3],
        "the window answers from the streamed records"
    );
}

/// The collecting drain books the same PROFILE facts the streaming walk
/// does: a feed whose rows a consumer collects (a parked generator
/// whose window resolves to none) reports the rows it generated, not
/// zero. Pinned at the spine — the feed's own stats after
/// `materialize` — because no 64-bit bound resolves a parked window to
/// none through Cypher (`skip + limit` cannot overflow `usize`).
#[test]
fn a_collected_feed_reports_its_rows_like_a_streamed_one() {
    let dir = test_root();
    let root = dir.path();
    fs::write(root.join("rows.csv"), "a\nb\nc\n").unwrap();
    let graph = csv_rooted_graph(root);
    let view = ExecGraph::read(&graph);
    let params = BTreeMap::new();
    let url = Expr::String("rows.csv".into());
    let variable = SmallName::from_name("row");
    let sink = ClauseRecords(RefCell::new(Vec::new()));
    let mut feed = load_csv_feed(
        ExecCtx::new(&view, &params),
        RowStream::held(vec![Row::new()]),
        LoadCsvSpec {
            with_headers: false,
            url: &url,
            variable: &variable,
            field_terminator: None,
        },
        Some(ParkedRecord::at(PlanMetricsSite::at(&sink, 1, 0), 0)),
    )
    .unwrap();
    let facts = feed.facts().expect("a feed built with a record has facts");
    assert_eq!(feed.materialize().unwrap().len(), 3);
    facts.report();
    let records = sink.0.take();
    assert_eq!(records.len(), 1);
    assert_eq!(
        records[0].rows,
        Some(3),
        "the collecting drain notes every row"
    );
}

/// LABS-1845: a streamed `LOAD CSV` reports its own clause facts after
/// its consumer drained it — the rows it generated (3, the file's
/// records), one row's size as its in-flight memory, no expression
/// bytes (no list was built) — at its own PROFILE position, while the
/// consuming aggregation reports its own.
#[test]
fn a_streamed_load_csv_records_its_own_clause_facts() {
    let dir = test_root();
    let root = dir.path();
    fs::write(root.join("rows.csv"), "a\nb\nc\n").unwrap();
    let graph = csv_rooted_graph(root);
    let records = profiled_write_routed(
        &graph,
        "LOAD CSV FROM 'rows.csv' AS row RETURN count(row) AS c",
    );
    assert_eq!(
        records.len(),
        2,
        "the LOAD CSV and its consumer, one record each"
    );
    let load = &records[0];
    assert_eq!(load.clause, 0);
    assert_eq!(
        load.rows,
        Some(3),
        "the parked feed's facts report after the drain"
    );
    assert_eq!(load.expression_built_bytes, 0, "no list was built");
    assert!(
        load.memory_bytes > 0,
        "one row's size is the in-flight memory"
    );
    assert_eq!(records[1].clause, 1);
}

/// LABS-1845: the charge facts are the materializing form's alone — a
/// source opened for streaming never counts its records. The count
/// (which re-walks the remaining text) is read off the open read only
/// by `charge_facts`, and it bills the rows the walk will build: the
/// seam's own contract is pinned here — open, then count, then pull —
/// with a blank record in the file, which yields no row and so is not
/// billed.
#[test]
fn the_charge_count_is_the_rows_the_open_source_will_add() {
    let dir = test_root();
    let root = dir.path();
    fs::write(root.join("rows.csv"), "a\n\nb\nc\n").unwrap();
    let graph = csv_rooted_graph(root);
    let view = ExecGraph::read(&graph);
    let params = BTreeMap::new();
    let url = Expr::String("rows.csv".into());
    let variable = SmallName::from_name("row");
    let mut source = LoadCsvSource::new(LoadCsvSpec {
        with_headers: false,
        url: &url,
        variable: &variable,
        field_terminator: None,
    })
    .unwrap();
    let ctx = ExecCtx::new(&view, &params);
    // Nothing open yet: the spine never reads the facts before an
    // open succeeds, and pulling with nothing open is spent.
    assert!(source.pull(ctx).unwrap().is_none());
    assert!(source.open(ctx, Row::new()).unwrap());
    assert_eq!(
        source.charge_facts().unwrap().0,
        3,
        "three records yield a row; the blank one is not billed"
    );
    let mut pulled = 0;
    while source.pull(ctx).unwrap().is_some() {
        pulled += 1;
    }
    assert_eq!(pulled, 3, "the count matches what the walk built");
}
