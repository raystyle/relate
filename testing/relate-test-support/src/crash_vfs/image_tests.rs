//! Crash-image construction over hand-built traces: what survives, what is
//! dropped, and the shape of a torn write, per crash kind.

use super::fixtures::*;
use super::*;

#[test]
fn kill_keeps_everything_power_loss_keeps_only_synced() {
    let mut trace = settled("seg", "head");
    trace.push(write("seg", 4, "tail"));
    trace.push(create("new"));
    trace.push(write("new", 0, "x"));
    let kill = image(&trace, Persistence::Kill, &YES);
    assert_eq!(kill.file("seg"), Some(&b"headtail"[..]));
    assert_eq!(kill.file("new"), Some(&b"x"[..]));
    let loss = image(&trace, Persistence::PowerLoss, &YES);
    assert_eq!(loss.file("seg"), Some(&b"head"[..]));
    assert_eq!(loss.file("new"), None, "an unsynced new entry is lost");
}

#[test]
fn a_sync_makes_only_what_came_before_it_durable() {
    let trace = vec![
        create("f"),
        write("f", 0, "AA"),
        sync("f"),
        write("f", 2, "BB"),
        dirsync(""),
    ];
    assert_eq!(
        image(&trace, Persistence::PowerLoss, &NO).file("f"),
        Some(&b"AA"[..])
    );
    assert_eq!(
        image(&trace, Persistence::Kill, &NO).file("f"),
        Some(&b"AABB"[..])
    );
}

#[test]
fn a_barrier_syncs_like_a_file_sync() {
    let trace = vec![create("f"), write("f", 0, "AA"), barrier("f"), dirsync("")];
    assert_eq!(
        image(&trace, Persistence::PowerLoss, &NO).file("f"),
        Some(&b"AA"[..])
    );
}

#[test]
fn fsync_persists_new_entry_decides_whether_a_file_sync_makes_the_entry_durable() {
    let trace = vec![create("f"), write("f", 0, "AA"), sync("f")];
    let lenient = image(&trace, Persistence::PowerLoss, &YES);
    assert_eq!(lenient.file("f"), Some(&b"AA"[..]));
    let strict = image(&trace, Persistence::PowerLoss, &NO);
    assert!(
        strict.paths().is_empty(),
        "strict POSIX needs the directory sync"
    );
    let mut synced = trace.clone();
    synced.push(dirsync(""));
    assert_eq!(
        image(&synced, Persistence::PowerLoss, &NO).file("f"),
        Some(&b"AA"[..])
    );
}

#[test]
fn a_directory_sync_covers_only_its_own_directory() {
    let trace = vec![
        create("a/f"),
        write("a/f", 0, "1"),
        sync("a/f"),
        create("b/g"),
        write("b/g", 0, "2"),
        sync("b/g"),
        dirsync("a"),
    ];
    let loss = image(&trace, Persistence::PowerLoss, &NO);
    assert_eq!(loss.paths(), vec!["a/f"]);
}

#[test]
fn a_cross_directory_rename_needs_both_parents_synced() {
    let base = cross_dir_rename();
    let loss = |extra: &[&str]| {
        let mut trace = base.clone();
        trace.extend(extra.iter().map(|dir| dirsync(dir)));
        image(&trace, Persistence::PowerLoss, &NO).paths().join(",")
    };
    assert_eq!(loss(&[]), "a/tmp", "unsynced");
    assert_eq!(loss(&["a"]), "a/tmp", "only the source synced");
    assert_eq!(loss(&["b"]), "a/tmp", "only the target synced");
    assert_eq!(loss(&["a", "b"]), "b/final", "both synced");
    assert_eq!(loss(&["b", "a"]), "b/final", "either order");
}

#[test]
fn a_cross_directory_sync_before_the_rename_does_not_count() {
    let mut trace = settled("a/tmp", "v");
    trace.extend([rename("a/tmp", "b/final"), dirsync("b")]);
    // Crediting the pre-rename sync of `a` would make this `b/final`.
    let loss = image(&trace, Persistence::PowerLoss, &NO);
    assert_eq!(loss.paths(), vec!["a/tmp"]);
}

#[test]
fn a_same_directory_rename_is_durable_once_that_directory_is_synced() {
    let mut trace = settled("a/tmp", "v");
    trace.push(rename("a/tmp", "a/final"));
    assert_eq!(
        image(&trace, Persistence::PowerLoss, &NO).paths(),
        vec!["a/tmp"]
    );
    trace.push(dirsync("a"));
    let loss = image(&trace, Persistence::PowerLoss, &NO);
    assert_eq!(loss.paths(), vec!["a/final"]);
}

#[test]
fn the_optimistic_profile_persists_a_cross_directory_rename_on_either_parent() {
    let policy = CrashPolicy::journaling_optimistic();
    assert_eq!(policy.rename_durability, RenameDurability::EitherParent);
    let base = cross_dir_rename();
    let before = image(&base, Persistence::PowerLoss, &policy);
    assert_eq!(before.paths(), vec!["a/tmp"]);
    for dir in ["a", "b"] {
        let mut trace = base.clone();
        trace.push(dirsync(dir));
        let after = image(&trace, Persistence::PowerLoss, &policy);
        assert_eq!(after.paths(), vec!["b/final"], "synced {dir}");
        assert_eq!(after.file("b/final"), Some(&b"v"[..]));
    }
}

#[test]
fn the_default_policy_is_pessimistic() {
    assert_eq!(CrashPolicy::default(), NO);
    assert_eq!(NO.rename_durability, RenameDurability::BothParents);
}

#[test]
fn a_rename_over_an_existing_entry_is_all_or_nothing_per_directory_sync() {
    let mut trace = settled("seg", "old");
    trace.extend([
        create("tmp"),
        write("tmp", 0, "new"),
        sync("tmp"),
        dirsync(""),
    ]);
    trace.push(rename("tmp", "seg"));
    assert_eq!(
        image(&trace, Persistence::PowerLoss, &NO).file("seg"),
        Some(&b"old"[..])
    );
    assert_eq!(
        image(&trace, Persistence::Kill, &NO).file("seg"),
        Some(&b"new"[..])
    );
    trace.push(dirsync(""));
    let after = image(&trace, Persistence::PowerLoss, &NO);
    assert_eq!(after.file("seg"), Some(&b"new"[..]));
    assert_eq!(after.file("tmp"), None);
}

#[test]
fn an_unsynced_remove_is_lost_a_synced_one_is_not() {
    let mut trace = settled("f", "x");
    trace.push(remove("f"));
    assert!(image(&trace, Persistence::Kill, &NO).paths().is_empty());
    assert_eq!(
        image(&trace, Persistence::PowerLoss, &NO).paths(),
        vec!["f"]
    );
    trace.push(dirsync(""));
    assert!(image(&trace, Persistence::PowerLoss, &NO)
        .paths()
        .is_empty());
}

#[test]
fn remove_tree_drops_the_entry_and_everything_beneath_it() {
    let mut trace = settled("d/a", "1");
    trace.extend(settled("d/sub/b", "2"));
    trace.extend(settled("dx", "3"));
    trace.push(remove_tree("d"));
    assert_eq!(image(&trace, Persistence::Kill, &NO).paths(), vec!["dx"]);
    assert_eq!(
        image(&trace, Persistence::PowerLoss, &NO).paths(),
        vec!["d/a", "d/sub/b", "dx"]
    );
    trace.push(dirsync(""));
    assert_eq!(
        image(&trace, Persistence::PowerLoss, &NO).paths(),
        vec!["dx"]
    );
}

#[test]
fn an_unsynced_resize_is_lost_on_power_loss() {
    let mut trace = settled("f", "abcdef");
    trace.push(set_len("f", 2));
    assert_eq!(
        image(&trace, Persistence::Kill, &NO).file("f"),
        Some(&b"ab"[..])
    );
    assert_eq!(
        image(&trace, Persistence::PowerLoss, &NO).file("f"),
        Some(&b"abcdef"[..])
    );
}

#[test]
fn a_write_past_the_end_pads_with_zeros() {
    let trace = vec![create("f"), write("f", 3, "z")];
    assert_eq!(
        image(&trace, Persistence::Kill, &NO).file("f"),
        Some(&b"\0\0\0z"[..])
    );
}

#[test]
fn torn_keeps_the_prefix_of_one_write_and_earlier_unsynced_writes_whole() {
    let mut trace = settled("f", "");
    trace.push(write("f", 0, "1111")); // index 4
    trace.push(write("f", 4, "2222")); // index 5
    trace.push(write("f", 8, "3333")); // index 6, after the torn one: lost
    let torn = |write, at| image(&trace, Persistence::Torn { write, at }, &NO);
    assert_eq!(torn(5, 2).file("f"), Some(&b"111122"[..]));
    assert_eq!(torn(5, 1).file("f"), Some(&b"11112"[..]));
    assert_eq!(
        torn(4, 3).file("f"),
        Some(&b"111"[..]),
        "later writes are lost"
    );
    assert_eq!(torn(6, 3).file("f"), Some(&b"11112222333"[..]));
    // No other file is affected, and a torn write is not an extra sync.
    let mut other = trace.clone();
    other.extend(settled("g", "keep"));
    let img = image(&other, Persistence::Torn { write: 5, at: 2 }, &NO);
    assert_eq!(img.file("g"), Some(&b"keep"[..]));
}

#[test]
fn torn_rejects_a_choice_that_is_not_a_proper_tear_of_a_pending_write() {
    let mut trace = settled("f", "abc");
    trace.push(write("f", 3, "wxyz")); // 4
    trace.push(set_len("f", 1)); // 5
    let at = trace.len();
    let bad = |write, at_| crash_image(&trace, at, &Persistence::Torn { write, at: at_ }, &NO);
    assert_eq!(
        bad(4, 4),
        Err(ImageError::BadTorn { write: 4, at: 4 }),
        "a whole write is no tear"
    );
    assert_eq!(
        bad(5, 0),
        Err(ImageError::BadTorn { write: 5, at: 0 }),
        "not a write"
    );
    assert_eq!(
        bad(2, 1),
        Err(ImageError::BadTorn { write: 2, at: 1 }),
        "already synced"
    );
    assert!(
        bad(4, 0).is_ok(),
        "a zero-byte tear drops the write but keeps earlier ones"
    );
}

#[test]
fn dir_order_keeps_a_chosen_subset_of_pending_entry_operations() {
    let mut trace = settled("a", "A");
    trace.extend(settled("tmp", "T"));
    trace.push(rename("tmp", "b")); // 8
    trace.push(remove("a")); // 9
    let img = |keep| image(&trace, Persistence::DirOrder { keep }, &NO);
    assert_eq!(
        img(vec![]).paths(),
        vec!["a", "tmp"],
        "the empty subset is power loss"
    );
    assert_eq!(img(vec![8]).paths(), vec!["a", "b"]);
    assert_eq!(img(vec![9]).paths(), vec!["tmp"]);
    assert_eq!(img(vec![8, 9]).paths(), vec!["b"]);
    assert_eq!(img(vec![9, 8]).paths(), vec!["b"], "applied in trace order");
    assert_eq!(
        img(vec![8]).file("b"),
        Some(&b"T"[..]),
        "the inode keeps its synced bytes"
    );
}

#[test]
fn dir_order_can_keep_a_rename_while_losing_the_create_it_depends_on() {
    let trace = vec![
        create("tmp"), // 0
        write("tmp", 0, "T"),
        rename("tmp", "b"), // 2
    ];
    let img = image(&trace, Persistence::DirOrder { keep: vec![2] }, &NO);
    assert_eq!(img.paths(), vec!["b"]);
    assert_eq!(
        img.file("b"),
        Some(&b""[..]),
        "the entry without its unsynced bytes"
    );
}

#[test]
fn dir_order_rejects_an_event_that_is_not_pending() {
    let trace = settled("f", "x");
    for keep in [0usize, 1, 99] {
        let err = crash_image(
            &trace,
            trace.len(),
            &Persistence::DirOrder { keep: vec![keep] },
            &NO,
        );
        assert_eq!(err, Err(ImageError::BadKeep { index: keep }));
    }
}

#[test]
fn zero_fill_keeps_the_length_and_zeroes_the_unsynced_bytes() {
    let mut trace = settled("f", "ab");
    trace.push(write("f", 2, "cdef"));
    let img = image(&trace, Persistence::ZeroFill { path: "f".into() }, &NO);
    assert_eq!(img.file("f"), Some(&b"ab\0\0\0\0"[..]));
    let missing = crash_image(
        &trace,
        trace.len(),
        &Persistence::ZeroFill {
            path: "nope".into(),
        },
        &NO,
    );
    assert_eq!(
        missing,
        Err(ImageError::BadZeroFill {
            path: "nope".into()
        })
    );
}

#[test]
fn a_prefix_image_sees_only_the_prefix() {
    let trace = settled("f", "x");
    let at = |n| crash_image(&trace, n, &Persistence::Kill, &NO).unwrap();
    assert!(at(0).paths().is_empty());
    assert_eq!(at(1).file("f"), Some(&b""[..]));
    assert_eq!(at(2).file("f"), Some(&b"x"[..]));
}

#[test]
fn a_trace_that_does_not_hold_together_fails_closed() {
    let past = crash_image(&[], 1, &Persistence::Kill, &NO);
    assert_eq!(past, Err(ImageError::BeyondTrace { at: 1, len: 0 }));
    let ghost = [write("ghost", 0, "x")];
    assert!(matches!(
        crash_image(&ghost, 1, &Persistence::Kill, &NO),
        Err(ImageError::MissingFile { index: 0, .. })
    ));
    let dir_rename = [rename("d", "e")];
    assert!(matches!(
        crash_image(&dir_rename, 1, &Persistence::Kill, &NO),
        Err(ImageError::UnmodelledRename { index: 0, .. })
    ));
}

#[test]
fn a_durable_rename_supersedes_the_create_it_followed() {
    // The create's parent is never synced; the target's sync alone makes the
    // rename durable under the journaling profile. A later sync of the
    // source must not bring the pre-rename name back beside the new one.
    let policy = CrashPolicy::journaling_optimistic();
    let trace = vec![
        create("a/tmp"),
        write("a/tmp", 0, "v"),
        sync("a/tmp"),
        rename("a/tmp", "b/final"),
        dirsync("b"),
        dirsync("a"),
    ];
    let loss = image(&trace, Persistence::PowerLoss, &policy);
    assert_eq!(loss.paths(), vec!["b/final"]);
}

#[test]
fn a_durable_remove_is_not_undone_by_a_later_sync_of_the_earlier_rename() {
    let mut trace = vec![create("a/x"), write("a/x", 0, "1"), sync("a/x")];
    trace.extend([
        rename("a/x", "b/y"),
        remove("b/y"),
        dirsync("b"),
        dirsync("a"),
    ]);
    assert!(image(&trace, Persistence::PowerLoss, &NO)
        .paths()
        .is_empty());
}

#[test]
fn a_remove_of_a_missing_file_fails_closed() {
    let trace = [remove("ghost")];
    assert!(matches!(
        crash_image(&trace, 1, &Persistence::Kill, &NO),
        Err(ImageError::MissingFile { index: 0, .. })
    ));
}

#[test]
fn an_offset_that_does_not_fit_in_memory_fails_closed() {
    let trace = [create("f"), write("f", u64::MAX, "x")];
    assert_eq!(
        crash_image(&trace, 2, &Persistence::Kill, &NO),
        Err(ImageError::OffsetOutOfRange { index: 1 })
    );
}

#[test]
fn zero_fill_refuses_a_file_whose_pending_operations_shrink_it() {
    let mut trace = settled("f", "abcdef");
    trace.push(set_len("f", 2));
    let refused = crash_image(
        &trace,
        trace.len(),
        &Persistence::ZeroFill { path: "f".into() },
        &NO,
    );
    assert_eq!(refused, Err(ImageError::BadZeroFill { path: "f".into() }));
}

#[test]
fn a_durable_remove_tree_supersedes_pending_entries_beneath_it() {
    // `d/new` is created and synced but its entry is still pending (its
    // directory `d` is never synced); the tree removal then becomes durable
    // through the root sync, and a later sync of `d` must not resurrect it.
    let mut trace = settled("keep", "k");
    trace.extend([create("d/new"), write("d/new", 0, "n"), sync("d/new")]);
    trace.push(remove_tree("d"));
    trace.extend([dirsync(""), dirsync("d")]);
    let loss = image(&trace, Persistence::PowerLoss, &NO);
    assert_eq!(loss.paths(), vec!["keep"]);
}

#[test]
fn a_rename_into_a_removed_tree_is_superseded_but_one_out_of_it_is_not() {
    let mut trace = settled("a/x", "1");
    trace.extend(settled("b/y", "2"));
    trace.push(rename("a/x", "b/z"));
    trace.push(remove_tree("b"));
    trace.extend([dirsync(""), dirsync("a"), dirsync("b")]);
    // The rename into the removed tree is superseded (it never lands in `b`),
    // so `a/x` stays where it was; `b/y` is gone.
    assert_eq!(
        image(&trace, Persistence::PowerLoss, &NO).paths(),
        vec!["a/x"]
    );
    let mut out = settled("b/y", "2");
    out.push(rename("b/y", "c"));
    out.push(remove_tree("b"));
    out.extend([dirsync(""), dirsync("b")]);
    assert_eq!(image(&out, Persistence::PowerLoss, &NO).paths(), vec!["c"]);
}

#[test]
fn a_path_with_empty_or_dot_segments_names_the_same_file_as_its_canonical_form() {
    let trace = vec![
        create("a//f"),
        write("./a/f", 0, "x"),
        sync("a/./f/"),
        dirsync("a/"),
        dirsync(""),
    ];
    let loss = image(&trace, Persistence::PowerLoss, &NO);
    assert_eq!(loss.paths(), vec!["a/f"]);
    assert_eq!(loss.file("a/f"), Some(&b"x"[..]));
}

#[test]
fn torn_refuses_a_write_whose_file_owns_no_durable_path() {
    let trace = vec![create("f"), write("f", 0, "abcd")];
    let refused = crash_image(&trace, 2, &Persistence::Torn { write: 1, at: 2 }, &NO);
    assert_eq!(refused, Err(ImageError::BadTorn { write: 1, at: 2 }));
}

#[test]
fn zero_fill_refuses_a_file_with_no_unsynced_tail() {
    let trace = settled("f", "abc");
    let refused = crash_image(
        &trace,
        trace.len(),
        &Persistence::ZeroFill { path: "f".into() },
        &NO,
    );
    assert_eq!(refused, Err(ImageError::BadZeroFill { path: "f".into() }));
}

#[test]
fn a_late_durable_rename_does_not_overwrite_a_newer_entry_at_its_target() {
    let mut trace = settled("x/p", "old");
    trace.extend(settled("y/q", "new"));
    trace.push(rename("x/p", "a")); // awaits `x` and the root
    trace.push(rename("y/q", "a")); // replaces it; awaits `y` and the root
    trace.extend([dirsync(""), dirsync("y"), dirsync("x")]);
    let loss = image(&trace, Persistence::PowerLoss, &NO);
    assert_eq!(loss.file("a"), Some(&b"new"[..]));
    assert_eq!(loss.paths(), vec!["a"]);
}

#[test]
fn creating_a_path_the_namespace_holds_is_refused() {
    let trace = vec![create("f"), create("f")];
    let refused = crash_image(&trace, 2, &Persistence::Kill, &NO);
    assert_eq!(
        refused,
        Err(ImageError::AlreadyExists {
            index: 1,
            path: "f".into()
        })
    );
}
