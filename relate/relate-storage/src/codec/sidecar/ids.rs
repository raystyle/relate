//! The sidecar's stable-id restoration (ADR-0406 §5, ADR-0834 §4): the
//! one id assigner both entity kinds and both family members restore
//! through — a recorded id when the sidecar holds one that passes the
//! manifest invariant, else the next fresh id — so the allocator head
//! advances in one place and the invariant has one home.

use std::collections::BTreeMap;
use std::fmt;

use relate_core::{Error, Result};

/// The entity an [`IdAssigner`] hands ids to — the word its refusals
/// speak.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::codec) enum IdKind {
    Node,
    Relationship,
}

impl fmt::Display for IdKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            IdKind::Node => "node",
            IdKind::Relationship => "relationship",
        })
    }
}

/// One entity kind's assignment state: every identity's id and the
/// allocator head behind the one [`IdAssigner::assign`] — the
/// validate-then-allocate contract over the manifest invariant — so the
/// head cannot be advanced anywhere else and the carrier is never
/// rebuilt from loose locals.
pub(in crate::codec) struct IdAssigner {
    kind: IdKind,
    ids: BTreeMap<String, i64>,
    /// The identity each restored id was handed to — the one-owner
    /// half of the manifest invariant: a sidecar mapping two identities
    /// to one id would install the later row over the earlier.
    restored_owners: BTreeMap<i64, String>,
    next_id: i64,
    /// The manifest's recorded next free id, frozen at construction —
    /// the bound every restored id is judged against, an
    /// implementation detail of the carrier, never a per-call
    /// parameter.
    seed: i64,
}

impl IdAssigner {
    /// The allocator, seeded with the manifest's recorded next free id:
    /// an absent record (`0`) starts at `1`, and a negative one is a
    /// corrupt sidecar refused like the native codec refuses it, never
    /// silently floored. The seed is the frozen bound every restored id
    /// is judged against, captured before any fresh id advances the
    /// live head.
    pub(in crate::codec) fn new(kind: IdKind, recorded_next_id: i64) -> Result<Self> {
        if recorded_next_id < 0 {
            return Err(Error::storage(format!(
                "sidecar next {kind} id {recorded_next_id} is negative"
            )));
        }
        let seed = recorded_next_id.max(1);
        Ok(Self {
            kind,
            ids: BTreeMap::new(),
            restored_owners: BTreeMap::new(),
            next_id: seed,
            seed,
        })
    }

    /// The id already assigned `identity`, if any.
    pub(in crate::codec) fn assigned(&self, identity: &str) -> Option<i64> {
        self.ids.get(identity).copied()
    }

    /// The identity map's read view.
    pub(in crate::codec) fn ids(&self) -> &BTreeMap<String, i64> {
        &self.ids
    }

    /// The identity map's by-value handoff — the sidecar's next image.
    pub(in crate::codec) fn into_ids(self) -> BTreeMap<String, i64> {
        self.ids
    }

    /// The allocator's next-free value.
    pub(in crate::codec) fn next_id(&self) -> i64 {
        self.next_id
    }

    /// One identity's id: the id this pass already assigned the same
    /// identity — set semantics: two entries resolving to one identity
    /// are one entity — else `restored` when the sidecar holds one, it
    /// stays below the recorded seed, and no other identity was restored
    /// to it (a sidecar that violates either half of the invariant would
    /// hand two rows one id, the later silently replacing the earlier,
    /// so it fails closed like every other corrupt-sidecar shape), else
    /// the next fresh id. Fresh ids start at the seed, so they never
    /// meet a restored one.
    pub(in crate::codec) fn assign(
        &mut self,
        restored: Option<i64>,
        identity: &str,
    ) -> Result<i64> {
        if let Some(assigned) = self.assigned(identity) {
            return Ok(assigned);
        }
        match restored {
            Some(id) if id >= self.seed => Err(Error::storage(format!(
                "sidecar {} id {id} for '{identity}' is not below the recorded next id {}",
                self.kind, self.seed
            ))),
            Some(id) => {
                if let Some(owner) = self.restored_owners.get(&id) {
                    return Err(Error::storage(format!(
                        "sidecar {} id {id} for '{identity}' is already the id of '{owner}'",
                        self.kind
                    )));
                }
                self.restored_owners.insert(id, identity.to_string());
                self.ids.insert(identity.to_string(), id);
                Ok(id)
            }
            None => Ok(self.assign_fresh(identity)),
        }
    }

    /// One identity's id when the sidecar restores none: the id this
    /// pass already assigned it, else the next fresh id.
    pub(in crate::codec) fn assign_fresh(&mut self, identity: &str) -> i64 {
        if let Some(assigned) = self.assigned(identity) {
            return assigned;
        }
        let fresh = self.next_id;
        self.next_id += 1;
        self.ids.insert(identity.to_string(), fresh);
        fresh
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_seed_floors_at_one_and_refuses_a_negative_record() {
        let node = IdAssigner::new(IdKind::Node, -3).err().unwrap().to_string();
        assert!(node.contains("next node id -3 is negative"), "{node}");
        assert!(IdAssigner::new(IdKind::Relationship, -1).is_err());
        assert_eq!(IdAssigner::new(IdKind::Node, 0).unwrap().next_id(), 1);
        assert_eq!(
            IdAssigner::new(IdKind::Relationship, 7).unwrap().next_id(),
            7
        );
    }

    #[test]
    fn restored_ids_stay_below_the_seed_and_identities_are_sets() {
        let mut ids = IdAssigner::new(IdKind::Node, 5).unwrap();
        assert_eq!(ids.assign(Some(2), "a").unwrap(), 2);
        assert_eq!(ids.assign(None, "b").unwrap(), 5);
        assert_eq!(ids.assign(None, "a").unwrap(), 2, "one identity, one id");
        let refused = ids.assign(Some(5), "c").unwrap_err().to_string();
        assert!(
            refused.contains("sidecar node id 5 for 'c' is not below the recorded next id 5"),
            "{refused}"
        );
        assert_eq!(ids.next_id(), 6);
    }

    /// Two identities a hand-edited sidecar restores to one id refuse —
    /// never two rows under one id, the later replacing the earlier.
    #[test]
    fn two_identities_restored_to_one_id_refuse() {
        for kind in [IdKind::Node, IdKind::Relationship] {
            let mut ids = IdAssigner::new(kind, 5).unwrap();
            assert_eq!(ids.assign(Some(1), "a").unwrap(), 1);
            let refused = ids.assign(Some(1), "b").unwrap_err().to_string();
            assert!(
                refused.contains(&format!(
                    "sidecar {kind} id 1 for 'b' is already the id of 'a'"
                )),
                "{refused}"
            );
            assert_eq!(
                ids.assign(Some(1), "a").unwrap(),
                1,
                "the owner keeps its id"
            );
        }
    }
}
