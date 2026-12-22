//! ADR-0687: the changed-token set the live mutation sites report.
//!
//! A commit's changed tokens cannot be reconstructed from its write records
//! afterwards: a delete's redo op carries only the entity id, and the dying
//! labels, relationship type and property keys live in the version the
//! removal tombstones. Each mutation seam therefore reports its tokens while
//! it still holds the version, [`Graph::take_applied_token_changes`] drains
//! the accumulated set, and the facade's publication folds it into the
//! per-token last-changed table (`relate`'s `token_changes`).
//!
//! ## What a seam reports
//!
//! One rule, stated here and pointed at by every seam:
//!
//! - **A create reports its classify token** — a node's label ids, a
//!   relationship's type id — and no property keys. A footprint holds the
//!   classify token's row count, and the (classify, key) cardinality a seek
//!   consult reads moves with that count, so the classify stamp covers the
//!   keys a create installs.
//! - **A property edit reports the keys it touched** beside the entity's
//!   classify tokens: a footprint's key ids are tokens of their own and
//!   nothing else would stamp them.
//! - **A delete reports the dying version's classify tokens and its
//!   property-key ids**: the tombstone is the last place the version's keys
//!   exist, so no later walk could report them (ADR-0687 decision 7).
//!
//! The asymmetry is the point: a create's keys live on in the installed
//! version and the classify stamp covers them, while a delete's keys do not
//! survive it.

use relate_names::{LabelId, PropKeyId, RelTypeId};

use super::*;

/// The changed token ids, split by id space (ADR-0900): node labels carry
/// [`LabelId`]s from the label dictionary, relationship types carry
/// [`RelTypeId`]s from the rel-type dictionary, and property keys carry
/// [`PropKeyId`]s from the key dictionary. Ids of equal number across the
/// spaces name different tokens, so the three sets are distinct — never one
/// merged set.
#[derive(Debug, Default)]
pub struct TokenSet {
    /// Changed node-label ids.
    labels: HashSet<LabelId>,
    /// Changed relationship-type ids.
    rel_types: HashSet<RelTypeId>,
    /// Changed property-key ids.
    keys: HashSet<PropKeyId>,
}

impl TokenSet {
    /// The changed node-label ids, in no particular order, each once.
    pub fn labels(&self) -> &HashSet<LabelId> {
        &self.labels
    }

    /// The changed relationship-type ids, in no particular order, each once.
    pub fn rel_types(&self) -> &HashSet<RelTypeId> {
        &self.rel_types
    }

    /// The changed property-key ids, in no particular order, each once.
    pub fn keys(&self) -> &HashSet<PropKeyId> {
        &self.keys
    }
}

/// What the writes applied since the last drain changed — one of two
/// shapes, never both: the interned tokens (per id space, [`TokenSet`]),
/// or a schema op (an index, constraint or graph-type create/drop). A
/// schema op is the wholesale change no token footprint describes, so it
/// subsumes every token reported beside it: the publication moves the
/// full-invalidation epoch and stamps nothing.
#[derive(Debug)]
pub enum AppliedTokenChanges {
    /// The changed token ids.
    Tokens(TokenSet),
    /// A schema op landed; the tokens beside it are moot.
    Schema,
}

impl Default for AppliedTokenChanges {
    fn default() -> Self {
        Self::Tokens(TokenSet::default())
    }
}

impl AppliedTokenChanges {
    /// The changed token ids, in no particular order, each once; `None`
    /// for a schema change — a distinct outcome from `Some` of an empty set
    /// ("no token changed"), because a schema op invalidates everything no
    /// footprint describes.
    pub fn tokens(&self) -> Option<&TokenSet> {
        match self {
            Self::Tokens(tokens) => Some(tokens),
            Self::Schema => None,
        }
    }

    /// [`Self::tokens`]' mutable twin: the set a seam reports into, or
    /// `None` for a schema change — the report is moot then, not lost,
    /// because a schema op already subsumes every token beside it. The one
    /// spelling of that policy, read by every `note_changed_*` seam.
    fn tokens_mut(&mut self) -> Option<&mut TokenSet> {
        match self {
            Self::Tokens(tokens) => Some(tokens),
            Self::Schema => None,
        }
    }

    /// Whether a schema op (an index, constraint or graph-type create/drop)
    /// landed: no token footprint describes one, so the publication moves
    /// the full-invalidation epoch instead of stamping a footprint.
    pub fn schema(&self) -> bool {
        matches!(self, Self::Schema)
    }
}

impl Graph {
    /// Report `keys` — property-key ids — as changed by the writes applied
    /// since the last drain. The mutation seams' one call for the key
    /// dictionary, at the point each still holds the entity version whose
    /// keys it reports.
    pub(in crate::graph) fn note_changed_keys(&self, keys: impl IntoIterator<Item = PropKeyId>) {
        if let Some(set) = self.changed_tokens.lock().unwrap().tokens_mut() {
            set.keys.extend(keys);
        }
    }

    /// Report `labels` — node-label ids — as changed by the writes applied
    /// since the last drain. The label twin of [`Self::note_changed_keys`]:
    /// a label id and a key id of equal number are different tokens, so the
    /// two report into separate sets (ADR-0900).
    pub(in crate::graph) fn note_changed_labels(&self, labels: impl IntoIterator<Item = LabelId>) {
        if let Some(set) = self.changed_tokens.lock().unwrap().tokens_mut() {
            set.labels.extend(labels);
        }
    }

    /// Report `rel_types` — relationship-type ids — as changed by the writes
    /// applied since the last drain. The rel-type twin of
    /// [`Self::note_changed_labels`]: a rel-type id and a key id of equal
    /// number are different tokens, so the two report into separate sets
    /// (ADR-0900).
    pub(in crate::graph) fn note_changed_rel_types(
        &self,
        rel_types: impl IntoIterator<Item = RelTypeId>,
    ) {
        if let Some(set) = self.changed_tokens.lock().unwrap().tokens_mut() {
            set.rel_types.extend(rel_types);
        }
    }

    /// Report a schema op among the applied writes.
    pub(in crate::graph) fn note_schema_change(&self) {
        *self.changed_tokens.lock().unwrap() = AppliedTokenChanges::Schema;
    }

    /// Drain the set the next publication folds in (ADR-0687): the commit
    /// tail, the follower's batch apply, and the reload each drain once,
    /// and an open's replay is the baseline, so it drains and discards.
    pub fn take_applied_token_changes(&self) -> AppliedTokenChanges {
        std::mem::take(&mut *self.changed_tokens.lock().unwrap())
    }
}
