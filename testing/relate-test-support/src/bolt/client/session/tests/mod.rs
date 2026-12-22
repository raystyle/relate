mod handshake;
mod server;

use std::num::NonZeroUsize;
use std::time::Duration;

use relate_bolt::packstream::Pack;

use super::*;
use server::{
    failure_payload, msg_bookmark_success, msg_failure, msg_ignored, msg_record, msg_success,
    scripted_server, stalled_server, FakeServer,
};

fn assert_guarded_by_every_op(pipeline: &mut Pipeline, expected: &str) {
    assert_err_contains(pipeline.ensure_idle("run"), expected);
    assert_err_contains(pipeline.enqueue_with(|| unreachable!()), expected);
    assert_err_contains(pipeline.flush_with(|_| unreachable!()), expected);
    assert_err_contains(pipeline.begin_drain(), expected);
}

fn assert_batch_failed(drain: &BatchDrain, expected_rejected: usize, needles: &[&str]) {
    let (first_failure, rejected) = drain.failure().expect("expected failure outcome");
    assert_eq!(rejected, expected_rejected);
    for needle in needles {
        assert!(
            first_failure.contains(needle),
            "expected {needle:?} in {first_failure:?}"
        );
    }
}

fn assert_err_contains<T: std::fmt::Debug>(res: Result<T, String>, expected: &str) {
    let Err(err) = res else {
        panic!("expected error containing {expected:?}, got {res:?}");
    };
    assert!(err.contains(expected), "expected {expected:?} in {err:?}");
}

fn assert_pipeline_broken(mut session: Session) {
    assert_err_contains(session.run("RETURN 1"), "broken");
    assert_err_contains(session.enqueue_run_pull("RETURN 1", &[]), "broken");
    assert_err_contains(session.flush(), "broken");
    assert_err_contains(session.drain_batch(), "broken");
    assert_err_contains(session.goodbye(), "broken");
}

/// ADR-0495: a statement whose server never answers fails with the
/// authored timeout text — the platform's socket error is not what the
/// run reports.
#[test]
fn a_stalled_statement_fails_with_the_authored_timeout() {
    let server = stalled_server();
    let mut session =
        Session::connect_with_read_timeout(server.addr(), None, Duration::from_millis(250))
            .unwrap();
    let error = session.run_records("RETURN 1").unwrap_err();
    assert!(
        error.contains("read timeout") && error.contains("250ms"),
        "want the authored timeout naming the duration, got {error:?}"
    );
    assert_pipeline_broken(session);
    server.finish();
}

#[test]
fn pipeline_transitions_and_error_guards() {
    let mut pipeline = Pipeline::Idle;
    assert!(pipeline.ensure_idle("run").is_ok());
    assert!(pipeline.flush_with(|_| unreachable!()).is_ok());
    assert_eq!(pipeline.begin_drain(), Ok(0));
    assert_eq!(pipeline, Pipeline::Draining);
    pipeline.finish_drain(DrainExit::Recovered);
    assert_eq!(pipeline, Pipeline::Idle);

    assert!(pipeline.enqueue_with(|| Err("encode boom".into())).is_err());
    assert_eq!(pipeline, Pipeline::Idle);

    pipeline.enqueue_with(|| Ok(vec![1, 2])).unwrap();
    assert_eq!(
        pipeline,
        Pipeline::Queued {
            outbox: vec![1, 2],
            pairs: NonZeroUsize::new(1).unwrap(),
        }
    );
    assert!(pipeline.ensure_idle("run").is_err());
    assert!(pipeline.begin_drain().is_err());

    assert!(pipeline.enqueue_with(|| Err("encode boom".into())).is_err());
    pipeline.enqueue_with(|| Ok(vec![3])).unwrap();
    assert_eq!(
        pipeline,
        Pipeline::Queued {
            outbox: vec![1, 2, 3],
            pairs: NonZeroUsize::new(2).unwrap(),
        }
    );

    let mut written = Vec::new();
    pipeline
        .flush_with(|bytes| {
            written.extend_from_slice(bytes);
            Ok(())
        })
        .unwrap();
    assert_eq!(written, vec![1, 2, 3]);
    assert_eq!(
        pipeline,
        Pipeline::Flushed {
            in_flight: NonZeroUsize::new(2).unwrap(),
        }
    );

    assert!(pipeline.ensure_idle("run").is_err());
    assert!(pipeline.enqueue_with(|| unreachable!()).is_err());
    assert!(pipeline.flush_with(|_| unreachable!()).is_err());
    assert_eq!(pipeline.begin_drain(), Ok(2));
    assert_eq!(pipeline, Pipeline::Draining);
    assert_guarded_by_every_op(&mut pipeline, "in progress");

    pipeline.finish_drain(DrainExit::Recovered);
    assert_eq!(pipeline, Pipeline::Idle);

    pipeline.enqueue_with(|| Ok(vec![9])).unwrap();
    pipeline.flush_with(|_| Ok(())).unwrap();
    pipeline.begin_drain().unwrap();
    pipeline.finish_drain(DrainExit::Unrecovered);
    assert_eq!(pipeline, Pipeline::Broken);
}

#[test]
fn pipeline_failed_flush_poisons_state() {
    let mut pipeline = Pipeline::Idle;
    pipeline.enqueue_with(|| Ok(vec![1, 2])).unwrap();
    assert_eq!(
        pipeline.flush_with(|_| Err("io boom".into())),
        Err("io boom".to_string())
    );
    assert_eq!(pipeline, Pipeline::Broken);
    assert_guarded_by_every_op(&mut pipeline, "broken");
}

#[test]
fn batch_drain_failure_derives_rejected_count_from_pairs() {
    let applied = BatchDrain::default();
    assert_eq!(applied.failure(), None);
    assert_eq!(applied.rejected(), 0);

    let payload = failure_payload("Neo.ClientError", "boom");
    let failed = BatchDrain {
        pairs: 3,
        outcome: BatchOutcome::first_failure("RUN", &payload),
        bookmarks: vec![None],
    };
    assert_eq!(failed.applied(), 1);
    assert_batch_failed(&failed, 2, &["RUN failed:", "boom"]);
}

#[test]
fn session_rejects_illegal_pipeline_transitions_without_deadlock_or_desync() {
    let server = scripted_server(vec![
        msg_success(vec![]),
        msg_bookmark_success("relate:1"),
        msg_success(vec![]),
        msg_success(vec![]),
    ]);
    let mut session = Session::connect(server.addr()).unwrap();

    session.flush().unwrap();
    let empty = session.drain_batch().unwrap();
    assert_eq!(empty.outcome(), &BatchOutcome::AllApplied);
    assert_eq!(empty.applied(), 0);
    assert_eq!(empty.rejected(), 0);

    session.enqueue_run_pull("CREATE (:A)", &[]).unwrap();
    assert_err_contains(session.drain_batch(), "queued");
    assert_err_contains(session.run("RETURN 1"), "queued");

    session.flush().unwrap();
    assert_err_contains(session.enqueue_run_pull("CREATE (:B)", &[]), "flushed");
    assert_err_contains(session.flush(), "flushed");
    assert_err_contains(session.run("RETURN 1"), "flushed");

    let drained = session.drain_batch().unwrap();
    assert_eq!(drained.outcome(), &BatchOutcome::AllApplied);
    assert_eq!(drained.bookmarks(), &[Some("relate:1".to_string())]);
    assert_eq!(drained.rejected(), 0);

    session.run("RETURN 1").unwrap();
    session.goodbye().unwrap();

    assert_eq!(
        server.tags(),
        vec![
            tag::HELLO,
            tag::RUN,
            tag::PULL,
            tag::RUN,
            tag::PULL,
            tag::GOODBYE,
        ]
    );
}

fn open_queued_session(replies: Vec<Vec<u8>>) -> (FakeServer, Session) {
    let server = scripted_server(replies);
    let mut session = Session::connect(server.addr()).unwrap();
    session.enqueue_run_pull("CREATE (:A)", &[]).unwrap();
    (server, session)
}

#[test]
fn session_rejects_goodbye_while_queued_or_flushed() {
    let (server, session) = open_queued_session(vec![]);
    assert_err_contains(session.goodbye(), "queued");
    server.finish();

    let (server, mut session) = open_queued_session(vec![msg_success(vec![]), msg_success(vec![])]);
    session.flush().unwrap();
    assert_err_contains(session.goodbye(), "flushed");
    server.finish();
}

#[test]
fn drain_batch_transitions_to_draining_ignored_on_run_failure_and_resets() {
    let server = scripted_server(vec![
        msg_success(vec![]),
        msg_bookmark_success("relate:10"),
        msg_failure("Neo.ClientError.Syntax", "bad cypher"),
        msg_ignored(),
        msg_ignored(),
        msg_ignored(),
        msg_success(vec![]),
        msg_success(vec![]),
        msg_success(vec![]),
    ]);
    let mut session = Session::connect(server.addr()).unwrap();
    session.enqueue_run_pull("CREATE (:A)", &[]).unwrap();
    session.enqueue_run_pull("BROKEN", &[]).unwrap();
    session.enqueue_run_pull("CREATE (:B)", &[]).unwrap();
    session.flush().unwrap();

    let drained = session.drain_batch().unwrap();
    assert_eq!(drained.bookmarks(), &[Some("relate:10".to_string())]);
    assert_batch_failed(&drained, 2, &["RUN failed:", "bad cypher"]);

    session.run("RETURN 1").unwrap();
    session.goodbye().unwrap();

    assert!(server.tags().contains(&tag::RESET));
}

#[test]
fn drain_batch_transitions_to_draining_ignored_on_pull_failure_after_records() {
    let mut pull_records_then_fail = msg_record(vec![Pack::Int(1)]);
    pull_records_then_fail.extend(msg_failure("Neo.TransientError.Memory", "oom"));
    let server = scripted_server(vec![
        msg_success(vec![]),
        msg_success(vec![]),
        msg_success(vec![]),
        pull_records_then_fail,
        msg_ignored(),
        msg_ignored(),
        msg_success(vec![]),
    ]);
    let mut session = Session::connect(server.addr()).unwrap();
    session.enqueue_run_pull("RETURN 1", &[]).unwrap();
    session.enqueue_run_pull("RETURN 2", &[]).unwrap();
    session.enqueue_run_pull("RETURN 3", &[]).unwrap();
    session.flush().unwrap();

    let drained = session.drain_batch().unwrap();
    assert_eq!(drained.applied(), 1);
    assert_eq!(drained.bookmarks(), &[None]);
    assert_batch_failed(&drained, 2, &["PULL failed:", "oom"]);
    session.goodbye().unwrap();
    server.finish();
}

#[test]
fn drain_batch_failed_reset_breaks_pipeline() {
    let server = scripted_server(vec![
        msg_failure("Neo.ClientError.Syntax", "boom"),
        msg_ignored(),
        msg_failure("Neo.DatabaseError.General", "reset refused"),
    ]);
    let mut session = Session::connect(server.addr()).unwrap();
    session.enqueue_run_pull("BROKEN", &[]).unwrap();
    session.flush().unwrap();

    let drained = session.drain_batch().unwrap();
    assert_batch_failed(&drained, 1, &["RUN failed:", "boom"]);
    assert_pipeline_broken(session);
    server.finish();
}

#[test]
fn single_statement_failed_reset_breaks_pipeline() {
    let server = scripted_server(vec![
        msg_failure("Neo.ClientError.Syntax", "bad"),
        msg_failure("Neo.DatabaseError.General", "reset refused"),
    ]);
    let mut session = Session::connect(server.addr()).unwrap();
    assert_err_contains(session.run("BROKEN"), "bad");
    assert_pipeline_broken(session);
    server.finish();
}

#[test]
fn single_statement_unexpected_reply_breaks_pipeline() {
    let server = scripted_server(vec![msg_record(vec![Pack::Int(1)])]);
    let mut session = Session::connect(server.addr()).unwrap();
    assert_err_contains(
        session.run("RETURN 1"),
        "expected SUCCESS or FAILURE for RUN",
    );
    assert_pipeline_broken(session);
    assert_eq!(server.tags(), vec![tag::HELLO, tag::RUN]);
}

#[test]
fn drain_batch_protocol_error_breaks_pipeline() {
    let server = scripted_server(vec![
        msg_failure("Neo.ClientError.Syntax", "boom"),
        msg_ignored(),
        msg_success(vec![]),
        msg_ignored(),
    ]);
    let mut session = Session::connect(server.addr()).unwrap();
    session.enqueue_run_pull("BROKEN", &[]).unwrap();
    session.enqueue_run_pull("RETURN 1", &[]).unwrap();
    session.flush().unwrap();

    assert_err_contains(session.drain_batch(), "expected IGNORED");
    assert_pipeline_broken(session);
    server.finish();
}
