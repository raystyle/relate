//! Crash-image construction: replay a trace prefix into a volatile view and
//! a durable view of the store, then apply one [`Persistence`] choice.
//!
//! The model, stated once:
//!
//! - A file is an inode with durable bytes plus an ordered list of pending
//!   (unsynced) writes and resizes. `FileSync` and `Barrier` make an inode's
//!   pending operations durable.
//! - The namespace has a volatile view (every entry operation so far) and a
//!   durable view. An entry operation (`Create`, `Rename`, `Remove`,
//!   `RemoveTree`) stays pending until `DirSync` of its parent directory
//!   makes it durable (and, once it is durable, any earlier pending entry
//!   operation on the same file or the same target path is superseded). The default model is
//!   pessimistic: a cross-directory
//!   rename is durable only once both its source and its target directory
//!   have been synced after it (a same-directory rename needs that one
//!   directory), and a crash before then may leave it applied or not
//!   applied, both of which the enumeration covers. The opt-in
//!   [`CrashPolicy::journaling_optimistic`] profile makes either parent's
//!   sync enough. Under [`EntryDurability::FileSyncPersists`] a file sync
//!   also makes that file's own pending `Create` durable.
//! - Directories themselves are not modelled, only file entries; directory
//!   renames are refused ([`ImageError::UnmodelledRename`]).
//! - Events name files by path, so a handle that outlives a rename of its
//!   path is attributed to whatever file then holds the path.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use super::trace::VfsEvent;
use super::{CrashPolicy, EntryDurability, Persistence, RenameDurability};

/// The files a crash leaves behind: path to content.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CrashImage {
    files: BTreeMap<String, Vec<u8>>,
}

impl CrashImage {
    /// An image holding exactly `files`, each a path and its content.
    pub fn new(files: impl IntoIterator<Item = (String, Vec<u8>)>) -> Self {
        Self {
            files: files.into_iter().collect(),
        }
    }

    /// The content of the file at `path`, if the image holds it.
    pub fn file(&self, path: &str) -> Option<&[u8]> {
        self.files.get(path).map(Vec::as_slice)
    }

    /// Every file path in the image, sorted.
    pub fn paths(&self) -> Vec<&str> {
        self.files.keys().map(String::as_str).collect()
    }

    /// Every file as `(path, content)`, sorted by path.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &[u8])> {
        self.files
            .iter()
            .map(|(path, bytes)| (path.as_str(), bytes.as_slice()))
    }
}

/// Why an image could not be built from a trace and a choice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImageError {
    /// `at` is past the end of the trace.
    BeyondTrace { at: usize, len: usize },
    /// Event `index` names a file the namespace does not hold.
    MissingFile { index: usize, path: String },
    /// Event `index` creates a path the namespace already holds.
    AlreadyExists { index: usize, path: String },
    /// Event `index` renames something that is not a file entry (a
    /// directory rename is not modelled).
    UnmodelledRename { index: usize, from: String },
    /// Event `index` writes or resizes at an offset or length that does not
    /// fit in memory.
    OffsetOutOfRange { index: usize },
    /// A [`Persistence::Torn`] names an event that is not a pending write,
    /// an `at` that is not shorter than that write, or a write whose file
    /// owns no path in the power-loss image.
    BadTorn { write: usize, at: u64 },
    /// A [`Persistence::DirOrder`] keeps an event that is not a pending
    /// entry operation.
    BadKeep { index: usize },
    /// A [`Persistence::ZeroFill`] names a path the power-loss image lacks,
    /// or one whose pending operations leave it no longer than its synced
    /// bytes (there is no unsynced tail to zero).
    BadZeroFill { path: String },
}

impl std::fmt::Display for ImageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BeyondTrace { at, len } => {
                write!(f, "crash point {at} is past a {len}-event trace")
            }
            Self::MissingFile { index, path } => write!(f, "event {index}: no file at {path:?}"),
            Self::AlreadyExists { index, path } => {
                write!(f, "event {index}: {path:?} is created but already exists")
            }
            Self::UnmodelledRename { index, from } => {
                write!(
                    f,
                    "event {index}: rename of {from:?}, which is not a file entry"
                )
            }
            Self::OffsetOutOfRange { index } => {
                write!(f, "event {index}: offset or length does not fit in memory")
            }
            Self::BadTorn { write, at } => {
                write!(f, "event {write} is not a pending write torn at {at}")
            }
            Self::BadKeep { index } => write!(f, "event {index} is not a pending entry operation"),
            Self::BadZeroFill { path } => {
                write!(f, "no zero-fillable file {path:?} in the power-loss image")
            }
        }
    }
}

impl std::error::Error for ImageError {}

/// Build the image a crash after the first `at` events of `trace` leaves
/// behind, under persistence choice `p` and trusted-base `policy`. Pure: the
/// trace is the only input, so the same function serves every inner VFS.
///
/// ```
/// use relate_test_support::crash_vfs::{
///     crash_image, CrashPolicy, EntryDurability, Persistence, VfsEvent,
/// };
/// let trace = vec![
///     VfsEvent::Create { path: "f".into() },
///     VfsEvent::Write { path: "f".into(), off: 0, data: b"abc".to_vec() },
/// ];
/// let policy = CrashPolicy::pessimistic(EntryDurability::FileSyncPersists);
/// // A kill keeps everything written; a power loss keeps nothing unsynced.
/// let kill = crash_image(&trace, 2, &Persistence::Kill, &policy).unwrap();
/// assert_eq!(kill.file("f"), Some(&b"abc"[..]));
/// let loss = crash_image(&trace, 2, &Persistence::PowerLoss, &policy).unwrap();
/// assert!(loss.paths().is_empty());
/// ```
pub fn crash_image(
    trace: &[VfsEvent],
    at: usize,
    p: &Persistence,
    policy: &CrashPolicy,
) -> Result<CrashImage, ImageError> {
    Sim::replay(trace, at, policy)?.image(p)
}

type FileId = usize;

/// One unsynced change to a file's bytes, with its offsets already checked
/// to fit in memory.
#[derive(Clone, Debug)]
enum FileOp {
    Write { off: usize, data: Vec<u8> },
    SetLen(usize),
}

impl FileOp {
    /// A write of `data` at `off`, from trace event `index`.
    fn write(index: usize, off: u64, data: &[u8]) -> Result<Self, ImageError> {
        let off = usize::try_from(off)
            .ok()
            .filter(|off| off.checked_add(data.len()).is_some())
            .ok_or(ImageError::OffsetOutOfRange { index })?;
        Ok(FileOp::Write {
            off,
            data: data.to_vec(),
        })
    }

    /// A resize to `len`, from trace event `index`.
    fn set_len(index: usize, len: u64) -> Result<Self, ImageError> {
        usize::try_from(len)
            .map(FileOp::SetLen)
            .map_err(|_| ImageError::OffsetOutOfRange { index })
    }

    fn apply(&self, bytes: &mut Vec<u8>) {
        match self {
            FileOp::Write { off, data } => {
                let end = off + data.len();
                if bytes.len() < end {
                    bytes.resize(end, 0);
                }
                bytes[*off..end].copy_from_slice(data);
            }
            FileOp::SetLen(len) => bytes.resize(*len, 0),
        }
    }
}

#[derive(Default)]
struct Inode {
    durable: Vec<u8>,
    /// Unsynced operations, tagged with their trace index.
    pending: Vec<(usize, FileOp)>,
}

impl Inode {
    /// The bytes after applying every pending operation.
    fn folded(&self) -> Vec<u8> {
        self.folded_before(usize::MAX)
    }

    /// The bytes after applying the pending operations earlier than trace
    /// index `limit`.
    fn folded_before(&self, limit: usize) -> Vec<u8> {
        let mut bytes = self.durable.clone();
        for (_, op) in self.pending.iter().filter(|(index, _)| *index < limit) {
            op.apply(&mut bytes);
        }
        bytes
    }

    /// The length of the folded bytes when pending operations leave them
    /// longer than the synced bytes: the one rule for "has a zero-fillable
    /// unsynced tail".
    fn unsynced_tail(&self) -> Option<usize> {
        Some(self.folded_len()).filter(|len| *len > self.durable.len())
    }

    /// The length [`Inode::folded`] would have, without building the bytes.
    fn folded_len(&self) -> usize {
        self.pending
            .iter()
            .fold(self.durable.len(), |len, (_, op)| match op {
                FileOp::Write { off, data } => len.max(off + data.len()),
                FileOp::SetLen(new) => *new,
            })
    }
}

/// A directory entry operation awaiting its `DirSync`.
#[derive(Clone, Debug)]
enum DirOp {
    Create {
        path: String,
        id: FileId,
    },
    Rename {
        from: String,
        to: String,
        id: FileId,
    },
    Remove {
        path: String,
        id: FileId,
    },
    RemoveTree {
        path: String,
    },
}

/// Drop every entry of `ns` that names `id`: a durable entry operation on a
/// file moves or removes the file itself, so no stale entry for it survives
/// (an entry at the same path naming a different file is never touched).
fn evict(ns: &mut BTreeMap<String, FileId>, id: FileId) {
    ns.retain(|_, held| *held != id);
}

impl DirOp {
    fn apply(&self, ns: &mut BTreeMap<String, FileId>) {
        match self {
            DirOp::Create { path, id } => {
                ns.insert(path.clone(), *id);
            }
            DirOp::Rename { to, id, .. } => {
                evict(ns, *id);
                ns.insert(to.clone(), *id);
            }
            DirOp::Remove { id, .. } => evict(ns, *id),
            DirOp::RemoveTree { path } => ns.retain(|key, _| !under(path, key)),
        }
    }

    /// The directories whose sync makes this operation durable.
    fn parents(&self) -> BTreeSet<String> {
        match self {
            DirOp::Create { path, .. }
            | DirOp::Remove { path, .. }
            | DirOp::RemoveTree { path } => BTreeSet::from([parent(path)]),
            DirOp::Rename { from, to, .. } => BTreeSet::from([parent(from), parent(to)]),
        }
    }

    /// The file this operation acts on, if it names one.
    fn id(&self) -> Option<FileId> {
        match self {
            DirOp::Create { id, .. } | DirOp::Rename { id, .. } | DirOp::Remove { id, .. } => {
                Some(*id)
            }
            DirOp::RemoveTree { .. } => None,
        }
    }

    /// The path this operation leaves its effect at.
    fn target(&self) -> &str {
        match self {
            DirOp::Create { path, .. }
            | DirOp::Remove { path, .. }
            | DirOp::RemoveTree { path } => path,
            DirOp::Rename { to, .. } => to,
        }
    }

    /// What remains of the earlier pending operation `earlier` once this
    /// one is durable, if anything: nothing when this operation acts on the
    /// same file or a `RemoveTree` covers `earlier`'s target (a later
    /// directory sync cannot resurrect the entry); and when both only land at
    /// the same path, nothing of a create or removal but the source removal
    /// of a rename, so the older operation cannot overwrite the newer entry
    /// once its other parent syncs.
    fn survivor_of(&self, earlier: DirOp) -> Option<DirOp> {
        let same_file = self.id().is_some() && self.id() == earlier.id();
        let covered = matches!(self, DirOp::RemoveTree { path } if under(path, earlier.target()));
        if same_file || covered || self.target() != earlier.target() {
            return (!same_file && !covered).then_some(earlier);
        }
        match earlier {
            DirOp::Rename { from, id, .. } => Some(DirOp::Remove { path: from, id }),
            DirOp::Create { .. } | DirOp::Remove { .. } | DirOp::RemoveTree { .. } => None,
        }
    }

    fn is_rename(&self) -> bool {
        match self {
            DirOp::Rename { .. } => true,
            DirOp::Create { .. } | DirOp::Remove { .. } | DirOp::RemoveTree { .. } => false,
        }
    }

    /// Whether this operation is the `Create` of file `file`.
    fn creates_entry_of(&self, file: FileId) -> bool {
        match self {
            DirOp::Create { id, .. } => *id == file,
            DirOp::Rename { .. } | DirOp::Remove { .. } | DirOp::RemoveTree { .. } => false,
        }
    }
}

/// An entry operation and the directory syncs still owed before it is durable.
struct PendingDir {
    index: usize,
    op: DirOp,
    /// The parent directories whose sync has not yet followed this operation.
    awaiting: BTreeSet<String>,
}

impl PendingDir {
    fn new(index: usize, op: DirOp) -> Self {
        let awaiting = op.parents();
        Self {
            index,
            op,
            awaiting,
        }
    }

    /// Record a sync of `dir` after this operation; whether the operation is
    /// now durable under `durability`.
    fn synced(&mut self, dir: &str, durability: RenameDurability) -> bool {
        let listed = self.awaiting.remove(dir);
        durability.satisfied(listed, self.awaiting.len())
    }
}

/// The one path normal form the trace uses: no leading, trailing or
/// repeated slash and no `.` segment, so `a//b`, `./a/b` and `a/b/` all name
/// the inode `a/b`. A path that is already canonical is borrowed.
pub(super) fn norm(path: &str) -> Cow<'_, str> {
    let named = |seg: &&str| !seg.is_empty() && *seg != ".";
    if path.is_empty() || path.split('/').all(|seg| named(&seg)) {
        return Cow::Borrowed(path);
    }
    Cow::Owned(path.split('/').filter(named).collect::<Vec<_>>().join("/"))
}

/// The directory holding the canonical `path` (`""` for the root).
fn parent(path: &str) -> String {
    path.rsplit_once('/').map_or("", |(dir, _)| dir).to_owned()
}

/// Each directory above `path`, nearest first, ending with `""`.
pub(super) fn ancestors(path: &str) -> impl Iterator<Item = String> {
    let first = parent(&norm(path));
    std::iter::successors(Some(first), |dir| (!dir.is_empty()).then(|| parent(dir)))
}

/// Whether the canonical `key` is the canonical `root` or lies beneath it
/// (`""` is everything).
fn under(root: &str, key: &str) -> bool {
    root.is_empty()
        || key == root
        || key
            .strip_prefix(root)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// The replayed state of a trace prefix.
pub(super) struct Sim {
    policy: CrashPolicy,
    inodes: Vec<Inode>,
    volatile: BTreeMap<String, FileId>,
    durable: BTreeMap<String, FileId>,
    dir_pending: Vec<PendingDir>,
}

impl Sim {
    pub(super) fn replay(
        trace: &[VfsEvent],
        at: usize,
        policy: &CrashPolicy,
    ) -> Result<Self, ImageError> {
        if at > trace.len() {
            return Err(ImageError::BeyondTrace {
                at,
                len: trace.len(),
            });
        }
        let mut sim = Sim {
            policy: *policy,
            inodes: Vec::new(),
            volatile: BTreeMap::new(),
            durable: BTreeMap::new(),
            dir_pending: Vec::new(),
        };
        for (index, event) in trace[..at].iter().enumerate() {
            sim.step(index, event)?;
        }
        Ok(sim)
    }

    fn lookup(&self, index: usize, path: &str) -> Result<FileId, ImageError> {
        self.volatile
            .get(&*norm(path))
            .copied()
            .ok_or_else(|| ImageError::MissingFile {
                index,
                path: path.to_owned(),
            })
    }

    /// Apply an entry operation to the volatile namespace and queue it for
    /// its directory sync: the one place an operation's effect is stated
    /// ([`DirOp::apply`]).
    fn enqueue(&mut self, index: usize, op: DirOp) {
        op.apply(&mut self.volatile);
        self.dir_pending.push(PendingDir::new(index, op));
    }

    fn step(&mut self, index: usize, event: &VfsEvent) -> Result<(), ImageError> {
        match event {
            VfsEvent::Create { path } => {
                let path = norm(path).into_owned();
                if self.volatile.contains_key(&path) {
                    return Err(ImageError::AlreadyExists { index, path });
                }
                let id = self.inodes.len();
                self.inodes.push(Inode::default());
                self.enqueue(index, DirOp::Create { path, id });
            }
            VfsEvent::Write { path, off, data } => {
                let id = self.lookup(index, path)?;
                let op = FileOp::write(index, *off, data)?;
                self.inodes[id].pending.push((index, op));
            }
            VfsEvent::SetLen { path, len } => {
                let id = self.lookup(index, path)?;
                let op = FileOp::set_len(index, *len)?;
                self.inodes[id].pending.push((index, op));
            }
            VfsEvent::FileSync { path } | VfsEvent::Barrier { path } => {
                let id = self.lookup(index, path)?;
                self.sync_file(id);
            }
            VfsEvent::Rename { from, to } => {
                let from = norm(from).into_owned();
                let to = norm(to).into_owned();
                let Some(&id) = self.volatile.get(&from) else {
                    return Err(ImageError::UnmodelledRename { index, from });
                };
                self.enqueue(index, DirOp::Rename { from, to, id });
            }
            VfsEvent::Remove { path } => {
                let id = self.lookup(index, path)?;
                let path = norm(path).into_owned();
                self.enqueue(index, DirOp::Remove { path, id });
            }
            VfsEvent::RemoveTree { path } => {
                let path = norm(path).into_owned();
                self.enqueue(index, DirOp::RemoveTree { path });
            }
            VfsEvent::DirSync { dir } => self.sync_dir(&norm(dir)),
            VfsEvent::Mark(_) => {}
        }
        Ok(())
    }

    /// A sync of `dir`: every pending entry operation that is now durable
    /// reaches the durable namespace, in trace order, and supersedes the
    /// earlier pending operations on the same file.
    fn sync_dir(&mut self, dir: &str) {
        let durability = self.policy.rename_durability;
        let mut rest: Vec<PendingDir> = Vec::new();
        for mut pending in std::mem::take(&mut self.dir_pending) {
            if pending.synced(dir, durability) {
                pending.op.apply(&mut self.durable);
                rest = rest
                    .into_iter()
                    .filter_map(|earlier| {
                        let op = pending.op.survivor_of(earlier.op)?;
                        Some(PendingDir { op, ..earlier })
                    })
                    .collect();
            } else {
                rest.push(pending);
            }
        }
        self.dir_pending = rest;
    }

    fn sync_file(&mut self, id: FileId) {
        let inode = &mut self.inodes[id];
        for (_, op) in std::mem::take(&mut inode.pending) {
            op.apply(&mut inode.durable);
        }
        match self.policy.entry_durability {
            EntryDurability::DirSyncOnly => {}
            EntryDurability::FileSyncPersists => {
                let (own, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut self.dir_pending)
                    .into_iter()
                    .partition(|pending| pending.op.creates_entry_of(id));
                self.dir_pending = rest;
                for pending in own {
                    pending.op.apply(&mut self.durable);
                }
            }
        }
    }

    /// Whether file `id` owns a path in the power-loss image: the one rule
    /// both the enumeration of torn writes and their refusal follow.
    fn is_durable(&self, id: FileId) -> bool {
        self.durable.values().any(|held| *held == id)
    }

    /// Pending write events whose file is visible in the power-loss image,
    /// as `(event index, write length)`, in trace order.
    pub(super) fn reachable_pending_writes(&self) -> Vec<(usize, u64)> {
        let mut writes: Vec<(usize, u64)> = Vec::new();
        for id in self.durable.values() {
            for (index, op) in &self.inodes[*id].pending {
                if let FileOp::Write { data, .. } = op {
                    writes.push((*index, data.len() as u64));
                }
            }
        }
        writes.sort_unstable();
        writes.dedup();
        writes
    }

    /// Trace indices of the entry operations still pending.
    pub(super) fn pending_dir_ops(&self) -> Vec<usize> {
        self.dir_pending
            .iter()
            .map(|pending| pending.index)
            .collect()
    }

    /// Trace indices of the pending entry operations that are renames: each
    /// is a change that may or may not have reached the disk.
    pub(super) fn pending_rename_ops(&self) -> Vec<usize> {
        self.dir_pending
            .iter()
            .filter(|pending| pending.op.is_rename())
            .map(|pending| pending.index)
            .collect()
    }

    /// Paths in the power-loss image whose file is longer unsynced than
    /// synced: where a zero-filled tail could surface.
    pub(super) fn zero_fill_candidates(&self) -> Vec<String> {
        self.durable
            .iter()
            .filter(|(_, id)| self.inodes[**id].unsynced_tail().is_some())
            .map(|(path, _)| path.clone())
            .collect()
    }

    fn render(
        &self,
        ns: &BTreeMap<String, FileId>,
        content: impl Fn(FileId) -> Vec<u8>,
    ) -> CrashImage {
        CrashImage::new(ns.iter().map(|(path, id)| (path.clone(), content(*id))))
    }

    /// The power-loss image with file `id`'s bytes replaced by `bytes`.
    fn power_loss_with(&self, id: FileId, bytes: Vec<u8>) -> CrashImage {
        self.render(&self.durable, |file| {
            if file == id {
                bytes.clone()
            } else {
                self.inodes[file].durable.clone()
            }
        })
    }

    fn image(&self, p: &Persistence) -> Result<CrashImage, ImageError> {
        let durable_bytes = |id: FileId| self.inodes[id].durable.clone();
        match p {
            Persistence::Kill => Ok(self.render(&self.volatile, |id| self.inodes[id].folded())),
            Persistence::PowerLoss => Ok(self.render(&self.durable, durable_bytes)),
            Persistence::Torn { write, at } => {
                let bad = || ImageError::BadTorn {
                    write: *write,
                    at: *at,
                };
                let (id, off, data) = self
                    .inodes
                    .iter()
                    .enumerate()
                    .find_map(|(id, inode)| {
                        inode.pending.iter().find_map(|(index, op)| match op {
                            FileOp::Write { off, data } if index == write => Some((id, *off, data)),
                            _ => None,
                        })
                    })
                    .ok_or_else(bad)?;
                if *at >= data.len() as u64 || !self.is_durable(id) {
                    return Err(bad());
                }
                let mut bytes = self.inodes[id].folded_before(*write);
                FileOp::Write {
                    off,
                    data: data[..*at as usize].to_vec(),
                }
                .apply(&mut bytes);
                Ok(self.power_loss_with(id, bytes))
            }
            Persistence::DirOrder { keep } => {
                let mut ns = self.durable.clone();
                let mut kept: Vec<&PendingDir> = Vec::new();
                for index in keep {
                    let pending = self
                        .dir_pending
                        .iter()
                        .find(|pending| pending.index == *index)
                        .ok_or(ImageError::BadKeep { index: *index })?;
                    kept.push(pending);
                }
                kept.sort_by_key(|pending| pending.index);
                for pending in kept {
                    pending.op.apply(&mut ns);
                }
                Ok(self.render(&ns, durable_bytes))
            }
            Persistence::ZeroFill { path } => {
                let bad = || ImageError::BadZeroFill { path: path.clone() };
                let id = *self.durable.get(&*norm(path)).ok_or_else(bad)?;
                let inode = &self.inodes[id];
                let len = inode.unsynced_tail().ok_or_else(bad)?;
                let mut bytes = inode.durable.clone();
                bytes.resize(len, 0);
                Ok(self.power_loss_with(id, bytes))
            }
        }
    }
}
