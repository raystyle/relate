//! A folder store's open (ADR-0834 §1, ADR-0837, ADR-0877): the codec —
//! the built-in markdown codec or any other — and the state
//! every clone of the store's target shares: the folder I/O lock and
//! what the last load resolved — the ontology locator, the exclusion
//! list, the files the codec selected (ADR-0863), their guard stats
//! and the node keys, each as the last checkpoint left it — and the
//! nodes written since that checkpoint, the commit check's pending set
//! (ADR-0837 §1). One owner, carried in the codec's open configuration,
//! so no target constructor defaults a folder-only field. The codec keys
//! a load installed also return with the load ([`FolderKeys`]).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use relate_core::{CancelToken, CancellableGuard, CancellableLock, OnPanic, Result};
use relate_engine_api::{GraphExport, RedoOp};

use relate_model::folder_codec::{CodecOntology, FolderCodec};

use super::{folder_error, vector_properties_of, FileStat, FolderFiles, FolderTouch, SidecarCodec};
use crate::codec::exclude::VaultExclusions;
use crate::codec::sidecar::SidecarManifest;
use crate::{SnapshotCodecKind, StoreTarget};

/// The folder codec's open configuration: the codec, and the state the
/// store's load, commit gate and checkpoint share. Cloning shares the
/// state.
#[derive(Clone)]
pub struct FolderOpen {
    codec: Arc<dyn FolderCodec>,
    state: Arc<FolderState>,
}

struct FolderState {
    /// Serializes the folder's file I/O: the checkpoint's journaled
    /// apply and the commit gate's census never interleave. A panic while
    /// it is held — a codec's check or encode reads, writing nothing —
    /// releases it.
    io: CancellableLock,
    /// Held, under `io`, across a checkpoint's journaled apply alone: a
    /// panic mid-apply poisons it, and every later hold of `io` refuses —
    /// the folder is then the journal's recovery's, never a census's
    /// racing it.
    apply: CancellableLock,
    /// What the last load resolved — `None` until a load ran.
    loaded: Mutex<Option<LoadedFolder>>,
    /// Every node written since the last checkpoint, by id, with the
    /// commit timestamp that last wrote it: seeded by the open's WAL
    /// replay, recorded after every checked commit's append, pruned at
    /// checkpoint. Kept only for a codec that checks commits
    /// ([`FolderOpen::checks_commits`]).
    pending: Mutex<BTreeMap<i64, u64>>,
}

impl Default for FolderState {
    fn default() -> Self {
        Self {
            io: CancellableLock::new(OnPanic::Release),
            apply: CancellableLock::new(OnPanic::Poison),
            loaded: Mutex::default(),
            pending: Mutex::default(),
        }
    }
}

/// The checkpoint a folder record reflects: the sidecar's checkpoint LSN
/// and the commit timestamp of its cut — `0` for a store none published.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct FolderCheckpoint {
    pub(super) lsn: u64,
    pub(super) ts: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum EncodeBaseline {
    FullRequired,
    Incremental {
        vector_properties: Arc<BTreeSet<(String, String)>>,
    },
}

impl EncodeBaseline {
    pub(super) fn for_manifest(manifest: &SidecarManifest) -> Self {
        match &manifest.theater {
            Some(theater) => Self::Incremental {
                vector_properties: Arc::new(vector_properties_of(
                    manifest.catalog.indexes.iter().map(|i| i.name.as_str()),
                    theater,
                )),
            },
            None => Self::FullRequired,
        }
    }
}

/// One load's resolution, written whole under one lock and moved on by
/// every checkpoint: the locator, the exclusion list, the selection and
/// its files' guard stats, the store's own files' guard stats, every
/// node's key, and the checkpoint they reflect.
#[derive(Clone)]
pub(super) struct LoadedFolder {
    pub(super) checkpoint: FolderCheckpoint,
    pub(super) locator: Option<String>,
    pub(super) exclusions: Arc<VaultExclusions>,
    pub(super) selection: Arc<BTreeSet<String>>,
    pub(super) stats: Arc<BTreeMap<String, FileStat>>,
    pub(super) store_stats: Arc<BTreeMap<String, FileStat>>,
    pub(super) keys: Arc<BTreeMap<i64, String>>,
    pub(super) ontology: Option<Arc<CodecOntology>>,
    pub(super) baseline: EncodeBaseline,
}

impl LoadedFolder {
    /// The record over `class`'s locator: `stats` — every guarded file's
    /// — split once into the selection's and the store's own.
    pub(super) fn new(
        class: &FolderFiles<'_>,
        checkpoint: FolderCheckpoint,
        selection: Arc<BTreeSet<String>>,
        stats: BTreeMap<String, FileStat>,
        keys: BTreeMap<i64, String>,
        ontology: Option<Arc<CodecOntology>>,
        baseline: EncodeBaseline,
    ) -> Self {
        let (store, data): (BTreeMap<_, _>, BTreeMap<_, _>) = stats
            .into_iter()
            .partition(|(path, _)| class.is_store_file(path));
        Self {
            checkpoint,
            locator: class.locator.clone(),
            exclusions: Arc::clone(&class.exclusions),
            selection,
            stats: Arc::new(data),
            store_stats: Arc::new(store),
            keys: Arc::new(keys),
            ontology,
            baseline,
        }
    }
}

impl fmt::Debug for FolderOpen {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FolderOpen")
            .field("codec", &self.codec)
            .finish_non_exhaustive()
    }
}

impl FolderOpen {
    /// A folder store's open over `codec`, with no load run yet.
    pub fn new(codec: Arc<dyn FolderCodec>) -> Self {
        Self {
            codec,
            state: Arc::default(),
        }
    }

    pub(crate) fn codec(&self) -> &dyn FolderCodec {
        self.codec.as_ref()
    }

    /// The snapshot codec kind the store is, derived from its codec's
    /// name ([`SidecarCodec::kind_of`]).
    pub(in crate::codec) fn kind(&self) -> SnapshotCodecKind {
        SidecarCodec::kind_of(self.codec.info())
    }

    /// Whether every commit is checked against the codec: its refusal
    /// point is `commit`.
    pub fn checks_commits(&self) -> bool {
        self.codec.info().refusal_point.is_commit()
    }

    /// Hold the folder's file I/O for one census or one journaled apply
    /// ([`CancellableLock::acquire`]): with `cancel` — a commit's token,
    /// its statement deadline armed — a commit queued behind a
    /// checkpoint's apply stops on its cancellation instead of committing
    /// late; without one — the checkpoint, which carries no token — the
    /// wait blocks. A panic mid-apply ([`Self::applying`]) left the folder
    /// to the journal's recovery: every hold after it refuses.
    pub(super) fn hold_io(
        &self,
        cancel: Option<&CancelToken>,
    ) -> Result<CancellableGuard<&CancellableLock>> {
        let io = CancellableLock::acquire(&self.state.io, cancel)?;
        drop(CancellableLock::acquire(&self.state.apply, None)?);
        Ok(io)
    }

    /// Mark one journaled apply, under the folder's I/O (`_io`, the proof
    /// the caller holds it): a panic before the guard drops poisons the
    /// folder's I/O for good.
    pub(super) fn applying(
        &self,
        _io: &CancellableGuard<&CancellableLock>,
    ) -> Result<CancellableGuard<&CancellableLock>> {
        CancellableLock::acquire(&self.state.apply, None)
    }

    /// This open's codec over a fresh state, with no load run yet — the
    /// state a reload loads into before it may replace the store's
    /// ([`StoreTarget::with_forked_folder`]).
    pub(in crate::codec) fn fork(&self) -> Self {
        Self {
            codec: Arc::clone(&self.codec),
            state: Arc::default(),
        }
    }

    /// Take `forked`'s load record and pending set as this open's.
    fn adopt(&self, forked: &Self) {
        *self.loaded() = forked.loaded().clone();
        *self.pending() = forked.pending().clone();
    }

    /// The load record. A poisoned lock's record is still the record:
    /// every writer replaces or edits it whole, never half.
    fn loaded(&self) -> MutexGuard<'_, Option<LoadedFolder>> {
        self.state
            .loaded
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// The locator and selection the store's last load resolved: the
    /// guarded set of every census and guard after it. A target no load
    /// ran for refuses.
    pub(super) fn resolved(&self) -> Result<LoadedFolder> {
        self.last_load().ok_or_else(|| {
            folder_error(
                &self.codec.info().name,
                "no load has selected the folder's files yet",
            )
        })
    }

    /// What the store's last load or checkpoint resolved, `None` before
    /// either ran.
    pub(super) fn last_load(&self) -> Option<LoadedFolder> {
        self.loaded().clone()
    }

    /// The folder once the checkpoint `loaded` reflects landed — this
    /// store's own, or another writer's a follower observed — and the
    /// pending writes its cut covers dropped.
    pub(super) fn record_checkpoint(&self, loaded: LoadedFolder) {
        let cut_ts = loaded.checkpoint.ts;
        *self.loaded() = Some(loaded);
        self.pending().retain(|_, written| *written > cut_ts);
    }

    /// Record what one load resolved — the locator its config read
    /// declared, the files the codec selected, the guarded files' stats
    /// and the keys it installed — with nothing pending over it yet.
    pub(super) fn record_load(&self, loaded: LoadedFolder) {
        *self.loaded() = Some(loaded);
        self.pending().clear();
    }

    /// The pending set. Poison or not, every writer edits it whole.
    fn pending(&self) -> MutexGuard<'_, BTreeMap<i64, u64>> {
        self.state
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Record the nodes a commit wrote, once it landed at `commit_ts`;
    /// how many nodes are pending now. A commit the record's checkpoint
    /// already covers — a follower replaying past a checkpoint it observed
    /// first — leaves nothing pending.
    pub fn record(&self, touch: &FolderTouch, commit_ts: u64) -> usize {
        let covered = self
            .loaded()
            .as_ref()
            .is_some_and(|loaded| commit_ts <= loaded.checkpoint.ts);
        let mut pending = self.pending();
        if !covered {
            for &id in touch.nodes() {
                pending.insert(id, commit_ts);
            }
        }
        pending.len()
    }

    /// Record a WAL record replayed or followed at `commit_ts` onto
    /// `graph`, read before the record applies.
    fn record_replayed(
        &self,
        ops: &[RedoOp],
        commit_ts: u64,
        graph: &(impl GraphExport + ?Sized),
    ) -> Result<()> {
        if !self.checks_commits() {
            return Ok(());
        }
        let at = graph.commit_ts();
        let touch = FolderTouch::of(ops, |id| {
            graph.rel_at(id, at).map(|rel| (rel.start, rel.end))
        })?;
        self.record(&touch, commit_ts);
        Ok(())
    }

    /// Every node written since the last checkpoint, with `touch`'s.
    pub fn pending_with(&self, touch: &FolderTouch) -> BTreeSet<i64> {
        let mut nodes: BTreeSet<i64> = self.pending().keys().copied().collect();
        nodes.extend(touch.nodes());
        nodes
    }

    pub(super) fn pending_ids(&self) -> BTreeSet<i64> {
        self.pending().keys().copied().collect()
    }
}

impl StoreTarget {
    /// This target with its folder open — when it has one — forked over a
    /// fresh state: a reload loads, and replays the WAL, into the fork,
    /// so a refused reload leaves the state the store's commit gate and
    /// checkpoint read untouched ([`Self::adopt_folder`]).
    pub fn with_forked_folder(&self) -> Self {
        let mut forked = self.clone();
        forked.codec = self.codec.fork();
        forked
    }

    /// Install what a reload resolved in `forked`
    /// ([`Self::with_forked_folder`]) as this store's folder state, once
    /// the reloaded graph it describes serves. A no-op on every store but
    /// a folder store.
    pub fn adopt_folder(&self, forked: &StoreTarget) {
        if let (Some(open), Some(fork)) = (self.folder(), forked.folder()) {
            open.adopt(fork);
        }
    }

    /// Record a WAL record the open replays, or a follower applies, at
    /// `commit_ts` onto `graph` — read before the record applies — as
    /// pending writes (ADR-0837 §1): every record past the checkpoint is a
    /// commit the folder's files do not hold yet. A no-op on every store
    /// but a folder store whose codec checks commits; a record writing a
    /// relationship `graph` does not hold refuses, as its apply would.
    pub fn record_replayed(
        &self,
        ops: &[RedoOp],
        commit_ts: u64,
        graph: &(impl GraphExport + ?Sized),
    ) -> Result<()> {
        match self.folder() {
            Some(open) => open.record_replayed(ops, commit_ts, graph),
            None => Ok(()),
        }
    }
}

/// What a folder load keyed (ADR-0834 §4): the codec key of every node
/// it installed, by engine id, so a refusal names an element the way the
/// files do (ADR-0837). It returns, beside the snapshot, only with the
/// load of a codec whose loaded graph the open checks
/// ([`relate_model::folder_codec::CodecInfo::checks_loaded_graph`]; see
/// [`crate::ReadonlyStore::folder_keys`]).
#[derive(Debug)]
pub struct FolderKeys {
    codec: String,
    nodes: BTreeMap<i64, String>,
}

impl FolderKeys {
    pub(super) fn new(codec: &str, nodes: BTreeMap<i64, String>) -> Self {
        Self {
            codec: codec.to_string(),
            nodes,
        }
    }

    /// The codec the keys are spelled in.
    pub fn codec(&self) -> &str {
        &self.codec
    }

    /// The codec key the load installed node `id` under; `None` for a
    /// node no file holds (a WAL replay created it).
    pub fn key_of(&self, id: i64) -> Option<&str> {
        self.nodes.get(&id).map(String::as_str)
    }
}
