use kla::{Disabled, Explore, Fair, Machine, Property};

use super::{should_promote, BfsStorage, DensePair, BFS_DENSE_MAX_SPAN, SMALL_DENSE_SPAN};

#[test]
fn disallowed_dense_leaves_sparse_storage_unchanged() {
    let mut storage = BfsStorage::default();
    assert!(storage.select_dense(64, false).is_none());
    assert!(matches!(storage, BfsStorage::Sparse { total_visited: 0 }));
}

#[test]
fn kla_bfs_storage_safety_reachability_and_liveness() {
    const SMALL_SPAN: usize = 64;
    const LARGE_SPAN: usize = SMALL_DENSE_SPAN + 4096;
    const VISIT_STEP: usize = 1024;

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    enum StorageTag {
        Sparse {
            visited: usize,
        },
        Dense {
            cap: usize,
            reused: bool,
            bypassed: bool,
        },
        DenseRefused,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    enum Event {
        Visit,
        PrepareSmallGrant,
        PrepareSmallDeny,
        PrepareLargeGrant,
        PrepareOverflowSpan,
    }

    impl Event {
        const ALL: [Self; 5] = [
            Self::Visit,
            Self::PrepareSmallGrant,
            Self::PrepareSmallDeny,
            Self::PrepareLargeGrant,
            Self::PrepareOverflowSpan,
        ];
    }

    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    struct StorageModel {
        tag: StorageTag,
    }

    impl StorageModel {
        fn materialize(&self) -> BfsStorage {
            match self.tag {
                StorageTag::Sparse { visited } => BfsStorage::Sparse {
                    total_visited: visited,
                },
                StorageTag::Dense { cap, .. } => BfsStorage::Dense(
                    DensePair::try_new(cap).expect("model dense cap fits default pool"),
                ),
                StorageTag::DenseRefused => BfsStorage::DenseRefused,
            }
        }
    }

    impl Machine for StorageModel {
        type Event = Event;
        type Output = bool;

        fn step(&mut self, event: Event, out: &mut Vec<bool>) -> std::result::Result<(), Disabled> {
            let mut storage = self.materialize();
            let (used_dense, next_tag) = match (self.tag, event) {
                (StorageTag::Sparse { visited }, Event::Visit)
                    if !should_promote(LARGE_SPAN, visited) =>
                {
                    storage.record_visited(VISIT_STEP);
                    (
                        false,
                        StorageTag::Sparse {
                            visited: visited.saturating_add(VISIT_STEP),
                        },
                    )
                }
                (
                    tag @ (StorageTag::Sparse { .. } | StorageTag::Dense { reused: false, .. }),
                    Event::PrepareSmallGrant | Event::PrepareLargeGrant,
                ) => {
                    let (span, bypassed) = match (tag, event) {
                        (StorageTag::Sparse { .. }, Event::PrepareSmallGrant) => {
                            (SMALL_SPAN, false)
                        }
                        (StorageTag::Sparse { visited }, Event::PrepareLargeGrant)
                            if should_promote(LARGE_SPAN, visited) =>
                        {
                            (LARGE_SPAN, false)
                        }
                        (StorageTag::Dense { bypassed, .. }, Event::PrepareSmallGrant) => {
                            (SMALL_SPAN, bypassed)
                        }
                        _ => return Err(Disabled),
                    };
                    let Some(pair) = storage.select_dense_with(span, true, DensePair::try_new)
                    else {
                        return Err(Disabled);
                    };
                    (
                        true,
                        StorageTag::Dense {
                            cap: pair.len(),
                            reused: matches!(tag, StorageTag::Dense { .. }),
                            bypassed,
                        },
                    )
                }
                (StorageTag::Sparse { .. }, Event::PrepareSmallDeny) => {
                    let got = storage
                        .select_dense_with(SMALL_SPAN, true, |_| None)
                        .is_some();
                    assert!(matches!(storage, BfsStorage::DenseRefused));
                    (got, StorageTag::DenseRefused)
                }
                (
                    StorageTag::Dense {
                        cap,
                        reused,
                        bypassed: false,
                    },
                    Event::PrepareOverflowSpan,
                ) => {
                    let got = storage
                        .select_dense_with(cap + 1, true, DensePair::try_new)
                        .is_some();
                    (
                        got,
                        StorageTag::Dense {
                            cap,
                            reused,
                            bypassed: true,
                        },
                    )
                }
                _ => return Err(Disabled),
            };
            self.tag = next_tag;
            out.push(used_dense);
            Ok(())
        }

        fn invariant(&self) -> std::result::Result<(), &'static str> {
            match self.tag {
                StorageTag::Sparse { .. } | StorageTag::DenseRefused => Ok(()),
                StorageTag::Dense { cap, .. } if (1..=BFS_DENSE_MAX_SPAN).contains(&cap) => Ok(()),
                StorageTag::Dense { .. } => Err("DenseCapOutOfBounds"),
            }
        }
    }

    impl Explore for StorageModel {
        fn events(&self, out: &mut Vec<Event>) {
            out.extend(Event::ALL);
        }

        fn transition(
            &self,
            event: &Event,
            next: &Self,
            out: &[bool],
        ) -> std::result::Result<(), &'static str> {
            let &[used_dense] = out else {
                return Err("StepOutputShape");
            };
            match self.tag {
                StorageTag::Sparse { visited } => match (event, next.tag) {
                    (Event::Visit, StorageTag::Sparse { visited: next_v })
                        if !used_dense && next_v > visited =>
                    {
                        Ok(())
                    }
                    (Event::PrepareSmallGrant, StorageTag::Dense { cap, .. })
                        if used_dense && cap == SMALL_SPAN =>
                    {
                        Ok(())
                    }
                    (Event::PrepareLargeGrant, StorageTag::Dense { cap, .. })
                        if used_dense
                            && cap == LARGE_SPAN
                            && should_promote(LARGE_SPAN, visited) =>
                    {
                        Ok(())
                    }
                    (Event::PrepareSmallDeny, StorageTag::DenseRefused) if !used_dense => Ok(()),
                    _ => Err("InvalidSparseTransition"),
                },
                StorageTag::DenseRefused => {
                    if used_dense || next.tag != StorageTag::DenseRefused {
                        Err("RefusedNotAbsorbing")
                    } else {
                        Ok(())
                    }
                }
                StorageTag::Dense { cap, .. } => match next.tag {
                    StorageTag::Dense { cap: next_cap, .. } if next_cap == cap => {
                        if *event == Event::PrepareOverflowSpan && used_dense {
                            Err("OverflowSpanUsedDense")
                        } else {
                            Ok(())
                        }
                    }
                    _ => Err("DenseMutatedOrReverted"),
                },
            }
        }

        fn quiet(&self) -> std::result::Result<(), &'static str> {
            match self.tag {
                StorageTag::DenseRefused => Ok(()),
                StorageTag::Dense {
                    reused: true,
                    bypassed: true,
                    ..
                } => Ok(()),
                _ => Err("UnexpectedDeadlock"),
            }
        }
    }

    impl Fair for StorageModel {
        type Class = Event;

        fn fairness(&self, event: &Event) -> Option<Event> {
            Some(*event)
        }

        fn strong(_class: &Event) -> bool {
            false
        }
    }

    let init = StorageModel {
        tag: StorageTag::Sparse { visited: 0 },
    };

    let stats = kla::checker(init.clone()).exact().check().unwrap();
    assert!(stats.distinct >= 8);

    let can_reach = |pred: fn(&StorageModel) -> bool| {
        kla::checker(init.clone())
            .exact()
            .find(|m, _| pred(m))
            .unwrap()
            .is_some()
    };
    assert!(can_reach(|m| {
        matches!(
            m.tag,
            StorageTag::Dense {
                cap: SMALL_SPAN,
                reused: true,
                ..
            }
        )
    }));
    assert!(can_reach(|m| {
        matches!(
            m.tag,
            StorageTag::Dense {
                cap: LARGE_SPAN,
                bypassed: true,
                ..
            }
        )
    }));
    assert!(can_reach(|m| m.tag == StorageTag::DenseRefused));

    let properties = [
        Property::eventually("EventuallyLeavesSparse", |m: &StorageModel| {
            !matches!(m.tag, StorageTag::Sparse { .. })
        }),
        Property::steps_settle(
            "TerminalStorageNeverReverts",
            |a: &StorageModel, b: &StorageModel| {
                matches!(a.tag, StorageTag::Sparse { .. })
                    || matches!(
                        (a.tag, b.tag),
                        (StorageTag::DenseRefused, StorageTag::DenseRefused)
                            | (StorageTag::Dense { .. }, StorageTag::Dense { .. })
                    )
            },
        ),
    ];
    kla::checker(init).exact().live(&properties).unwrap();
}
