//! The folder codec host (ADR-0834, ADR-0877): a folder of files is the
//! snapshot of a live store, read and written through a [`FolderCodec`]
//! — the built-in markdown codec or any other, each served alike.
//!
//! The host owns everything that is not the format: the `.relate/`
//! sidecar, the stat-first and dirty-WAL guards, the copy-on-write
//! journal and the byte-identical skip ([`super::sidecar`]), the store's
//! exclusion list, the codec's views and its state. The codec speaks
//! keys; the host owns engine ids through the sidecar's key maps. The
//! store's own files — the store config and the committed ontology
//! (ADR-0837 §3) — are guarded beside the codec's, never its data; a
//! codec that asks for it receives the ontology, parsed from the bytes
//! the guarded walk read, on every call. The codec selects its files
//! from every walked path (ADR-0863): the load reads only the selected
//! ones, and they are the store's guarded set until the next load. The
//! encode half ([`encode`]) serves the checkpoint; the commit check
//! ([`check`]) asks the codec about the writes pending since it, over
//! only the files the codec names.

use std::borrow::Borrow;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;

use relate_core::{Error, Node, Relationship, Result};
use relate_engine_api::{CheckpointTheater, IndexDetailSpec, IndexKindSpec};
use relate_model::folder_codec::{
    CodecOntology, EncodeGraph, EncodeNode, EncodeRel, FolderCodec, FolderCodecError, FolderFile,
};

use super::committed_ontology::{read_committed, read_committed_guarded, CommittedOntology};
use super::convert::props_to_exchange;
use super::exclude::VaultExclusions;
use super::paths::{
    check_patch_path, check_write_path, fold_path, is_hidden_name, is_printable_name,
    is_reserved_root_file, PathRefusal,
};
use super::sidecar::{
    check_open_guard, file_name, pending_journal_paths, read_manifest_core, recover, FileStat,
    GuardedFiles, SidecarCodec, VaultWalk,
};
use super::{OpenTail, SnapshotCodecKind};
use crate::StoreTarget;

/// A folder store's error, naming the codec.
fn folder_error(codec: &str, message: impl Into<String>) -> Error {
    Error::storage(format!("folder codec '{codec}': {}", message.into()))
}

/// A codec call's failure as the engine's error — the one mapping of a
/// [`FolderCodecError`]: a refusal is the typed [`Error::CodecRefused`],
/// its kind kept; a transport failure names the codec and the step that
/// raised it before its words.
fn codec_failure(codec: &str, step: &str, error: FolderCodecError) -> Error {
    match error {
        FolderCodecError::Codec(refusal) => Error::codec_refused(codec, refusal),
        FolderCodecError::Transport(message) => folder_error(codec, format!("{step}: {message}")),
    }
}

/// An engine-side failure inside a folder step, with the codec and the
/// step before its message.
fn folder_context(codec: &str, step: impl fmt::Display, error: Error) -> Error {
    crate::storage_context(error, format_args!("folder codec '{codec}': {step}"))
}

/// A folder store's guarded class (ADR-0834 §6, ADR-0837 §3): the files
/// its codec selected (ADR-0863), plus the store's own files — the
/// store-reserved root files and the file the ontology locator names —
/// which the external-write guard covers but the codec never sees as
/// data and never patches; the codec's views beside them, never guarded;
/// all under the store's exclusion list (ADR-0804). The one class every
/// walk, guard, journal and refusal of the host consults.
pub(in crate::codec) struct FolderFiles<'a> {
    open: &'a FolderOpen,
    locator: Option<String>,
    selection: Selection,
    exclusions: Arc<VaultExclusions>,
}

/// Which walked files a folder class admits as the codec's.
enum Selection {
    /// Every file — the candidates the load offers the codec's `select`.
    Candidates,
    /// The files the codec selected.
    Chosen(Arc<BTreeSet<String>>),
}

impl<'a> FolderFiles<'a> {
    fn new(
        open: &'a FolderOpen,
        locator: Option<&str>,
        selection: Selection,
        exclusions: Arc<VaultExclusions>,
    ) -> Self {
        Self {
            open,
            locator: locator.map(str::to_owned),
            selection,
            exclusions,
        }
    }

    /// The folder store's guarded class as its last load or checkpoint
    /// resolved it. A target no load ran for refuses.
    fn of(open: &'a FolderOpen) -> Result<Self> {
        Ok(Self::over(open, &open.resolved()?))
    }

    /// The guarded class over `open` and what a load resolved.
    fn over(open: &'a FolderOpen, loaded: &LoadedFolder) -> Self {
        Self::new(
            open,
            loaded.locator.as_deref(),
            Selection::Chosen(Arc::clone(&loaded.selection)),
            Arc::clone(&loaded.exclusions),
        )
    }

    /// The store's guarded class as it stands: the one its last load or
    /// checkpoint resolved, or — on a store no load ran for (a fresh
    /// destination, a cold read) — [`Self::unloaded`]'s under the
    /// exclusion list `exclusions` answers, read only then.
    fn current(
        target: &StoreTarget,
        open: &'a FolderOpen,
        exclusions: impl FnOnce() -> Result<Vec<String>>,
    ) -> Result<Self> {
        match open.last_load() {
            Some(loaded) => Ok(Self::over(open, &loaded)),
            None => Self::unloaded(target, open, &exclusions()?),
        }
    }

    /// The guarded class of a store no load ran for — a fresh
    /// destination, or a cold read: every candidate the walk offers
    /// under `exclusions` once a pending journal recovered, as the codec
    /// selects it.
    fn unloaded(target: &StoreTarget, open: &'a FolderOpen, exclusions: &[String]) -> Result<Self> {
        let config = crate::store_config::read(target)?;
        let candidates = Self::new(
            open,
            config.ontology(),
            Selection::Candidates,
            Arc::new(VaultExclusions::of(exclusions)),
        );
        candidates.recover(target)?;
        candidates.selected(target)
    }

    /// The store's guarded class over its open: every file the codec
    /// selects, under no exclusion list — the codec tests' view of a
    /// store.
    #[cfg(test)]
    pub(in crate::codec) fn of_store(target: &'a StoreTarget) -> Self {
        let open = target.folder().expect("a folder store's target");
        Self::new(
            open,
            None,
            Selection::Candidates,
            Arc::new(VaultExclusions::none()),
        )
        .selected(target)
        .expect("the store's files select")
    }

    /// Every candidate `open`'s walk offers under `exclusions` — the
    /// walk tests' class.
    #[cfg(test)]
    pub(in crate::codec) fn candidates(open: &'a FolderOpen, exclusions: &[String]) -> Self {
        Self::new(
            open,
            None,
            Selection::Candidates,
            Arc::new(VaultExclusions::of(exclusions)),
        )
    }

    /// Recover the store's pending journal as a load does, before any
    /// selection — the codec tests' recovery.
    #[cfg(test)]
    pub(in crate::codec) fn recover_store(target: &'a StoreTarget) -> Result<()> {
        let open = target.folder().expect("a folder store's target");
        Self::new(
            open,
            None,
            Selection::Candidates,
            Arc::new(VaultExclusions::none()),
        )
        .recover(target)
    }

    /// The candidates' selection: every walked path offered to the
    /// codec's `select`.
    fn selected(self, target: &StoreTarget) -> Result<Self> {
        let candidates = self;
        let offered: Vec<String> = VaultWalk::new(&*target.vfs(), &candidates)
            .paths()?
            .into_iter()
            .map(|walked| walked.path)
            .filter(|path| !candidates.is_store_file(path))
            .collect();
        let ontology = candidates
            .for_codec(|| read_committed(&*target.vfs(), candidates.locator.as_deref()))?;
        let chosen = candidates.select(&offered, ontology.as_ref())?;
        Ok(Self {
            selection: Selection::Chosen(Arc::new(chosen)),
            ..candidates
        })
    }

    pub(in crate::codec) fn codec(&self) -> &'a dyn FolderCodec {
        self.open.codec()
    }

    pub(in crate::codec) fn name(&self) -> &'a str {
        &self.open.codec().info().name
    }

    /// The codec kind the store is: a markdown vault, or a folder store.
    pub(in crate::codec) fn kind(&self) -> SnapshotCodecKind {
        self.open.kind()
    }

    /// The store's noun in its refusals.
    pub(in crate::codec) fn noun(&self) -> &'static str {
        self.kind().store_noun()
    }

    /// The store's error, carrying `message`.
    pub(in crate::codec) fn error(&self, message: String) -> Error {
        folder_error(self.name(), message)
    }

    /// Whether a walked, store-relative path is guarded: one of the
    /// store's own files, or one of the codec's selection.
    pub(in crate::codec) fn admits(&self, path: &str) -> bool {
        self.is_store_file(path) || self.is_selected(path)
    }

    /// Whether a walked path is one of the codec's views.
    pub(in crate::codec) fn is_view(&self, path: &str) -> bool {
        !self.is_store_file(path) && self.codec().info().is_view(path)
    }

    /// Whether the walk enumerates hidden files.
    pub(in crate::codec) fn walks_hidden_files(&self) -> bool {
        self.codec().info().walks_hidden_files
    }

    /// Whether the walk refuses a guarded file's unprintable name: a
    /// candidate is only offered, and a selected one refuses after the
    /// selection ([`Self::select`]).
    pub(in crate::codec) fn guards_names(&self) -> bool {
        matches!(self.selection, Selection::Chosen(_))
    }

    /// The exclusion set the class walks under.
    pub(in crate::codec) fn exclusions(&self) -> &VaultExclusions {
        &self.exclusions
    }

    /// Whether `path` is one of the codec's selected files.
    fn is_selected(&self, path: &str) -> bool {
        match &self.selection {
            Selection::Candidates => !self.codec().info().is_view(path),
            Selection::Chosen(chosen) => chosen.contains(path),
        }
    }

    /// Recover a pending checkpoint journal (ADR-0406 §5). With an intent
    /// pending, the recovery walk admits this class's selection (none
    /// before the load selected) widened by every path the journal names
    /// — the intent's files and the pre-image's — so roll-forward needs
    /// the folder to match the intent exactly, a file it was to delete
    /// gone, exactly as a walk of every codec file would.
    fn recover(&self, target: &StoreTarget) -> Result<()> {
        let Some(mut paths) = pending_journal_paths(target, self)? else {
            return recover(target, self);
        };
        if let Selection::Chosen(chosen) = &self.selection {
            paths.extend(chosen.iter().cloned());
        }
        recover(
            target,
            &FolderFiles::new(
                self.open,
                self.locator.as_deref(),
                Selection::Chosen(Arc::new(paths)),
                Arc::clone(&self.exclusions),
            ),
        )
    }

    /// The codec's selection among `offered` (ADR-0863): a path it
    /// answers that was not offered refuses, as a protocol failure, and
    /// so does a selected name carrying a control byte — no patch could
    /// ever write it back.
    fn select(
        &self,
        offered: &[String],
        ontology: Option<&CodecOntology>,
    ) -> Result<BTreeSet<String>> {
        let name = self.name();
        let answered = self
            .codec()
            .select(offered, ontology)
            .map_err(|e| codec_failure(name, "select", e))?;
        let offered: BTreeSet<&str> = offered.iter().map(String::as_str).collect();
        if let Some(stray) = answered
            .iter()
            .find(|path| !offered.contains(path.as_str()))
        {
            return Err(folder_error(
                name,
                format!("select: the codec answered '{stray}', which the host did not offer"),
            ));
        }
        if let Some(path) = answered
            .iter()
            .find(|path| !is_printable_name(file_name(path)))
        {
            return Err(unprintable_name(self, path));
        }
        Ok(answered.into_iter().collect())
    }

    /// Whether `path` is one of the store's own files — the locator's
    /// file matched under the host's path fold, as the filesystem
    /// resolves it, like the reserved root files.
    pub(in crate::codec) fn is_store_file(&self, path: &str) -> bool {
        is_reserved_root_file(path)
            || self
                .locator
                .as_deref()
                .is_some_and(|locator| fold_path(locator) == fold_path(path))
    }

    /// The guarded files split once: the store's own files, and the
    /// codec's data files — the only ones the codec ever sees.
    fn split(&self, files: GuardedFiles) -> (GuardedFiles, Vec<FolderFile>) {
        let (store, data): (GuardedFiles, GuardedFiles) = files
            .into_iter()
            .partition(|(path, _)| self.is_store_file(path));
        let data = data
            .into_iter()
            .map(|(path, bytes)| FolderFile { path, bytes })
            .collect();
        (store, data)
    }

    /// The store's committed ontology, resolved and validated over the
    /// store files the guarded walk just read (ADR-0837 §3).
    fn committed(
        &self,
        target: &StoreTarget,
        store_files: &GuardedFiles,
    ) -> Result<Option<CommittedOntology>> {
        read_committed_guarded(&*target.vfs(), self.locator.as_deref(), store_files)
    }

    /// The committed ontology as the codec receives it — the one
    /// `wants_ontology` gate: only a codec that asks for it is handed
    /// it, and `committed` is resolved only then.
    fn for_codec<B: Borrow<CommittedOntology>>(
        &self,
        committed: impl FnOnce() -> Result<Option<B>>,
    ) -> Result<Option<CodecOntology>> {
        if !self.codec().info().wants_ontology {
            return Ok(None);
        }
        committed()?
            .map(|ontology| ontology.borrow().canonical_value().map(CodecOntology))
            .transpose()
    }

    /// The identity the sidecar records for this codec.
    fn identity(&self) -> SidecarCodec {
        SidecarCodec::of(self.codec().info())
    }
}

/// The refusal of a guarded file whose name carries a control byte.
pub(in crate::codec) fn unprintable_name(class: &FolderFiles<'_>, path: &str) -> Error {
    let noun = class.noun();
    class.error(format!(
        "{noun} entry {path} carries a control byte in its name; a {noun} holds printable names \
         only"
    ))
}

/// The folder open this store's open supplied. A store whose open
/// supplied none fails closed, naming the codec its sidecar records.
fn require_open(target: &StoreTarget) -> Result<&FolderOpen> {
    if let Some(open) = target.folder() {
        return Ok(open);
    }
    let recorded = read_manifest_core(target)?.map(|manifest| manifest.codec);
    Err(Error::storage(match recorded {
        Some(SidecarCodec::Folder(identity)) => format!(
            "the store is a folder store written by codec '{}'; open it with that codec",
            identity.name
        ),
        Some(SidecarCodec::Markdown) | None => {
            "a folder store opens only with a folder codec".to_string()
        }
    }))
}

/// The codec name a folder store's sidecar records (ADR-0834 §2), so a
/// host can resolve that codec when an open names none. `None` when `dir`
/// holds no supplied codec's sidecar.
#[cfg(not(target_arch = "wasm32"))]
pub fn recorded_folder_codec(dir: &std::path::Path) -> Result<Option<String>> {
    use super::sidecar::{probe_manifest_at, ManifestProbe, SidecarSpelling};
    Ok(match probe_manifest_at(dir, SidecarSpelling::Adopted)? {
        ManifestProbe::Sidecar {
            codec: SidecarCodec::Folder(identity),
            ..
        } => Some(identity.name),
        ManifestProbe::Sidecar {
            codec: SidecarCodec::Markdown,
            ..
        }
        | ManifestProbe::Absent
        | ManifestProbe::Other(_)
        | ManifestProbe::Unparseable(_) => None,
    })
}

/// The codec name the sidecar under `vfs`'s root records, the built-in
/// `markdown` among them, so an open can hold it against the codec the
/// store's config names. `None` when the root holds no parseable sidecar
/// at the adopted spelling.
pub fn recorded_codec_name(vfs: &dyn crate::vfs::Vfs) -> Result<Option<String>> {
    use super::sidecar::{probe_sidecar, ManifestProbe, SidecarSpelling};
    Ok(match probe_sidecar(vfs, SidecarSpelling::Adopted)? {
        ManifestProbe::Sidecar {
            codec: SidecarCodec::Folder(identity),
            ..
        } => Some(identity.name),
        ManifestProbe::Sidecar {
            codec: SidecarCodec::Markdown,
            ..
        } => Some(SnapshotCodecKind::Markdown.as_str().to_string()),
        ManifestProbe::Absent | ManifestProbe::Other(_) | ManifestProbe::Unparseable(_) => None,
    })
}

/// Whether a never-bootstrapped folder holds evidence of a store of
/// `target`'s codec (ADR-0807): committed ontology evidence, or a
/// visible file the codec selects anywhere under the root — asked of the
/// codec one directory at a time, so the probe stops at the first
/// directory holding one. Hidden entries are never evidence, nor are the
/// store's own files or the codec's views. The probe never follows a
/// symlink: one the codec selects counts as evidence, so the load's walk
/// surfaces its typed symlink refusal rather than the open falling
/// through to "not an existing database".
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn has_unbootstrapped_evidence(target: &StoreTarget) -> Result<bool> {
    use crate::vfs::VfsEntryKind;
    let codec = require_open(target)?.codec();
    let vfs = target.vfs();
    if super::committed_ontology::has_committed_ontology_evidence(&*vfs)? {
        return Ok(true);
    }
    let mut queue = std::collections::VecDeque::from([String::new()]);
    while let Some(dir) = queue.pop_front() {
        let mut offered = Vec::new();
        for entry in super::sidecar::visible_sorted_entries(&*vfs, &dir)? {
            match vfs.metadata(&entry)?.kind {
                VfsEntryKind::Dir => queue.push_back(entry),
                VfsEntryKind::File | VfsEntryKind::Symlink
                    if !is_reserved_root_file(&entry) && !codec.info().is_view(&entry) =>
                {
                    offered.push(entry);
                }
                VfsEntryKind::File | VfsEntryKind::Symlink | VfsEntryKind::Other => {}
            }
        }
        if offered.is_empty() {
            continue;
        }
        let selected = codec
            .select(&offered, None)
            .map_err(|e| codec_failure(&codec.info().name, "select", e))?;
        if !selected.is_empty() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The label → key-property pairs the store's codec names unique in the
/// state its sidecar records (ADR-0877): empty for a store with no
/// sidecar yet, and for every store that is no folder store.
pub fn recorded_implicit_keys(target: &StoreTarget) -> Result<BTreeMap<String, String>> {
    let Some(open) = target.folder() else {
        return Ok(BTreeMap::new());
    };
    let Some(manifest) = read_manifest_core(target)? else {
        return Ok(BTreeMap::new());
    };
    open.codec()
        .implicit_keys(&manifest.state)
        .map_err(|e| codec_failure(&open.codec().info().name, "implicit keys", e))
}

/// A sidecar another codec wrote refuses: its keys and files are that
/// codec's. `None` is a store with no sidecar yet.
fn check_identity(class: &FolderFiles<'_>, recorded: Option<&SidecarCodec>) -> Result<()> {
    match (recorded, class.identity()) {
        (None, _) | (Some(SidecarCodec::Markdown), SidecarCodec::Markdown) => Ok(()),
        (Some(SidecarCodec::Folder(recorded)), SidecarCodec::Folder(opening))
            if recorded.name == opening.name =>
        {
            Ok(())
        }
        (Some(SidecarCodec::Folder(recorded)), SidecarCodec::Folder(opening)) => {
            Err(Error::storage(format!(
                "the store is a folder store written by codec '{}', not '{}'",
                recorded.name, opening.name
            )))
        }
        // The sidecar readers refuse another codec kind's sidecar first.
        (Some(recorded), _) => Err(Error::internal(format!(
            "the folder sidecar reader admitted a {} sidecar for a {} store",
            recorded.kind(),
            class.kind()
        ))),
    }
}

/// The folder store's open tail: the dirty-WAL guard (ADR-0406 §5) over
/// the files and under the exclusion set the load resolved, then the
/// load's deferred re-baseline.
pub(crate) fn finish_open(target: &StoreTarget, tail: OpenTail) -> Result<()> {
    let class = FolderFiles::of(require_open(target)?)?;
    check_open_guard(target, &class, &tail.window)?;
    match tail.deferred {
        Some(action) => action.run(target),
        None => Ok(()),
    }
}

/// The folder store's snapshot bytes: the metadata-only sum over the
/// codec's files, under the exclusion set the sidecar records — read once,
/// by the cold reader, which accepts a legacy sidecar instead of refusing
/// it.
pub(crate) fn snapshot_data_bytes(target: &StoreTarget) -> Result<u64> {
    let sidecar = super::sidecar::read_manifest_cold(target)?;
    let class = FolderFiles::current(target, require_open(target)?, || {
        Ok(sidecar
            .as_ref()
            .map(|sidecar| sidecar.manifest.exclude.clone())
            .unwrap_or_default())
    })?;
    super::sidecar::snapshot_data_bytes(target, &class, sidecar.as_ref())
}

impl StoreTarget {
    /// Move a folder store's load record on to the sidecar the store's
    /// last checkpoint published — whichever writer published it — and
    /// drop the pending writes that checkpoint covers: the files, their
    /// guard stats and the node keys as that checkpoint left them, under
    /// the locator and exclusion list this session's load resolved. A
    /// follower's record stays at its own load while another writer
    /// checkpoints; its promotion to writer refreshes it here, so its
    /// commit checks and checkpoints read the folder as it stands. A
    /// no-op on every other store, and before any sidecar or load.
    pub fn refresh_folder(&self) -> Result<()> {
        let Some(open) = self.folder() else {
            return Ok(());
        };
        let (Some(last), Some(manifest)) = (open.last_load(), read_manifest_core(self)?) else {
            return Ok(());
        };
        let class = FolderFiles::over(open, &last);
        check_identity(&class, Some(&manifest.codec))?;
        let selection: BTreeSet<String> = manifest
            .files
            .keys()
            .filter(|path| !class.is_store_file(path))
            .cloned()
            .collect();
        let keys = manifest
            .node_ids
            .iter()
            .map(|(key, id)| (*id, key.clone()))
            .collect();
        let baseline = EncodeBaseline::for_manifest(&manifest);
        let ontology = class
            .for_codec(|| read_committed(&*self.vfs(), class.locator.as_deref()))?
            .map(Arc::new);
        open.record_checkpoint(LoadedFolder::new(
            &class,
            FolderCheckpoint {
                lsn: manifest.checkpoint_lsn,
                ts: manifest.commit_ts,
            },
            Arc::new(selection),
            manifest.files,
            keys,
            ontology,
            baseline,
        ));
        Ok(())
    }

    /// Follow the checkpoint the store published at `published_lsn` — a
    /// follower's every poll: once another writer's checkpoint moved past
    /// the one this store's folder record reflects, the record moves on to
    /// it ([`Self::refresh_folder`]), and the pending writes its cut
    /// covers drop, so a follower's pending set holds only what the
    /// files do not yet. A no-op on every other store.
    pub fn follow_checkpoint(&self, published_lsn: u64) -> Result<()> {
        match self.folder().and_then(FolderOpen::last_load) {
            Some(last) if published_lsn > last.checkpoint.lsn => self.refresh_folder(),
            _ => Ok(()),
        }
    }
}

/// The graph the codec encodes: every node with its id and the key the
/// sidecar holds for it, every relationship between node ids — each
/// property map in the exchange's persisted form, so a value no codec
/// can receive fails here, before the codec is called.
fn encode_graph(
    nodes: &[Node],
    rels: &[Relationship],
    keys: &BTreeMap<i64, String>,
) -> Result<EncodeGraph> {
    let nodes = nodes
        .iter()
        .map(|node| {
            Ok(EncodeNode {
                id: node.id,
                key: keys.get(&node.id).cloned(),
                labels: sorted_labels(node.labels()),
                props: props_to_exchange(node.properties())
                    .map_err(|e| crate::storage_context(e, format_args!("node {}", node.id)))?,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let rels = rels
        .iter()
        .map(|rel| {
            Ok(EncodeRel {
                id: rel.id,
                rel_type: rel.rel_type().to_string(),
                start: rel.start,
                end: rel.end,
                props: props_to_exchange(rel.properties()).map_err(|e| {
                    crate::storage_context(e, format_args!("relationship {}", rel.id))
                })?,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(EncodeGraph { nodes, rels })
}

/// One path a codec names — `role` spells it in a refusal (`encode: the
/// patch path`, `check: the needed path`): the family's patch-path rule,
/// then none of the store's own files.
fn check_codec_path(class: &FolderFiles<'_>, role: &str, path: &str) -> Result<()> {
    check_codec_path_with(class, role, path, check_patch_path)
}

/// [`check_codec_path`] for a path a patch writes — also enforces the
/// write-side path and component length budgets (ADR-0875).
fn check_codec_write_path(class: &FolderFiles<'_>, role: &str, path: &str) -> Result<()> {
    check_codec_path_with(class, role, path, check_write_path)
}

fn check_codec_path_with(
    class: &FolderFiles<'_>,
    role: &str,
    path: &str,
    check: fn(&str) -> std::result::Result<(), PathRefusal>,
) -> Result<()> {
    if let Err(reason) = check(path) {
        return Err(folder_error(
            class.name(),
            format!("{role} '{path}' is not a plain path inside the folder: {reason}"),
        ));
    }
    if class.is_store_file(path) {
        return Err(folder_error(
            class.name(),
            format!("{role} '{path}' is one of the store's own files"),
        ));
    }
    // A codec whose walk skips hidden files never writes one: the journal's
    // recovery enumerates staged files under the same scope.
    if !class.walks_hidden_files() && is_hidden_name(file_name(path)) {
        return Err(folder_error(
            class.name(),
            format!("{role} '{path}' is a hidden file, and the codec does not walk hidden files"),
        ));
    }
    Ok(())
}

fn vector_properties_of<'a>(
    index_names: impl IntoIterator<Item = &'a str>,
    theater: &CheckpointTheater,
) -> BTreeSet<(String, String)> {
    index_names
        .into_iter()
        .filter_map(|name| theater.index_detail(name))
        .flat_map(IndexDetailSpec::covered_pairs)
        .filter(|(_, _, kind)| *kind == IndexKindSpec::Vector)
        .map(|(label, property, _)| (label.to_owned(), property.to_owned()))
        .collect()
}

fn sorted_labels(labels: &[String]) -> Vec<String> {
    let mut labels = labels.to_vec();
    labels.sort();
    labels.dedup();
    labels
}
mod check;
mod encode;
mod identity;
mod load;
mod state;

pub use check::{check_commit, FolderTouch, PendingWrites};
pub(crate) use encode::checkpoint_at;
pub(crate) use load::load_with_checkpoint_lsn;
use state::{EncodeBaseline, FolderCheckpoint, LoadedFolder};
pub use state::{FolderKeys, FolderOpen};

#[cfg(test)]
mod tests;
