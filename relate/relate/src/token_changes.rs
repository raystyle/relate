//! The per-token last-changed tables and the full-invalidation epoch
//! (ADR-0687, ADR-0900): one generation slot per dense label-dictionary id,
//! one per dense relationship-type dictionary id, and one per dense
//! property-key dictionary id, recording the plan generation the token last
//! changed at,
//! beside a coarser epoch that moves past every entry when no footprint can
//! describe the change (schema DDL, graph replacement). A label id, a
//! relationship-type id and a key id of equal number are different tokens, so
//! the three tables never collide.
//!
//! [`crate::Shared::publish_data_state`] is the one writer: it advances the
//! stats generation, then [`TokenChanges::record`]s the set the applied
//! writes reported (`Graph::take_applied_token_changes`) — stamping its
//! tokens at the generation just advanced to, or moving the epoch for a
//! schema op — so a plan compiled before that publish reads the change. The
//! admission check that reads the table holds the publication read guard —
//! the same guard a plan is stamped under.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use relate_executor::AppliedTokenChanges;
use relate_names::{LabelId, PropKeyId, RelTypeId};

/// One token kind's per-id change generations (ADR-0900): the generation the
/// id last changed at, one dense slot per dictionary id. One value per
/// dictionary, so the grow-and-write policy, the read and the tests' view
/// exist once instead of a hand-maintained copy per kind.
#[derive(Debug, Default)]
pub(crate) struct Generations(Vec<u64>);

impl Generations {
    /// Stamp every slot in `slots` with `generation`, growing the table to
    /// the largest slot it sees — the one fold of a commit's changed ids.
    pub(crate) fn stamp(&mut self, slots: impl IntoIterator<Item = usize>, generation: u64) {
        for slot in slots {
            if self.0.len() <= slot {
                self.0.resize(slot + 1, 0);
            }
            self.0[slot] = generation;
        }
    }

    /// The generation `slot` last changed at; 0 when it never has.
    pub(crate) fn last_changed(&self, slot: usize) -> u64 {
        self.0.get(slot).copied().unwrap_or(0)
    }

    /// Drop every slot: a replaced graph's ids are unrelated to the
    /// installed one's.
    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }

    /// Every slot with a non-zero generation, in slot order — the tests'
    /// view of what a commit stamped in this kind's table.
    #[cfg(test)]
    pub(crate) fn stamped(&self) -> Vec<u32> {
        self.0
            .iter()
            .enumerate()
            .filter(|(_, generation)| **generation != 0)
            .map(|(slot, _)| slot as u32)
            .collect()
    }
}

/// The store's per-token change record (ADR-0687): the generation every
/// interned token last changed at, and the full-invalidation epoch. Both are
/// read under the publication read guard, so an entry's footprint check and
/// its epoch check see one coherent pair.
#[derive(Debug)]
pub(crate) struct TokenChanges {
    /// One generation slot per interned node-label id (the label
    /// dictionary's own dense space, ADR-0900).
    pub(crate) labels: Generations,
    /// One generation slot per interned relationship-type id (the
    /// relationship-type dictionary's own dense space, ADR-0900).
    pub(crate) rel_types: Generations,
    /// One generation slot per interned property-key id (the key
    /// dictionary's own dense space, ADR-0900). Ids of equal number across
    /// the three kinds are different tokens, so the tables are distinct.
    pub(crate) keys: Generations,
    /// The full-invalidation epoch (ADR-0687 decision 4): advances on schema
    /// DDL (no token footprint describes an index, a constraint or a graph
    /// type) and on graph replacement (a replaced graph's interner ids are
    /// unrelated to the installed one's). Data commits never move it.
    epoch: u64,
    /// Lock-free mirror of `epoch`, updated with `Release` on every epoch
    /// change so readers can read it without locking the `TokenChanges` mutex.
    token_epoch: Arc<AtomicU64>,
}

impl Default for TokenChanges {
    fn default() -> Self {
        Self::new(Arc::new(AtomicU64::new(0)))
    }
}

impl TokenChanges {
    pub(crate) fn new(token_epoch: Arc<AtomicU64>) -> Self {
        token_epoch.store(0, Ordering::Release);
        Self {
            labels: Generations::default(),
            rel_types: Generations::default(),
            keys: Generations::default(),
            epoch: 0,
            token_epoch,
        }
    }
    /// Fold one published commit's changed-token set in at `generation`: a
    /// schema op among them is the wholesale change no footprint describes, so
    /// the epoch moves instead — an entry planned before it re-plans whatever
    /// its footprint says, and one planned after it never needed these stamps:
    /// its plan already saw the post-commit state. Every other commit stamps
    /// its tokens, the fold a footprint check reads. The schema-versus-token
    /// decision therefore has one home, beside the replacement rule below.
    pub(crate) fn record(&mut self, changes: &AppliedTokenChanges, generation: u64) {
        match changes {
            AppliedTokenChanges::Tokens(tokens) => {
                self.keys
                    .stamp(tokens.keys().iter().map(|key| key.index()), generation);
                self.rel_types
                    .stamp(tokens.rel_types().iter().map(|t| t.index()), generation);
                self.labels.stamp(
                    tokens.labels().iter().map(|label| label.index()),
                    generation,
                );
            }
            AppliedTokenChanges::Schema => self.advance_epoch(),
        }
    }

    /// Advance the full-invalidation epoch: every entry planned before it
    /// re-plans whatever its footprint says.
    pub(crate) fn advance_epoch(&mut self) {
        self.epoch += 1;
        self.token_epoch.store(self.epoch, Ordering::Release);
    }

    /// A graph replacement is the wholesale change no footprint describes:
    /// move the epoch past every entry and drop every slot, so a replaced
    /// graph's ids can never satisfy a footprint check.
    pub(crate) fn on_graph_replacement(&mut self) {
        self.advance_epoch();
        self.labels.clear();
        self.rel_types.clear();
        self.keys.clear();
    }

    /// The generation `token` (a property key) last changed at; 0 when it
    /// never has. The admission check (ADR-0687 decision 1) reads this per
    /// footprint id.
    pub(crate) fn last_changed(&self, key: PropKeyId) -> u64 {
        self.keys.last_changed(key.index())
    }

    /// The generation the relationship type `rel_type` last changed at; 0
    /// when it never has. The rel-type twin of [`Self::last_changed`], over
    /// the relationship-type dictionary's own id space.
    pub(crate) fn last_changed_rel_type(&self, rel_type: RelTypeId) -> u64 {
        self.rel_types.last_changed(rel_type.index())
    }

    /// The generation the node label `label` last changed at; 0 when it
    /// never has. The label twin of [`Self::last_changed`], over the label
    /// dictionary's own id space.
    pub(crate) fn last_changed_label(&self, label: LabelId) -> u64 {
        self.labels.last_changed(label.index())
    }

    /// The epoch a plan records and the admission check re-reads; a mismatch
    /// re-plans regardless of footprint (ADR-0687 decision 4).
    #[cfg(test)]
    pub(crate) fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Every label with a non-zero slot, in id order — the tests' view of
    /// what a commit stamped in the label table.
    #[cfg(test)]
    pub(crate) fn stamped_labels(&self) -> Vec<LabelId> {
        self.labels
            .stamped()
            .into_iter()
            .map(LabelId::from_raw)
            .collect()
    }

    /// Every property key with a non-zero slot, in id order — the tests'
    /// view of what a commit stamped in the key table.
    #[cfg(test)]
    pub(crate) fn stamped_keys(&self) -> Vec<PropKeyId> {
        self.keys
            .stamped()
            .into_iter()
            .map(PropKeyId::from_raw)
            .collect()
    }

    /// Every relationship type with a non-zero slot, in id order — the
    /// tests' view of what a commit stamped in the rel-type table.
    #[cfg(test)]
    pub(crate) fn stamped_rel_types(&self) -> Vec<RelTypeId> {
        self.rel_types
            .stamped()
            .into_iter()
            .map(RelTypeId::from_raw)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A label id, a relationship-type id and a key id of equal number are
    /// different tokens (ADR-0900): stamping one kind leaves the others at
    /// their previous generation, so a plan whose label, rel-type and key
    /// tokens carry the same raw number invalidates only on the kind that
    /// changed.
    #[test]
    fn three_kinds_of_equal_raw_number_change_independently() {
        let mut table = TokenChanges::default();
        // Each dictionary's first minted id is 0 — the same raw number,
        // three tokens.
        let label_zero = LabelId::from_raw(0);
        let rel_type_zero = RelTypeId::from_raw(0);
        let key_zero = PropKeyId::from_raw(0);
        table.keys.stamp([key_zero.index()], 5);
        assert_eq!(table.last_changed(key_zero), 5);
        assert_eq!(
            table.last_changed_label(label_zero),
            0,
            "the label did not change"
        );
        assert_eq!(
            table.last_changed_rel_type(rel_type_zero),
            0,
            "the rel type did not change"
        );

        table.labels.stamp([label_zero.index()], 6);
        assert_eq!(table.last_changed_label(label_zero), 6);
        assert_eq!(
            table.last_changed(key_zero),
            5,
            "the key kept its generation"
        );
        assert_eq!(
            table.last_changed_rel_type(rel_type_zero),
            0,
            "stamping a label leaves the rel type alone"
        );

        table.rel_types.stamp([rel_type_zero.index()], 7);
        assert_eq!(table.last_changed_rel_type(rel_type_zero), 7);
        assert_eq!(
            table.stamped_rel_types(),
            vec![rel_type_zero],
            "the rel-type table holds the one stamped type"
        );
        assert_eq!(
            table.last_changed(key_zero),
            5,
            "the key kept its generation"
        );
        assert_eq!(
            table.last_changed_label(label_zero),
            6,
            "stamping a rel type leaves the label alone"
        );
    }

    /// A stamp grows the table to the largest id it sees and leaves every
    /// other slot at its previous value — an unrelated commit's stamps are
    /// not disturbed by a later one.
    #[test]
    fn stamp_sets_only_the_given_tokens() {
        let mut table = TokenChanges::default();
        table.keys.stamp(
            [PropKeyId::from_raw(3), PropKeyId::from_raw(7)].map(PropKeyId::index),
            1,
        );
        assert_eq!(table.last_changed(PropKeyId::from_raw(3)), 1);
        assert_eq!(table.last_changed(PropKeyId::from_raw(7)), 1);
        assert_eq!(table.last_changed(PropKeyId::from_raw(0)), 0);
        assert_eq!(table.last_changed(PropKeyId::from_raw(4)), 0);
        // A later stamp moves its own tokens and keeps the earlier ones.
        table.keys.stamp([PropKeyId::from_raw(4).index()], 2);
        assert_eq!(table.last_changed(PropKeyId::from_raw(3)), 1);
        assert_eq!(table.last_changed(PropKeyId::from_raw(4)), 2);
        assert_eq!(
            table.stamped_keys(),
            vec![
                PropKeyId::from_raw(3),
                PropKeyId::from_raw(4),
                PropKeyId::from_raw(7)
            ]
        );
    }

    /// An id past the current vector grows it, so the table stays dense from
    /// 0 the way the interner's ids are.
    #[test]
    fn stamp_grows_over_every_intervening_slot() {
        let mut table = TokenChanges::default();
        table.keys.stamp([PropKeyId::from_raw(9).index()], 5);
        assert_eq!(table.last_changed(PropKeyId::from_raw(9)), 5);
        for token in 0..9 {
            assert_eq!(
                table.last_changed(PropKeyId::from_raw(token)),
                0,
                "slot {token}"
            );
        }
    }

    /// Schema DDL moves the epoch and touches no slot; a graph replacement
    /// moves the epoch and drops every slot.
    #[test]
    fn epoch_advances_and_replacement_rebases_the_slots() {
        let mut table = TokenChanges::default();
        table.keys.stamp([PropKeyId::from_raw(2).index()], 4);
        table.advance_epoch();
        assert_eq!(table.epoch(), 1);
        assert_eq!(
            table.last_changed(PropKeyId::from_raw(2)),
            4,
            "the epoch touches no slot"
        );
        table.on_graph_replacement();
        assert_eq!(table.epoch(), 2);
        assert_eq!(
            table.last_changed(PropKeyId::from_raw(2)),
            0,
            "the replacement drops the slots"
        );
        assert!(table.stamped_keys().is_empty());
    }

    #[test]
    fn epoch_atomic_mirror_is_updated_on_advance() {
        let mirror = Arc::new(AtomicU64::new(0));
        let mut table = TokenChanges::new(Arc::clone(&mirror));
        assert_eq!(mirror.load(Ordering::Acquire), 0);
        table.advance_epoch();
        assert_eq!(mirror.load(Ordering::Acquire), 1);
        table.on_graph_replacement();
        assert_eq!(mirror.load(Ordering::Acquire), 2);
    }
}
