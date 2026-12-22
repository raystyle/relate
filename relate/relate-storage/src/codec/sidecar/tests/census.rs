use std::sync::Arc;

use super::spy::{SpyVault, SpyVfs};
use crate::codec::folder::FolderFiles;
use crate::codec::sidecar::*;

#[test]
fn walked_both_returns_paths_and_views_in_one_traversal() {
    let vfs = Arc::new(crate::MemoryVfs::new());
    for path in [
        "index.md",
        "Person/Ada.md",
        "Person/index.md",
        "inbox/Skip.md",
    ] {
        crate::atomic_write(&*vfs, path, b"---\n---\n").unwrap();
    }
    let spy = SpyVfs::new(vfs);
    let open = crate::codec::markdown::builtin(None);
    let class = FolderFiles::candidates(&open, &["inbox".to_string()]);
    let walk = VaultWalk::new(&*spy, &class);
    let (paths, views) = walk.walked_both().unwrap();
    let one_pass_lists = spy.take().list_dirs.len();
    assert_eq!(
        paths.iter().map(|p| p.path.as_str()).collect::<Vec<_>>(),
        ["Person/Ada.md"]
    );
    assert_eq!(views, ["Person/index.md", "index.md"]);
    let separate_paths = walk.paths().unwrap();
    let separate_views = walk.view_paths().unwrap();
    let two_pass_lists = spy.take().list_dirs.len();
    assert_eq!(
        separate_paths
            .iter()
            .map(|p| p.path.as_str())
            .collect::<Vec<_>>(),
        ["Person/Ada.md"]
    );
    assert_eq!(separate_views, views);
    assert_eq!(two_pass_lists, one_pass_lists * 2);
}

#[test]
fn stat_first_census_skips_reads_when_mtimes_match_and_reports_drift() {
    let fx = SpyVault::three_persons();
    let class = fx.class();

    let census = stat_first_census(&fx.target, &class).unwrap();
    let log = fx.spy.take();
    assert!(
        !log.read_opens.iter().any(|p| p.ends_with(".md")),
        "matching mtimes must not read .md files: {:?}",
        log.read_opens
    );
    assert_eq!(
        census
            .paths
            .iter()
            .map(|p| p.path.as_str())
            .collect::<Vec<_>>(),
        ["Person/Ada.md", "Person/Grace.md", "Person/Lin.md"]
    );
    assert_eq!(census.views, ["Person/index.md", "index.md", "log.md"]);

    std::fs::write(
        fx.dir.path().join("Person/Ada.md"),
        b"---\nname: Ada2\n---\n",
    )
    .unwrap();
    std::fs::remove_file(fx.dir.path().join("Person/Lin.md")).unwrap();
    std::fs::write(
        fx.dir.path().join("Person/Mary.md"),
        b"---\nname: Mary\n---\n",
    )
    .unwrap();
    let open = crate::codec::markdown::builtin(None);
    let candidates = FolderFiles::candidates(&open, &[]);
    let err = stat_first_census(&fx.target, &candidates)
        .err()
        .expect("drift must fail")
        .to_string();
    assert!(
        err.contains("the markdown vault changed on disk while the database was open"),
        "{err}"
    );
    assert!(err.contains("added: Person/Mary.md"), "{err}");
    assert!(err.contains("modified: Person/Ada.md"), "{err}");
    assert!(err.contains("deleted: Person/Lin.md"), "{err}");
}

#[test]
fn with_recorded_mtimes_stats_only_requested_guarded_paths() {
    let fx = SpyVault::three_persons();
    let mut manifest = read_manifest_core(&fx.target).unwrap().unwrap();
    let grace_mtime = manifest.files["Person/Grace.md"].mtime;
    manifest.files.get_mut("Person/Ada.md").unwrap().mtime = None;
    fx.spy.take();

    let updated = manifest
        .with_recorded_mtimes(&*fx.spy, ["Person/Ada.md", "index.md"])
        .unwrap();
    let log = fx.spy.take();
    assert_eq!(log.metadata, ["Person/Ada.md"]);
    assert!(updated.files["Person/Ada.md"].mtime.is_some());
    assert_eq!(updated.files["Person/Grace.md"].mtime, grace_mtime);
}
