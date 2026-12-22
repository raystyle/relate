//! The GRAPH COUNTS entity-count snapshot's behavior at the graph
//! boundary: the write-window decline budget (a commit mid-apply fails
//! the read in bounded time, never torn counts) and the restored state
//! (the counts fold with the checkpoint rows). The payload rendering is
//! pinned in `exec::procedure_rows::graph_counts`' tests.

use std::collections::BTreeMap;
use std::sync::Arc;

use relate_core::{Node, PropertyMap, Relationship};

use crate::graph::count_snapshot::{EntityCounts, TokenCounts};
use crate::graph::test_support::labelled_node;
use crate::graph::Graph;

/// A write window held open across the whole read budget fails the read
/// with the typed error: the mutation is staged INSIDE the observed
/// window (its counts already bumped, not yet published), every guarded
/// attempt declines, and the bounded backoff ends in a failure rather
/// than a hang or a torn snapshot.
#[test]
fn a_write_window_open_past_the_read_budget_fails_the_read() {
    let graph = Graph::default();
    graph.begin_write().expect("the write window opens");
    labelled_node(&graph, &["N"]);
    let error = graph
        .graph_entity_counts(None)
        .expect_err("the open write window declines every attempt");
    assert!(
        error
            .to_string()
            .contains("stayed mid-commit for the whole read window"),
        "{error}"
    );
    graph.commit_write();
}

/// A commit that publishes while the read is between attempts is answered
/// on a later attempt — the decline is a retry, not a failure. The writer
/// holds its window briefly (the routine grouped-apply scale the backoff
/// budget covers), and the answer carries the just-published counts: the
/// arm the budget exists for.
#[test]
fn a_commit_publishing_mid_read_is_answered_after_the_decline() {
    let graph = Arc::new(Graph::default());
    // The window is open and the node staged before the reader starts (the
    // channel is that ordering), so the read's first attempts decline.
    let (window_open, reader_starts) = std::sync::mpsc::channel::<()>();
    let writer = {
        let g = Arc::clone(&graph);
        std::thread::spawn(move || {
            g.begin_write().expect("the writer's window opens");
            labelled_node(&g, &["N"]);
            window_open.send(()).expect("the reader is waiting");
            std::thread::sleep(std::time::Duration::from_millis(20));
            g.commit_write();
        })
    };
    reader_starts
        .recv()
        .expect("the writer stages its window first");
    let counts = graph
        .graph_entity_counts(None)
        .expect("the read answers once the writer publishes");
    writer.join().expect("the writer finishes");
    assert_eq!(counts.nodes.total, 1);
    assert_eq!(counts.nodes.per_token, vec![("N".to_string(), 1)]);
    assert_eq!(counts.relationships.total, 0);
}

/// A cancelled statement stops paying the budget: the canonical poll
/// between attempts lowers to the cancellation error instead of sleeping
/// out the window.
#[test]
fn a_cancelled_statement_stops_paying_the_budget() {
    let graph = Graph::default();
    let token = relate_core::CancelToken::new();
    token.cancel();
    let error = graph
        .graph_entity_counts(Some(&token))
        .expect_err("the cancelled statement fails fast");
    assert_eq!(error.to_string(), "query cancelled");
}

/// A graph reopened from a checkpoint serves its restored counts on the
/// first read — the restore's wholesale fold rebuilds the count state
/// with the rows, so no consult or scan is needed (the payload-facing
/// check on `data.nodes`/`data.relationships` lives in the exec tests).
#[test]
fn a_restored_graph_serves_its_restored_counts() {
    let graph = Graph::default();
    for id in 0..3 {
        graph
            .load_checkpoint_node(Node::new(
                id,
                Arc::new(vec!["N".into()]),
                PropertyMap::share(BTreeMap::new()),
            ))
            .expect("the checkpoint row restores");
    }
    graph
        .load_checkpoint_rel(Relationship::new(
            0,
            0,
            1,
            "T".into(),
            PropertyMap::share(BTreeMap::new()),
        ))
        .expect("the checkpoint row restores");
    graph.set_commit_ts(1);
    // The open flow's post-replay step: folds adjacency and, with it,
    // the count state — the state a reopen's first GRAPH COUNTS reads.
    graph.finish_restore();
    assert_eq!(
        graph.graph_entity_counts(None).expect("the snapshot reads"),
        EntityCounts {
            nodes: TokenCounts {
                total: 3,
                per_token: vec![("N".to_string(), 3)],
            },
            relationships: TokenCounts {
                total: 1,
                per_token: vec![("T".to_string(), 1)],
            },
        }
    );
}
