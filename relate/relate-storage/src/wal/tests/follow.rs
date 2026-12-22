//! The read-only follower's tests: polling over a short or torn highest
//! segment, and the read-only open's refusal of a non-prefix short sole
//! first segment. Split from the open-path module, which owns the writable
//! constructors.

use super::*;

/// Poll once and require the repaired segment's frames: one record at
/// `expected_lsn` from segment 2. The `Idle`/`Gap` panics are the
/// contract both short-highest-segment tests pin — the follower must
/// neither miss the repaired frames nor misread the short header as a
/// gap. Returns the cursor so a caller can commit it.
fn assert_repaired_segment_delivers(follower: &mut Wal, expected_lsn: u64) -> Option<WalCursor> {
    match follower.poll_follow(0).unwrap() {
        WalCatchUp::Records { records, cursor } => {
            assert_eq!(records.len(), 1, "one record from the repaired segment");
            assert_eq!(records[0].lsn, expected_lsn);
            assert_eq!(cursor.seg_id, 2);
            Some(cursor)
        }
        WalCatchUp::Idle => panic!("frames in the repaired segment were not delivered"),
        WalCatchUp::Gap => panic!("a repaired short segment is not a gap"),
    }
}

/// A rotate that crashed after create-truncate, or one still in progress,
/// leaves a highest segment shorter than its magic. The follower treats it
/// as frameless and picks up the writer's frames once the segment is whole.
#[test]
fn poll_follow_tolerates_a_short_highest_segment() {
    let (dir, mut writer) = file_wal();
    writer
        .append_commit(1, &[RedoOp::DeleteNode { id: 7 }])
        .unwrap();
    writer.sync().unwrap();
    drop(writer);
    let mut follower = Wal::open_readonly(
        Arc::new(NativeVfs::new(dir.path())),
        "",
        0,
        Error::WAL_PAYLOAD_CAP_BYTES,
    )
    .unwrap();
    assert!(matches!(follower.poll_follow(0).unwrap(), WalCatchUp::Idle));

    let short = dir.path().join("00000002.log");
    std::fs::write(&short, &MAGIC[..3]).unwrap();
    assert!(matches!(follower.poll_follow(0).unwrap(), WalCatchUp::Idle));
    assert_eq!(std::fs::metadata(&short).unwrap().len(), 3);

    let mut writer = Wal::open(Arc::new(NativeVfs::new(dir.path())), "", 0).unwrap();
    assert_eq!(writer.active_seg_id(), Some(2));
    writer
        .append_commit(2, &[RedoOp::DeleteNode { id: 8 }])
        .unwrap();
    writer.sync().unwrap();
    if let Some(cursor) = assert_repaired_segment_delivers(&mut follower, 2) {
        follower.commit_follow_cursor(cursor).unwrap();
    }
    assert!(matches!(follower.poll_follow(0).unwrap(), WalCatchUp::Idle));
}

#[test]
fn records_after_pages_over_an_empty_closed_segment() {
    let vfs = wal_with_empty_closed_segment();
    let mut wal = Wal::open(Arc::clone(&vfs) as Arc<dyn Vfs>, "wal", 0).unwrap();
    let mut lsns = Vec::new();
    loop {
        let from = lsns.last().copied().unwrap_or(0);
        let page = wal.records_after(from, 1).unwrap();
        if page.is_empty() {
            break;
        }
        lsns.extend(page.iter().map(|r| r.lsn));
    }
    assert_eq!(lsns, vec![1]);
}

/// A page hint below a frameless closed segment must not scan it: the
/// hinted read crosses the empty segment to the active segment's record.
#[test]
fn records_after_hint_crosses_an_empty_closed_segment() {
    let vfs = wal_with_empty_closed_segment();
    let mut wal = Wal::open(Arc::clone(&vfs) as Arc<dyn Vfs>, "wal", 0).unwrap();
    wal.append_record(2, &[]).unwrap();
    let first = wal.records_after(0, 1).unwrap();
    assert_eq!(first.iter().map(|r| r.lsn).collect::<Vec<_>>(), vec![1]);
    let second = wal.records_after(1, 1).unwrap();
    assert_eq!(second.iter().map(|r| r.lsn).collect::<Vec<_>>(), vec![2]);
}

/// A read-only open over an empty WAL whose highest segment is short must
/// not leave a cursor under the magic, or every later poll fails the offset
/// check even after the writer repairs the segment.
#[test]
fn readonly_open_on_short_highest_segment_polls_after_repair() {
    let (dir, wal) = file_wal();
    drop(wal);
    let short = dir.path().join("00000002.log");
    std::fs::write(&short, &MAGIC[..3]).unwrap();

    let mut follower = Wal::open_readonly(
        Arc::new(NativeVfs::new(dir.path())),
        "",
        0,
        Error::WAL_PAYLOAD_CAP_BYTES,
    )
    .unwrap();
    let cursor = follower.follow_cursor().unwrap();
    assert_eq!(cursor.seg_id, 2);
    assert_eq!(cursor.offset, MAGIC.len() as u64);
    assert!(matches!(follower.poll_follow(0).unwrap(), WalCatchUp::Idle));

    let mut writer = Wal::open(Arc::new(NativeVfs::new(dir.path())), "", 0).unwrap();
    assert_eq!(writer.active_seg_id(), Some(2));
    writer
        .append_commit(1, &[RedoOp::DeleteNode { id: 7 }])
        .unwrap();
    writer.sync().unwrap();
    let _ = assert_repaired_segment_delivers(&mut follower, 1);
}

/// A read-only open over a sole first segment whose short header is not a
/// torn magic prefix fails: the tolerance admits only a torn creation or
/// rotation, and corruption is never frameless.
#[test]
fn readonly_open_rejects_a_non_prefix_short_sole_segment() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("00000001.log"), b"MZ").unwrap();
    match Wal::open_readonly(
        Arc::new(NativeVfs::new(dir.path())),
        "",
        0,
        Error::WAL_PAYLOAD_CAP_BYTES,
    ) {
        Err(err) => assert!(
            err.to_string().contains("truncated WAL magic"),
            "unexpected error: {err}"
        ),
        Ok(_) => panic!("a non-prefix short sole segment must fail a read-only open"),
    }
    assert_eq!(
        std::fs::read(dir.path().join("00000001.log")).unwrap(),
        b"MZ"
    );
}

/// A highest segment appearing after a clean read-only open, whose short
/// header is not a torn magic prefix, fails the follower's poll exactly as
/// it would fail the open: one classification, and corruption is never
/// frameless.
#[test]
fn poll_follow_rejects_a_mismatching_short_highest_segment() {
    let (dir, writer) = file_wal();
    drop(writer);
    let mut follower = Wal::open_readonly(
        Arc::new(NativeVfs::new(dir.path())),
        "",
        0,
        Error::WAL_PAYLOAD_CAP_BYTES,
    )
    .unwrap();
    std::fs::write(dir.path().join("00000002.log"), b"MZ").unwrap();
    let err = follower.poll_follow(0).unwrap_err();
    assert!(
        err.to_string().contains("truncated WAL magic"),
        "unexpected error: {err}"
    );
}

/// A WAL directory with no segment (a store copied without its empty
/// trailing segment) opens read-only as an empty log, creates nothing, polls
/// idle, and picks up the first segment a writer creates later.
#[test]
fn readonly_open_without_any_segment_is_an_empty_log() {
    let dir = tempfile::tempdir().unwrap();
    assert!(Wal::open_readonly(
        Arc::new(NativeVfs::new(dir.path())),
        "",
        5,
        Error::WAL_PAYLOAD_CAP_BYTES,
    )
    .is_err());
    let mut follower = Wal::open_readonly_checkpointed(
        Arc::new(NativeVfs::new(dir.path())),
        "",
        5,
        Error::WAL_PAYLOAD_CAP_BYTES,
    )
    .unwrap();
    assert_eq!(follower.lsn, 5);
    assert!(matches!(follower.poll_follow(5).unwrap(), WalCatchUp::Idle));
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);

    let mut writer = Wal::open(Arc::new(NativeVfs::new(dir.path())), "", 5).unwrap();
    writer
        .append_commit(6, &[RedoOp::DeleteNode { id: 9 }])
        .unwrap();
    writer.sync().unwrap();
    match follower.poll_follow(5).unwrap() {
        WalCatchUp::Records { records, .. } => assert_eq!(records.len(), 1),
        other => panic!("expected the writer's record, got {other:?}"),
    }
}

/// A backlog spread over many segments is caught up in bounded batches: no
/// walk returns more than the limit, the batches are contiguous and in
/// order, and resting each walk at the cursor it reports covers the whole
/// backlog (ADR-0555).
#[test]
fn follow_walk_delivers_a_long_backlog_in_bounded_batches() {
    let (dir, mut writer) = file_wal();
    for i in 1..=13i64 {
        writer
            .append_commit(i as u64, &[RedoOp::DeleteNode { id: i }])
            .unwrap();
        if i % 3 == 0 {
            writer.rotate().unwrap();
        }
    }
    writer.sync().unwrap();
    let vfs = NativeVfs::new(dir.path());
    let ids = list_segment_ids(&vfs, "").unwrap();
    let mut cursor: Option<WalCursor> = None;
    let (mut seen, mut batches) = (Vec::new(), 0);
    loop {
        let ctx = FollowContext {
            vfs: &vfs,
            prefix: "",
            ids: &ids,
            cursor,
            lsn: cursor.map_or(0, |c| c.lsn),
            last_commit_ts: cursor.map_or(0, |c| c.commit_ts),
            checkpoint_lsn: 0,
            batch_limit: 4,
        };
        match follow_walk(&ctx).unwrap() {
            FollowOutcome::Records { records, next } => {
                assert!(records.len() <= 4, "batch of {}", records.len());
                batches += 1;
                seen.extend(records.iter().map(|r| r.lsn));
                cursor = Some(next);
            }
            FollowOutcome::Idle { .. } => break,
            FollowOutcome::Gap => panic!("a contiguous backlog is not a gap"),
        }
    }
    assert_eq!(seen, (1..=13).collect::<Vec<u64>>());
    assert_eq!(batches, 4);
}
