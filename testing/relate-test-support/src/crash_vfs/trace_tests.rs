//! Enumeration over hand-built traces: crash points and the persistence
//! choices a stated bound admits.

use super::fixtures::*;
use std::num::NonZeroUsize;

use super::*;

#[test]
fn an_unsynced_rename_is_enumerated_both_applied_and_not_applied() {
    let mut trace = cross_dir_rename(); // the rename is event 6
    trace.push(dirsync("a")); // the target is still unsynced
    let power_loss = image(&trace, Persistence::PowerLoss, &NO);
    assert_eq!(power_loss.paths(), vec!["a/tmp"], "not applied");
    for dir_order in [
        DirOrderBound::RenamesOnly,
        DirOrderBound::Subsets {
            max: NonZeroUsize::new(2).expect("a subset bound is at least 1"),
        },
    ] {
        let bound = PersistenceBound {
            dir_order,
            ..PersistenceBound::default()
        };
        let choices = persistence_choices(&trace, trace.len(), &bound, &NO).unwrap();
        let applied = Persistence::DirOrder { keep: vec![6] };
        assert!(choices.contains(&applied), "{dir_order:?}: {choices:?}");
        assert_eq!(image(&trace, applied, &NO).paths(), vec!["b/final"]);
    }
}

#[test]
fn marks_change_nothing_and_are_not_crash_points() {
    let trace = vec![
        VfsEvent::Mark(Annotation::new("begin", &[1])),
        create("f"),
        VfsEvent::Mark(Annotation::new("end", &[1, 2])),
        write("f", 0, "x"),
    ];
    assert_eq!(crash_points(&trace).collect::<Vec<_>>(), vec![0, 2, 4]);
    assert_eq!(crash_points(&[]).collect::<Vec<_>>(), vec![0]);
    assert_eq!(
        image(&trace, Persistence::Kill, &NO).file("f"),
        Some(&b"x"[..])
    );
}

#[test]
fn choices_enumerate_the_stated_bound_in_a_fixed_order() {
    let mut trace = settled("f", "");
    trace.push(write("f", 0, "12345678")); // index 4: tears at 1, 4, 7
    let bound = PersistenceBound::default();
    let choices = persistence_choices(&trace, trace.len(), &bound, &NO).unwrap();
    assert_eq!(
        choices,
        vec![
            Persistence::Kill,
            Persistence::PowerLoss,
            Persistence::Torn { write: 4, at: 1 },
            Persistence::Torn { write: 4, at: 4 },
            Persistence::Torn { write: 4, at: 7 },
        ]
    );
    let zero = PersistenceBound {
        zero_fill: true,
        ..bound
    };
    let with_zero = persistence_choices(&trace, trace.len(), &zero, &NO).unwrap();
    assert_eq!(
        with_zero.last(),
        Some(&Persistence::ZeroFill { path: "f".into() })
    );
    let none = PersistenceBound {
        torn: false,
        dir_order: DirOrderBound::RenamesOnly,
        zero_fill: false,
    };
    let bare = persistence_choices(&trace, trace.len(), &none, &NO).unwrap();
    assert_eq!(bare, vec![Persistence::Kill, Persistence::PowerLoss]);
}

#[test]
fn tear_offsets_of_short_writes_collapse_and_never_equal_the_whole_write() {
    let mut trace = settled("f", "");
    trace.push(write("f", 0, "ab")); // 4: only offset 1
    trace.push(write("f", 2, "c")); // 5: none
    let choices =
        persistence_choices(&trace, trace.len(), &PersistenceBound::default(), &NO).unwrap();
    assert_eq!(choices.len(), 3);
    assert_eq!(choices[2], Persistence::Torn { write: 4, at: 1 });
}

#[test]
fn dir_order_subsets_are_all_combinations_up_to_the_bound() {
    let trace = vec![create("a"), create("b"), create("c")];
    let subsets = |max: usize| {
        let max = NonZeroUsize::new(max).expect("a subset bound is at least 1");
        persistence_choices(&trace, 3, &dir_subsets(max), &NO)
            .unwrap()
            .into_iter()
            .filter_map(|c| match c {
                Persistence::DirOrder { keep } => Some(keep),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(subsets(1), vec![vec![0], vec![1], vec![2]]);
    assert_eq!(
        subsets(2),
        vec![
            vec![0],
            vec![1],
            vec![2],
            vec![0, 1],
            vec![0, 2],
            vec![1, 2]
        ]
    );
    assert_eq!(subsets(9).len(), 7, "capped at the pending count");
}

#[test]
fn a_torn_write_of_a_file_the_power_loss_image_lacks_is_not_offered() {
    let trace = vec![create("f"), write("f", 0, "12345678")];
    let bound = PersistenceBound {
        dir_order: DirOrderBound::RenamesOnly,
        ..PersistenceBound::default()
    };
    let choices = persistence_choices(&trace, 2, &bound, &NO).unwrap();
    assert_eq!(choices, vec![Persistence::Kill, Persistence::PowerLoss]);
}

#[test]
fn every_offered_choice_builds_an_image() {
    let mut trace = settled("seg", "head");
    trace.extend([
        write("seg", 4, "tail-bytes"),
        create("tmp"),
        write("tmp", 0, "manifest"),
        sync("tmp"),
        rename("tmp", "manifest"),
        remove("seg"),
        dirsync(""),
    ]);
    let bound = PersistenceBound {
        zero_fill: true,
        ..PersistenceBound::default()
    };
    for policy in [YES, NO] {
        for at in crash_points(&trace) {
            for choice in persistence_choices(&trace, at, &bound, &policy).unwrap() {
                crash_image(&trace, at, &choice, &policy)
                    .unwrap_or_else(|e| panic!("{choice:?} at {at}: {e}"));
            }
        }
    }
}
