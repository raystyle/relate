use kla::{Disabled, Explore, Fair, Machine, Property};

use super::super::io::{BundleAccess, ReadOnlyIo, WritableAccess, WritableBacking, WritePhase};
use super::super::MAX_CATALOG_LEN;

fn bundle_access_tag(access: &BundleAccess) -> &'static str {
    match access {
        BundleAccess::ReadOnly(ReadOnlyIo::HostLocked(_)) => "read_only_host_locked",
        BundleAccess::ReadOnly(ReadOnlyIo::HostPeek(_)) => "read_only_host_peek",
        BundleAccess::ReadOnly(ReadOnlyIo::Bytes(_)) => "read_only_bytes",
        BundleAccess::Writable(WritableAccess {
            backing: WritableBacking::Host(_),
            phase: WritePhase::Live(_),
        }) => "writable_live",
        BundleAccess::Writable(WritableAccess {
            backing: WritableBacking::Host(_),
            phase: WritePhase::Failed,
        }) => "writable_failed",
        BundleAccess::Writable(WritableAccess {
            backing: WritableBacking::Memory(_),
            phase: WritePhase::Live(_),
        }) => "memory_live",
        BundleAccess::Writable(WritableAccess {
            backing: WritableBacking::Memory(_),
            phase: WritePhase::Failed,
        }) => "memory_failed",
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum BundleAccessModel {
    ReadOnly,
    Writable { dirty: bool, retired_pages: u8 },
    PublicationFailed { stranded_retired: u8 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct ModelCatalog {
    root: u32,
    len: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct BundleModel {
    access: BundleAccessModel,
    catalog: Option<ModelCatalog>,
    freelist_pages: u8,
    generation: u8,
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

event_enum!(BundleEvent {
    WriteAndRetireSelected,
    WriteUnselected,
    PublishOk,
    PublishFail,
    WriteFail,
    AttemptWriteOnNonWritable,
    ReadCatalog,
});

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BundleEffect {
    HostWrite,
    SuperblockPublished,
    RefusedWrite,
    ReadOk,
}

const MAX_GEN: u8 = 3;
const MAX_RETIRED: u8 = 2;

impl Machine for BundleModel {
    type Event = BundleEvent;
    type Output = BundleEffect;

    fn step(
        &mut self,
        event: Self::Event,
        out: &mut Vec<Self::Output>,
    ) -> std::result::Result<(), Disabled> {
        match (self.access, event) {
            (
                BundleAccessModel::Writable { retired_pages, .. },
                BundleEvent::WriteAndRetireSelected,
            ) if retired_pages < MAX_RETIRED && self.generation < MAX_GEN => {
                self.access = BundleAccessModel::Writable {
                    dirty: true,
                    retired_pages: retired_pages + 1,
                };
                out.push(BundleEffect::HostWrite);
                Ok(())
            }
            (
                BundleAccessModel::Writable {
                    dirty: false,
                    retired_pages,
                },
                BundleEvent::WriteUnselected,
            ) if self.generation < MAX_GEN => {
                self.access = BundleAccessModel::Writable {
                    dirty: true,
                    retired_pages,
                };
                out.push(BundleEffect::HostWrite);
                Ok(())
            }
            (
                BundleAccessModel::Writable {
                    dirty: true,
                    retired_pages,
                },
                BundleEvent::PublishOk,
            ) if self.generation < MAX_GEN => {
                let next_root = 2 + u32::from(self.generation);
                let next_len = 64 + u32::from(self.generation) * 32;
                self.catalog = Some(ModelCatalog {
                    root: next_root,
                    len: next_len,
                });
                self.generation += 1;
                self.freelist_pages = self.freelist_pages.saturating_add(retired_pages);
                self.access = BundleAccessModel::Writable {
                    dirty: false,
                    retired_pages: 0,
                };
                out.push(BundleEffect::SuperblockPublished);
                Ok(())
            }
            (
                BundleAccessModel::Writable {
                    dirty: true,
                    retired_pages,
                },
                BundleEvent::PublishFail,
            ) => {
                self.access = BundleAccessModel::PublicationFailed {
                    stranded_retired: retired_pages,
                };
                Ok(())
            }
            (BundleAccessModel::Writable { retired_pages, .. }, BundleEvent::WriteFail) => {
                self.access = BundleAccessModel::PublicationFailed {
                    stranded_retired: retired_pages,
                };
                Ok(())
            }
            (
                BundleAccessModel::ReadOnly | BundleAccessModel::PublicationFailed { .. },
                BundleEvent::AttemptWriteOnNonWritable,
            ) => {
                out.push(BundleEffect::RefusedWrite);
                Ok(())
            }
            (_, BundleEvent::ReadCatalog) => {
                out.push(BundleEffect::ReadOk);
                Ok(())
            }
            _ => Err(Disabled),
        }
    }

    fn invariant(&self) -> std::result::Result<(), &'static str> {
        if let Some(loc) = self.catalog {
            if loc.root < 2 {
                return Err("CatalogRootInSuperblockPages");
            }
            if loc.len == 0 || (loc.len as usize) > MAX_CATALOG_LEN {
                return Err("CatalogLenInvalid");
            }
        }
        if matches!(
            self.access,
            BundleAccessModel::Writable {
                dirty: false,
                retired_pages,
            } if retired_pages > 0
        ) {
            return Err("CleanBundleHasUnreclaimedRetiredPages");
        }
        Ok(())
    }
}

impl Explore for BundleModel {
    fn events(&self, out: &mut Vec<Self::Event>) {
        out.extend_from_slice(BundleEvent::ALL);
    }

    fn transition(
        &self,
        _event: &Self::Event,
        next: &Self,
        out: &[Self::Output],
    ) -> std::result::Result<(), &'static str> {
        let wrote = out.iter().any(|e| {
            matches!(
                e,
                BundleEffect::HostWrite | BundleEffect::SuperblockPublished
            )
        });
        if wrote && !matches!(self.access, BundleAccessModel::Writable { .. }) {
            return Err("WriteOutsideWritableAccess");
        }
        if matches!(self.access, BundleAccessModel::PublicationFailed { .. })
            && !matches!(next.access, BundleAccessModel::PublicationFailed { .. })
        {
            return Err("PublicationFailedRecoveredWithoutReopen");
        }
        if matches!(next.access, BundleAccessModel::PublicationFailed { .. })
            && next.freelist_pages != self.freelist_pages
        {
            return Err("FailedPublicationLeakedRetiredToFreelist");
        }
        if matches!(self.access, BundleAccessModel::ReadOnly) && next != self {
            return Err("ReadOnlyBundleMutated");
        }
        Ok(())
    }

    fn quiet(&self) -> std::result::Result<(), &'static str> {
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum BundleFairClass {
    Publish,
}

impl Fair for BundleModel {
    type Class = BundleFairClass;

    fn fairness(&self, event: &Self::Event) -> Option<Self::Class> {
        match event {
            BundleEvent::PublishOk => Some(BundleFairClass::Publish),
            _ => None,
        }
    }

    fn strong(_class: &Self::Class) -> bool {
        true
    }
}

#[test]
fn bundle_access_model_safety_witnesses_and_liveness() {
    let writable_init = BundleModel {
        access: BundleAccessModel::Writable {
            dirty: false,
            retired_pages: 0,
        },
        catalog: None,
        freelist_pages: 0,
        generation: 1,
    };
    let stats = kla::checker(writable_init).exact().check().unwrap();
    assert!(stats.distinct > 10);

    let published_witness = kla::checker(writable_init)
        .exact()
        .find(|b, _| {
            matches!(
                b.access,
                BundleAccessModel::Writable {
                    dirty: false,
                    retired_pages: 0,
                }
            ) && b.catalog.is_some()
                && b.freelist_pages > 0
        })
        .unwrap();
    assert!(published_witness.is_some());

    let failed_witness = kla::checker(writable_init)
        .exact()
        .find(|b, _| {
            matches!(
                b.access,
                BundleAccessModel::PublicationFailed {
                    stranded_retired
                } if stranded_retired > 0
            )
        })
        .unwrap();
    assert!(failed_witness.is_some());

    let props = [Property::leads_to(
        "DirtyBundleEventuallyPublishesOrFails",
        |b: &BundleModel| matches!(b.access, BundleAccessModel::Writable { dirty: true, .. }),
        |b: &BundleModel| {
            matches!(
                b.access,
                BundleAccessModel::Writable {
                    dirty: false,
                    retired_pages: 0,
                } | BundleAccessModel::PublicationFailed { .. }
            )
        },
    )];
    kla::checker(writable_init).exact().live(&props).unwrap();

    let ro_init = BundleModel {
        access: BundleAccessModel::ReadOnly,
        catalog: Some(ModelCatalog { root: 2, len: 128 }),
        freelist_pages: 0,
        generation: 2,
    };
    kla::checker(ro_init).exact().check().unwrap();
    let ro_props = [Property::settles(
        "ReadOnlyStaysReadOnly",
        |b: &BundleModel| matches!(b.access, BundleAccessModel::ReadOnly),
    )];
    kla::checker(ro_init).exact().live(&ro_props).unwrap();

    assert_eq!(
        bundle_access_tag(&BundleAccess::ReadOnly(ReadOnlyIo::Bytes(Box::new([])))),
        "read_only_bytes"
    );
}
