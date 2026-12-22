use std::collections::BTreeSet;

use super::spy::SpyVault;
use crate::codec::sidecar::*;

#[test]
fn apply_journaled_delta_stages_on_demand_and_preserves_commit_point_sync_all() {
    let fx = SpyVault::three_persons();
    let class = fx.class();
    let census = stat_first_census(&fx.target, &class).unwrap();
    let mut preimage_paths: BTreeSet<String> =
        census.paths.iter().map(|p| p.path.clone()).collect();
    preimage_paths.extend(census.views.iter().cloned());

    let existing_index = crate::vfs::read_to_vec(&*fx.spy, "index.md").unwrap();
    let mut manifest = census.previous.unwrap();
    let ada_new = b"---\ntype: Person\nname: Ada-updated\n---\n".to_vec();
    let mary_new = b"---\ntype: Person\nname: Mary\n---\n".to_vec();
    manifest.files.remove("Person/Lin.md");
    manifest
        .files
        .insert("Person/Ada.md".to_string(), FileStat::of(&ada_new));
    manifest
        .files
        .insert("Person/Mary.md".to_string(), FileStat::of(&mary_new));

    let intents = vec![
        DeltaIntent::Write("Person/Ada.md", ada_new.as_slice()),
        DeltaIntent::Write("Person/Mary.md", mary_new.as_slice()),
        DeltaIntent::Write("index.md", existing_index.as_slice()),
        DeltaIntent::Delete("Person/Lin.md"),
    ];
    fx.spy.take();

    let published = apply_journaled_delta(
        &fx.target,
        &class,
        &fx.graph,
        ApplyDelta {
            preimage_paths: &preimage_paths,
            intents: &intents,
        },
        manifest,
    )
    .unwrap();
    let log = fx.spy.take();

    assert!(
        !log.read_opens.iter().any(|p| p == "Person/Grace.md"),
        "untouched file must not be read: {:?}",
        log.read_opens
    );
    assert!(
        !log.read_opens.iter().any(|p| p == "Person/Mary.md"),
        "brand-new file must not be read: {:?}",
        log.read_opens
    );
    assert!(
        !log.renames
            .iter()
            .any(|(_, to)| to == "index.md" || to == &format!("{JOURNAL_STAGED}/index.md")),
        "unchanged view must skip both staging and writing: {:?}",
        log.renames
    );
    assert!(
        log.renames
            .iter()
            .any(|(_, to)| to == &format!("{JOURNAL_STAGED}/Person/Ada.md")),
        "modified file staged: {:?}",
        log.renames
    );
    assert!(
        log.renames
            .iter()
            .any(|(_, to)| to == &format!("{JOURNAL_STAGED}/Person/Lin.md")),
        "deleted file staged: {:?}",
        log.renames
    );
    assert_eq!(log.remove_batches, vec![vec!["Person/Lin.md".to_string()]]);
    assert!(
        log.sync_alls.iter().any(|p| p.starts_with(JOURNAL_INTENT)),
        "JOURNAL_INTENT must use sync_all: {:?}",
        log.sync_alls
    );
    assert!(
        log.sync_alls.iter().any(|p| p.starts_with(MANIFEST)),
        "MANIFEST must use sync_all: {:?}",
        log.sync_alls
    );
    assert!(
        !log.sync_alls
            .iter()
            .any(|p| p.starts_with("Person/") || p.starts_with(JOURNAL_STAGED)),
        "bulk files must use durability_barrier, not sync_all: {:?}",
        log.sync_alls
    );
    assert!(
        log.barriers.iter().any(|p| p.starts_with("Person/Ada.md")),
        "applied files must use durability_barrier: {:?}",
        log.barriers
    );
    assert_eq!(
        log.metadata,
        vec!["Person/Ada.md".to_string(), "Person/Mary.md".to_string()],
        "only written guarded files should be re-statted"
    );
    assert!(published.files["Person/Ada.md"].mtime.is_some());
    assert!(published.files["Person/Mary.md"].mtime.is_some());
    assert!(published.files["Person/Grace.md"].mtime.is_some());
    assert_eq!(
        crate::vfs::read_to_vec(&*fx.spy, "Person/Ada.md").unwrap(),
        ada_new
    );
    assert_eq!(
        crate::vfs::read_to_vec(&*fx.spy, "Person/Mary.md").unwrap(),
        mary_new
    );
    assert!(!fx.spy.inner.exists("Person/Lin.md").unwrap());
}

#[test]
fn apply_journaled_delta_skips_staging_unchanged_views() {
    let fx = SpyVault::three_persons();
    let class = fx.class();
    let census = stat_first_census(&fx.target, &class).unwrap();
    let mut preimage_paths: BTreeSet<String> =
        census.paths.iter().map(|p| p.path.clone()).collect();
    preimage_paths.extend(census.views.iter().cloned());
    let mut view_bytes = Vec::new();
    for view in &census.views {
        view_bytes.push((
            view.as_str(),
            crate::vfs::read_to_vec(&*fx.spy, view).unwrap(),
        ));
    }
    let ada_new = b"---\ntype: Person\nname: Ada-v2\n---\n".to_vec();
    let mut intents: Vec<DeltaIntent<'_>> = view_bytes
        .iter()
        .map(|(view, bytes)| DeltaIntent::Write(view, bytes.as_slice()))
        .collect();
    intents.push(DeltaIntent::Write("Person/Ada.md", ada_new.as_slice()));
    let mut manifest = census.previous.unwrap();
    manifest
        .files
        .insert("Person/Ada.md".to_string(), FileStat::of(&ada_new));
    fx.spy.take();

    apply_journaled_delta(
        &fx.target,
        &class,
        &fx.graph,
        ApplyDelta {
            preimage_paths: &preimage_paths,
            intents: &intents,
        },
        manifest,
    )
    .unwrap();
    let log = fx.spy.take();
    for view in ["index.md", "Person/index.md", "log.md"] {
        assert!(
            !log.renames
                .iter()
                .any(|(_, to)| to == &format!("{JOURNAL_STAGED}/{view}")),
            "unchanged view {view} must not be staged: {:?}",
            log.renames
        );
    }
    assert!(
        log.renames
            .iter()
            .any(|(_, to)| to == &format!("{JOURNAL_STAGED}/Person/Ada.md")),
        "modified file must be staged: {:?}",
        log.renames
    );
    assert!(log.sync_alls.iter().any(|p| p.starts_with(JOURNAL_INTENT)));
    assert!(log.sync_alls.iter().any(|p| p.starts_with(MANIFEST)));
    assert!(!log
        .sync_alls
        .iter()
        .any(|p| p.starts_with("Person/") || p.starts_with(JOURNAL_STAGED)));
}

#[test]
fn apply_journaled_delta_refuses_delete_outside_preimage_and_duplicate_intents() {
    let fx = SpyVault::three_persons();
    let class = fx.class();
    let census = stat_first_census(&fx.target, &class).unwrap();
    let mut preimage_paths: BTreeSet<String> =
        census.paths.iter().map(|p| p.path.clone()).collect();
    preimage_paths.extend(census.views.iter().cloned());
    let manifest = census.previous.unwrap();
    fx.spy.take();

    let missing_delete = [DeltaIntent::Delete("Person/Missing.md")];
    let err = apply_journaled_delta(
        &fx.target,
        &class,
        &fx.graph,
        ApplyDelta {
            preimage_paths: &preimage_paths,
            intents: &missing_delete,
        },
        manifest.clone(),
    )
    .expect_err("delete outside preimage_paths must refuse");
    assert!(
        err.to_string().contains("not in the checkpoint pre-image"),
        "{err}"
    );
    let log = fx.spy.take();
    assert!(log.renames.is_empty());
    assert!(log.remove_batches.is_empty());

    let duplicate = [
        DeltaIntent::Write("Person/Ada.md", b"---\nname: Ada\n---\n"),
        DeltaIntent::Delete("Person/Ada.md"),
    ];
    let err = apply_journaled_delta(
        &fx.target,
        &class,
        &fx.graph,
        ApplyDelta {
            preimage_paths: &preimage_paths,
            intents: &duplicate,
        },
        manifest,
    )
    .expect_err("duplicate intent path must refuse");
    assert!(err.to_string().contains("more than once"), "{err}");
    let log = fx.spy.take();
    assert!(log.renames.is_empty());
    assert!(log.remove_batches.is_empty());
}
