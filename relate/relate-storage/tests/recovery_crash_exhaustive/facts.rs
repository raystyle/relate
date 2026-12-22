//! What differs per codec in the crash model, in one place: where the
//! checkpoint anchor and the WAL live, whether the publication is journaled,
//! where the id allocators start, and what the workload must carry. Every
//! other module asks [`CodecFacts`]; none re-derives a codec question.

use relate_storage::SnapshotCodecKind;
use relate_test_support::crash_vfs::PersistenceBound;

/// The markdown vault's journal intent (ADR-0406 section 5), the one file
/// that makes a half-applied checkpoint roll forward on the next open.
pub(crate) const MARKDOWN_JOURNAL_INTENT: &str = ".relate/checkpoint-journal/intent.json";

/// The per-codec facts of one codec.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CodecFacts(SnapshotCodecKind);

impl CodecFacts {
    pub fn of(codec: SnapshotCodecKind) -> Self {
        Self(codec)
    }

    /// The store-relative file the checkpoint is published to.
    pub fn anchor(self) -> &'static str {
        self.0.checkpoint_image()
    }

    /// The anchor when it is a payload object carrying the graph itself
    /// (JSON's `graph.json`), whose bytes alone name the checkpoint; `None`
    /// when the anchor is a manifest (Parquet, the vault).
    pub fn payload_image(self) -> Option<&'static str> {
        match self.0 {
            SnapshotCodecKind::Json => Some(self.anchor()),
            _ => None,
        }
    }

    /// The directory holding the WAL segments.
    pub fn wal_dir(self) -> &'static str {
        self.0.wal_dir()
    }

    /// The journal intent an open can roll forward, for a journaled
    /// publication (the vault).
    pub fn journal_intent(self) -> Option<&'static str> {
        self.0.writes_vault().then_some(MARKDOWN_JOURNAL_INTENT)
    }

    /// The least value either id allocator reads back as after an open: the
    /// vault seeds both at 1, while a graph built from ops starts them at 0.
    pub fn id_allocator_floor(self) -> u64 {
        u64::from(self.0.writes_vault())
    }

    /// Whether every node of the workload must carry a unique `name` (the
    /// vault names each node's file from it).
    pub fn names_nodes(self) -> bool {
        self.0.writes_vault()
    }

    /// Whether this is the markdown vault.
    pub fn is_vault(self) -> bool {
        self.0.writes_vault()
    }

    /// The persistence bound a sampled sequence is judged under. The vault's
    /// publication performs an order of magnitude more mutating calls than a
    /// snapshot-file codec's (a journal, one file per node, the manifest), so
    /// under the full bound its images cost seconds a sequence; it is judged
    /// without torn writes and with only the renames' reorderings, which
    /// still reaches most listed defects (a witness is judged under the full
    /// bound).
    pub fn sampled_bound(self) -> PersistenceBound {
        if self.is_vault() {
            crate::no_tear_no_reorder()
        } else {
            PersistenceBound::default()
        }
    }
}
