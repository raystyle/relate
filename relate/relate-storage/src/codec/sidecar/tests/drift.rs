use std::sync::Arc;

use super::ada_graph;
use super::spy::{SpyVault, SpyVfs};
use crate::codec::folder::FolderFiles;
use crate::codec::sidecar::*;

#[test]
#[expect(
    clippy::clone_on_ref_ptr,
    reason = "unsizing coercion blocks Arc::clone"
)]
fn drift_summary_bounds_paths_and_formats_overflow() {
    let mem = Arc::new(crate::MemoryVfs::new());
    let spy = SpyVfs::new(mem.clone());
    let mut manifest = SidecarManifest::bootstrap(SidecarCodec::Markdown);
    manifest.guards_store_files = true;
    for i in 0..8 {
        let name = format!("Person/m{i:02}.md");
        crate::atomic_write(&*mem, &name, b"old-body").unwrap();
        manifest.files.insert(name, FileStat::of(b"old-body"));
    }
    for i in 0..7 {
        let name = format!("Person/d{i:02}.md");
        manifest.files.insert(name, FileStat::of(b"gone"));
    }
    for i in 0..8 {
        crate::atomic_write(&*mem, &format!("Person/m{i:02}.md"), b"new-body").unwrap();
    }
    for i in 0..7 {
        crate::atomic_write(&*mem, &format!("Person/a{i:02}.md"), b"added").unwrap();
    }
    let open = crate::codec::markdown::builtin(None);
    let class = FolderFiles::candidates(&open, &[]);
    spy.take();
    let drift = crate::codec::sidecar::vault::vault_drift_stat_first(
        &VaultWalk::new(&*spy, &class),
        &manifest,
    )
    .unwrap();
    let log = spy.take();
    assert_eq!(drift.added.paths.len(), DRIFT_PATH_CAP);
    assert_eq!(drift.added.more, 2);
    assert_eq!(drift.modified.paths.len(), DRIFT_PATH_CAP);
    assert!(drift.truncated_scan);
    assert_eq!(drift.deleted.paths.len(), DRIFT_PATH_CAP);
    assert_eq!(drift.deleted.more, 2);
    assert_eq!(
        log.read_opens.len(),
        DRIFT_PATH_CAP,
        "CRC fallback stops after reaching path cap"
    );
    let rendered = drift.to_string();
    assert!(rendered.contains("added: Person/a00.md"), "{rendered}");
    assert!(rendered.contains("(+2 more)"), "{rendered}");
    assert!(rendered.contains("modified: Person/m00.md"), "{rendered}");
    assert!(rendered.contains("(+more)"), "{rendered}");
    assert!(rendered.contains("deleted: Person/d00.md"), "{rendered}");
}

#[test]
fn drift_summary_truncated_with_length_overflow_formats_cleanly() {
    let mem = Arc::new(crate::MemoryVfs::new());
    let mut manifest = SidecarManifest::bootstrap(SidecarCodec::Markdown);
    manifest.guards_store_files = true;
    for i in 0..7 {
        let name = format!("Person/m{i:02}.md");
        crate::atomic_write(&*mem, &name, b"old-body").unwrap();
        manifest.files.insert(name, FileStat::of(b"old-body"));
    }
    for i in 0..5 {
        crate::atomic_write(&*mem, &format!("Person/m{i:02}.md"), b"new-body").unwrap();
    }
    crate::atomic_write(&*mem, "Person/m05.md", b"much-longer-body").unwrap();
    crate::atomic_write(&*mem, "Person/m06.md", b"alt-body").unwrap();
    let open = crate::codec::markdown::builtin(None);
    let class = FolderFiles::candidates(&open, &[]);
    let drift = crate::codec::sidecar::vault::vault_drift_stat_first(
        &VaultWalk::new(&*mem, &class),
        &manifest,
    )
    .unwrap();
    assert_eq!(drift.modified.paths.len(), DRIFT_PATH_CAP);
    assert_eq!(drift.modified.more, 0);
    assert!(drift.truncated_scan);
    let rendered = drift.to_string();
    assert!(rendered.ends_with(" (+more)"), "{rendered}");
    assert!(!rendered.contains("+1+"), "{rendered}");
}

#[test]
fn drift_errors_keep_pinned_substrings_and_avoid_wal_dirty_catch_22() {
    let fx = SpyVault::checkpointed(ada_graph());
    let class = fx.class();
    let drift = DriftSummary::modified("Person/Ada.md");

    let clean_err = changed_while_open(&class, &drift, false).to_string();
    assert!(
        clean_err.contains("the markdown vault changed on disk while the database was open"),
        "{clean_err}"
    );
    assert!(clean_err.contains("modified: Person/Ada.md"), "{clean_err}");
    assert!(
        clean_err.contains("close the database and reopen"),
        "{clean_err}"
    );

    let dirty_err = changed_while_open(&class, &drift, true).to_string();
    assert!(
        dirty_err.contains("the markdown vault changed on disk while the database was open"),
        "{dirty_err}"
    );
    assert!(dirty_err.contains("modified: Person/Ada.md"), "{dirty_err}");
    assert!(dirty_err.contains(".relate/wal/"), "{dirty_err}");
    assert!(
        dirty_err.contains("revert the external edits"),
        "{dirty_err}"
    );
    assert!(!dirty_err.contains("let your edits in"), "{dirty_err}");

    let clean_lsn_err = changed_while_open_at_lsn(&fx.target, &class, &drift, 0)
        .unwrap()
        .to_string();
    assert_eq!(clean_lsn_err, clean_err);

    let (wal_vfs, wal_prefix) = fx.target.wal_vfs();
    let mut wal = crate::Wal::open(wal_vfs, wal_prefix, 0).unwrap();
    wal.append_commit(1, &[]).unwrap();
    wal.sync().unwrap();

    let dirty_lsn_err = changed_while_open_at_lsn(&fx.target, &class, &drift, 0)
        .unwrap()
        .to_string();
    assert_eq!(dirty_lsn_err, dirty_err);

    std::fs::write(fx.dir.path().join("Person/Ada.md"), b"edited").unwrap();

    let census_err = stat_first_census(&fx.target, &class)
        .err()
        .expect("dirty-WAL external edit must refuse")
        .to_string();
    assert!(
        census_err.contains("the markdown vault changed on disk while the database was open"),
        "{census_err}"
    );
    assert!(
        census_err.contains("modified: Person/Ada.md"),
        "{census_err}"
    );
    assert!(census_err.contains(".relate/wal/"), "{census_err}");

    let open_err = check_open_guard(
        &fx.target,
        &class,
        &ReplayWindow {
            wal_lsn: 1,
            checkpoint_lsn: 0,
        },
    )
    .unwrap_err()
    .to_string();
    assert!(
        open_err.contains(
            "the markdown vault changed on disk while uncheckpointed writes were pending"
        ),
        "{open_err}"
    );
    assert!(open_err.contains("modified: Person/Ada.md"), "{open_err}");
    assert!(open_err.contains(".relate/wal/"), "{open_err}");
    assert!(open_err.contains("revert the external edits"), "{open_err}");
}

#[test]
fn changed_while_open_at_lsn_propagates_wal_read_error() {
    let fx = SpyVault::checkpointed(ada_graph());
    let class = fx.class();
    let drift = DriftSummary::modified("Person/Ada.md");
    let (wal_vfs, wal_prefix) = fx.target.wal_vfs();
    crate::atomic_write(
        &*wal_vfs,
        &crate::vfs::virt_join(wal_prefix, "00000001.log"),
        b"NOT_A_VALID_WAL_HEADER",
    )
    .unwrap();

    let err = changed_while_open_at_lsn(&fx.target, &class, &drift, 0)
        .expect_err("corrupt WAL must propagate instead of defaulting to wal_dirty");
    assert!(
        !err.to_string().contains("changed on disk"),
        "WAL read error must surface directly: {err}"
    );
}

#[test]
fn drift_summary_sanitizes_control_and_format_characters_while_keeping_benign_paths() {
    let fx = SpyVault::checkpointed(ada_graph());
    let class = fx.class();

    // Cover ANSI escape, newline log injection, tab/CR, bell/NUL, bidi override, and mixed benign paths.
    let mut drift = DriftSummary::default();
    drift.added.paths = vec![
        "Person/normal_file.md".to_string(),
        "Person/malicious\x1b[31mfile.md".to_string(),
        "Person/evil.md\nInjectedLogEntry: ALERT".to_string(),
    ];
    drift.modified.paths = vec![
        "Person/tab\tand_cr\r.md".to_string(),
        "Person/bell\x07_nul\x00_bidi\u{202e}.md".to_string(),
    ];
    drift.deleted.paths = vec!["Person/safe.md".to_string()];

    for wal_dirty in [false, true] {
        let rendered = changed_while_open(&class, &drift, wal_dirty).to_string();
        assert!(
            !rendered.chars().any(relate_core::is_unsafe_output_char),
            "raw control/format character leaked into error text: {rendered:?}"
        );
        assert!(rendered.contains("Person/normal_file.md"), "{rendered}");
        assert!(rendered.contains("Person/safe.md"), "{rendered}");
        assert!(
            rendered.contains("Person/malicious\\u{1b}[31mfile.md"),
            "{rendered}"
        );
        assert!(
            rendered.contains("Person/evil.md\\nInjectedLogEntry: ALERT"),
            "{rendered}"
        );
        assert!(rendered.contains("Person/tab\\tand_cr\\r.md"), "{rendered}");
        assert!(
            rendered.contains("Person/bell\\u{7}_nul\\u{0}_bidi\\u{202e}.md"),
            "{rendered}"
        );
    }
}
