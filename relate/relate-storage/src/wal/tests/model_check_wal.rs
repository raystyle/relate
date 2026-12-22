use std::sync::Arc;

use kla::{Disabled, Explore, Fair, Machine, Property};

use super::super::state::{WalState, WritableHealth};
use super::super::Wal;
use crate::MemoryVfs;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum WritableHealthModel {
    Active { synced: bool, seg_id: u8 },
    Poisoned,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct FollowCursor {
    seg: u8,
    lsn: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum WalStateModel {
    Writable {
        health: WritableHealthModel,
        lsn: u8,
        closed_segs: u8,
    },
    ReadOnly {
        follow_cursor: Option<FollowCursor>,
        lsn: u8,
        source_lsn: u8,
        source_has_segment: bool,
    },
    Released {
        lsn: u8,
    },
}

impl WalStateModel {
    fn poison(&mut self) {
        if let Self::Writable { health, .. } = self {
            *health = WritableHealthModel::Poisoned;
        }
    }
}

fn wal_state_tag(state: &WalState) -> &'static str {
    match state {
        WalState::Writable(w) => match w.health {
            WritableHealth::Active(_) => "writable_active",
            WritableHealth::Poisoned => "writable_poisoned",
        },
        WalState::ReadOnly(_) => "read_only",
        WalState::Released => "released",
    }
}

macro_rules! event_enum {
    ($name:ident { $($variant:ident),+ $(,)? }) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        enum $name {
            $($variant,)+
        }

        impl $name {
            const ALL: &'static [Self] = &[$(Self::$variant,)+];
        }
    };
}

event_enum!(WalEvent {
    AppendOk,
    AppendIoError,
    SyncOk,
    SyncIoError,
    RotateOk,
    RotateIoError,
    RecycleOk,
    RecycleIoError,
    WriterAppendsToSource,
    PollFollow,
    CommitFollowCursor,
    ReleaseSource,
    AttemptWriteOnNonWritable,
    ReadHistoryBelowLsn,
    ReadHistoryCaughtUp,
});

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WalEffect {
    WroteBytes,
    SyncedFile,
    RotatedSegment,
    RecycledSegment,
    RefusedWrite,
    RefusedReleasedHistory,
    CaughtUpIdle,
    FollowDelivered,
}

impl WalEffect {
    fn mutates_log(self) -> bool {
        match self {
            Self::WroteBytes | Self::SyncedFile | Self::RotatedSegment | Self::RecycledSegment => {
                true
            }
            Self::RefusedWrite
            | Self::RefusedReleasedHistory
            | Self::CaughtUpIdle
            | Self::FollowDelivered => false,
        }
    }
}

const MAX_LSN: u8 = 3;
const MAX_SEGS: u8 = 3;

impl Machine for WalStateModel {
    type Event = WalEvent;
    type Output = WalEffect;

    fn step(
        &mut self,
        event: Self::Event,
        out: &mut Vec<Self::Output>,
    ) -> std::result::Result<(), Disabled> {
        match (*self, event) {
            (
                Self::Writable {
                    health: WritableHealthModel::Active { seg_id, .. },
                    lsn,
                    closed_segs,
                },
                WalEvent::AppendOk,
            ) if lsn < MAX_LSN => {
                *self = Self::Writable {
                    health: WritableHealthModel::Active {
                        synced: false,
                        seg_id,
                    },
                    lsn: lsn + 1,
                    closed_segs,
                };
                out.push(WalEffect::WroteBytes);
                Ok(())
            }
            (
                Self::Writable {
                    health: WritableHealthModel::Active { .. },
                    ..
                },
                WalEvent::AppendIoError | WalEvent::SyncIoError,
            ) => {
                self.poison();
                Ok(())
            }
            (
                Self::Writable {
                    health: WritableHealthModel::Active { seg_id, .. },
                    lsn,
                    closed_segs,
                },
                WalEvent::SyncOk,
            ) => {
                *self = Self::Writable {
                    health: WritableHealthModel::Active {
                        synced: true,
                        seg_id,
                    },
                    lsn,
                    closed_segs,
                };
                out.push(WalEffect::SyncedFile);
                Ok(())
            }
            (
                Self::Writable {
                    health: WritableHealthModel::Active { seg_id, .. },
                    lsn,
                    closed_segs,
                },
                WalEvent::RotateOk,
            ) if lsn > 0 && seg_id < MAX_SEGS => {
                *self = Self::Writable {
                    health: WritableHealthModel::Active {
                        synced: false,
                        seg_id: seg_id + 1,
                    },
                    lsn,
                    closed_segs: closed_segs + 1,
                };
                out.push(WalEffect::RotatedSegment);
                Ok(())
            }
            (
                Self::Writable {
                    health: WritableHealthModel::Active { .. },
                    lsn,
                    ..
                },
                WalEvent::RotateIoError,
            ) if lsn > 0 => {
                self.poison();
                Ok(())
            }
            (
                Self::Writable {
                    health: WritableHealthModel::Active { synced, seg_id },
                    lsn,
                    closed_segs,
                },
                WalEvent::RecycleOk,
            ) if closed_segs > 0 => {
                *self = Self::Writable {
                    health: WritableHealthModel::Active { synced, seg_id },
                    lsn,
                    closed_segs: closed_segs - 1,
                };
                out.push(WalEffect::RecycledSegment);
                Ok(())
            }
            (
                Self::Writable {
                    health: WritableHealthModel::Active { .. },
                    closed_segs,
                    ..
                },
                WalEvent::RecycleIoError,
            ) if closed_segs > 0 => {
                self.poison();
                Ok(())
            }
            (
                Self::Writable {
                    health: WritableHealthModel::Poisoned,
                    ..
                }
                | Self::ReadOnly { .. }
                | Self::Released { .. },
                WalEvent::AttemptWriteOnNonWritable,
            ) => {
                out.push(WalEffect::RefusedWrite);
                Ok(())
            }
            (
                Self::ReadOnly {
                    follow_cursor,
                    lsn,
                    source_lsn,
                    ..
                },
                WalEvent::WriterAppendsToSource,
            ) if source_lsn < MAX_LSN => {
                *self = Self::ReadOnly {
                    follow_cursor,
                    lsn,
                    source_lsn: source_lsn + 1,
                    source_has_segment: true,
                };
                Ok(())
            }
            (
                Self::ReadOnly {
                    follow_cursor,
                    lsn,
                    source_lsn,
                    source_has_segment,
                },
                WalEvent::PollFollow,
            ) => {
                if !source_has_segment || source_lsn == lsn {
                    out.push(WalEffect::CaughtUpIdle);
                    if source_has_segment && follow_cursor.is_none() {
                        *self = Self::ReadOnly {
                            follow_cursor: Some(FollowCursor { seg: 1, lsn }),
                            lsn,
                            source_lsn,
                            source_has_segment,
                        };
                    }
                    Ok(())
                } else {
                    out.push(WalEffect::FollowDelivered);
                    Ok(())
                }
            }
            (
                Self::ReadOnly {
                    lsn,
                    source_lsn,
                    source_has_segment: true,
                    ..
                },
                WalEvent::CommitFollowCursor,
            ) if lsn < source_lsn => {
                let next_lsn = lsn + 1;
                *self = Self::ReadOnly {
                    follow_cursor: Some(FollowCursor {
                        seg: 1,
                        lsn: next_lsn,
                    }),
                    lsn: next_lsn,
                    source_lsn,
                    source_has_segment: true,
                };
                Ok(())
            }
            (Self::ReadOnly { lsn, .. }, WalEvent::ReleaseSource) => {
                *self = Self::Released { lsn };
                Ok(())
            }
            (Self::Released { .. }, WalEvent::PollFollow) => {
                out.push(WalEffect::CaughtUpIdle);
                Ok(())
            }
            (Self::Released { lsn }, WalEvent::ReadHistoryBelowLsn) if lsn > 0 => {
                out.push(WalEffect::RefusedReleasedHistory);
                Ok(())
            }
            (Self::Released { .. }, WalEvent::ReadHistoryCaughtUp) => {
                out.push(WalEffect::CaughtUpIdle);
                Ok(())
            }
            _ => Err(Disabled),
        }
    }

    fn invariant(&self) -> std::result::Result<(), &'static str> {
        match *self {
            Self::Writable {
                health: WritableHealthModel::Active { seg_id, .. },
                closed_segs,
                ..
            } => {
                if seg_id == 0 {
                    return Err("WritableZeroSegId");
                }
                if closed_segs >= seg_id {
                    return Err("ClosedExceedsActiveSegId");
                }
            }
            Self::Writable {
                health: WritableHealthModel::Poisoned,
                ..
            } => {}
            Self::ReadOnly {
                follow_cursor,
                lsn,
                source_lsn,
                source_has_segment,
            } => {
                if lsn > source_lsn {
                    return Err("FollowerAheadOfSource");
                }
                if let Some(cursor) = follow_cursor {
                    if cursor.seg == 0 {
                        return Err("DummyInertZeroSegId");
                    }
                    if !source_has_segment {
                        return Err("SegmentlessHasDummyHandle");
                    }
                    if cursor.lsn > lsn {
                        return Err("CursorAheadOfAppliedLsn");
                    }
                }
            }
            Self::Released { .. } => {}
        }
        Ok(())
    }
}

impl Explore for WalStateModel {
    fn events(&self, out: &mut Vec<Self::Event>) {
        out.extend_from_slice(WalEvent::ALL);
    }

    fn transition(
        &self,
        _event: &Self::Event,
        next: &Self,
        out: &[Self::Output],
    ) -> std::result::Result<(), &'static str> {
        if out.iter().any(|e| e.mutates_log())
            && !matches!(
                self,
                Self::Writable {
                    health: WritableHealthModel::Active { .. },
                    ..
                }
            )
        {
            return Err("MutationOutsideWritableActive");
        }
        if matches!(
            self,
            Self::Writable {
                health: WritableHealthModel::Poisoned,
                ..
            }
        ) && !matches!(
            next,
            Self::Writable {
                health: WritableHealthModel::Poisoned,
                ..
            }
        ) {
            return Err("PoisonedRecoveredWithoutReopen");
        }
        if matches!(self, Self::Released { .. }) && !matches!(next, Self::Released { .. }) {
            return Err("ReleasedUnreleased");
        }
        Ok(())
    }

    fn quiet(&self) -> std::result::Result<(), &'static str> {
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum WalFairClass {
    Sync,
    Recycle,
    CatchUp,
}

impl Fair for WalStateModel {
    type Class = WalFairClass;

    fn fairness(&self, event: &Self::Event) -> Option<Self::Class> {
        match event {
            WalEvent::SyncOk => Some(WalFairClass::Sync),
            WalEvent::RecycleOk => Some(WalFairClass::Recycle),
            WalEvent::CommitFollowCursor => Some(WalFairClass::CatchUp),
            _ => None,
        }
    }

    fn strong(class: &Self::Class) -> bool {
        matches!(class, WalFairClass::CatchUp)
    }
}

#[test]
fn wal_state_model_writable_safety_and_liveness() {
    let wal = Wal::memory();
    assert_eq!(wal_state_tag(&wal.state), "writable_active");

    let writable_init = WalStateModel::Writable {
        health: WritableHealthModel::Active {
            synced: true,
            seg_id: 1,
        },
        lsn: 0,
        closed_segs: 0,
    };
    let stats = kla::checker(writable_init).exact().check().unwrap();
    assert!(stats.distinct > 10);

    let poisoned_witness = kla::checker(writable_init)
        .exact()
        .find(|s, _| {
            matches!(
                s,
                WalStateModel::Writable {
                    health: WritableHealthModel::Poisoned,
                    lsn,
                    ..
                } if *lsn > 0
            )
        })
        .unwrap();
    assert!(poisoned_witness.is_some());

    let rotated_recycled = kla::checker(writable_init)
        .exact()
        .find(|s, _| {
            matches!(
                s,
                WalStateModel::Writable {
                    health: WritableHealthModel::Active { seg_id, .. },
                    closed_segs: 0,
                    lsn,
                } if *seg_id >= 2 && *lsn >= 1
            )
        })
        .unwrap();
    assert!(rotated_recycled.is_some());

    let writable_props = [
        Property::leads_to(
            "UnsyncedEventuallySyncsOrPoisons",
            |s: &WalStateModel| {
                matches!(
                    s,
                    WalStateModel::Writable {
                        health: WritableHealthModel::Active { synced: false, .. },
                        ..
                    }
                )
            },
            |s: &WalStateModel| {
                matches!(
                    s,
                    WalStateModel::Writable {
                        health: WritableHealthModel::Active { synced: true, .. }
                            | WritableHealthModel::Poisoned,
                        ..
                    }
                )
            },
        ),
        Property::leads_to(
            "ClosedSegmentsEventuallyRecycleOrPoison",
            |s: &WalStateModel| {
                matches!(
                    s,
                    WalStateModel::Writable {
                        health: WritableHealthModel::Active { .. },
                        closed_segs,
                        ..
                    } if *closed_segs > 0
                )
            },
            |s: &WalStateModel| {
                matches!(
                    s,
                    WalStateModel::Writable { closed_segs: 0, .. }
                        | WalStateModel::Writable {
                            health: WritableHealthModel::Poisoned,
                            ..
                        }
                )
            },
        ),
    ];
    kla::checker(writable_init)
        .exact()
        .live(&writable_props)
        .unwrap();
}

#[test]
fn wal_state_model_readonly_safety_and_liveness() {
    let vfs = Arc::new(MemoryVfs::new());
    let mut ro =
        Wal::open_readonly_checkpointed(vfs, "wal", 0, super::super::MAX_RECORD_PAYLOAD).unwrap();
    assert_eq!(wal_state_tag(&ro.state), "read_only");
    ro.release_source().unwrap();
    assert_eq!(wal_state_tag(&ro.state), "released");

    let readonly_segmentless = WalStateModel::ReadOnly {
        follow_cursor: None,
        lsn: 0,
        source_lsn: 0,
        source_has_segment: false,
    };
    let ro_stats = kla::checker(readonly_segmentless).exact().check().unwrap();
    assert!(ro_stats.distinct > 5);

    let caught_up_witness = kla::checker(readonly_segmentless)
        .exact()
        .find(|s, _| {
            matches!(
                s,
                WalStateModel::ReadOnly {
                    follow_cursor: Some(FollowCursor { seg: 1, lsn: 2 }),
                    lsn: 2,
                    ..
                }
            )
        })
        .unwrap();
    assert!(caught_up_witness.is_some());

    let released_witness = kla::checker(readonly_segmentless)
        .exact()
        .find(|s, _| matches!(s, WalStateModel::Released { lsn } if *lsn >= 1))
        .unwrap();
    assert!(released_witness.is_some());

    let readonly_props = [Property::leads_to(
        "PendingSourceRecordsEventuallyCaughtUpOrReleased",
        |s: &WalStateModel| {
            matches!(
                s,
                WalStateModel::ReadOnly {
                    lsn,
                    source_lsn,
                    source_has_segment: true,
                    ..
                } if lsn < source_lsn
            )
        },
        |s: &WalStateModel| {
            matches!(
                s,
                WalStateModel::ReadOnly {
                    lsn,
                    source_lsn,
                    ..
                } if lsn == source_lsn
            ) || matches!(s, WalStateModel::Released { .. })
        },
    )];
    kla::checker(readonly_segmentless)
        .exact()
        .live(&readonly_props)
        .unwrap();
}
