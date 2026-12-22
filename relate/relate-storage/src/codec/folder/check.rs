//! The folder store's commit check (ADR-0837 §1): before a commit's WAL
//! append, a [`RefusalPoint::Commit`](relate_model::folder_codec::RefusalPoint)
//! codec judges what the commits since the last checkpoint leave of the
//! nodes they wrote — never the whole store. The host guards the store's
//! own files, reads and guards only the files the codec names, and holds
//! the folder's I/O for the whole check, so a checkpoint's apply never
//! interleaves with its reads.

use std::collections::{BTreeMap, BTreeSet};

use relate_core::tokens::WorkspaceCharge;
use relate_core::{CancelToken, Error, Node, Relationship, Result};
use relate_engine_api::{RedoOp, WriteTarget};
use relate_model::folder_codec::{CheckAnswer, EncodeGraph, FolderFile, GraphDelta, NodeKey};

use super::{
    check_codec_path, codec_failure, encode_graph, folder_error, require_open, FolderFiles,
    LoadedFolder,
};
use crate::codec::paths::{fold_path, RESERVED_ROOT_FILES};
use crate::codec::sidecar::{changed_while_open_at_lsn, DriftSummary, FileStat};
use crate::vfs::read_to_vec;
use crate::StoreTarget;

/// How many times one commit's check may call the codec: the first call
/// and the calls its `need` answers ask for.
const MAX_CHECK_CALLS: usize = 4;

/// How a refusal names a path the codec needs.
const NEEDED_PATH: &str = "check: the needed path";

/// The nodes one commit writes (ADR-0837 §1): every node it creates,
/// deletes or changes, and both ends of every relationship it creates,
/// deletes or changes.
#[derive(Debug, Default)]
pub struct FolderTouch {
    nodes: BTreeSet<i64>,
}

impl FolderTouch {
    /// The nodes `ops` write. `ends` answers a relationship's ends in the
    /// state the ops apply over; a relationship the ops themselves create
    /// names its ends at its creation, so `ends` is asked only of the
    /// others — and one it cannot answer refuses, never dropping the
    /// nodes it touches.
    pub fn of(ops: &[RedoOp], ends: impl Fn(i64) -> Option<(i64, i64)>) -> Result<Self> {
        let mut nodes = BTreeSet::new();
        let mut created = BTreeSet::new();
        for op in ops {
            match op.write_target() {
                WriteTarget::CreatedNode(id)
                | WriteTarget::DeletedNode(id)
                | WriteTarget::MutatedNode(id) => {
                    nodes.insert(id);
                }
                WriteTarget::CreatedRel { id, start, end } => {
                    created.insert(id);
                    nodes.extend([start, end]);
                }
                WriteTarget::DeletedRel(id) | WriteTarget::MutatedRel(id) => {
                    if created.contains(&id) {
                        continue;
                    }
                    let (start, end) = ends(id).ok_or_else(|| {
                        Error::internal(format!(
                            "relationship {id} is written but the state it is written over \
                             does not hold it"
                        ))
                    })?;
                    nodes.extend([start, end]);
                }
                WriteTarget::CreateIndex { .. }
                | WriteTarget::DropIndex { .. }
                | WriteTarget::CreateConstraint { .. }
                | WriteTarget::DropConstraint { .. }
                | WriteTarget::CatalogMeta
                | WriteTarget::PullIdentity
                | WriteTarget::Ontology => {}
            }
        }
        Ok(Self { nodes })
    }

    pub fn nodes(&self) -> impl Iterator<Item = &i64> {
        self.nodes.iter()
    }
}

/// What a commit leaves of the nodes written since the last checkpoint
/// ([`super::FolderOpen::pending_with`]): the live ones as they stand
/// once it lands, every relationship at them, and the ids of the ones
/// it no longer holds.
pub struct PendingWrites<'a> {
    pub nodes: &'a [Node],
    pub rels: &'a [Relationship],
    pub deleted: &'a [i64],
}

/// Check one commit's pending writes against the folder codec, writing
/// nothing: the store's own files must match the last checkpoint, the
/// codec is asked about the delta ([`GraphDelta`]) and, while it answers
/// `need`, called again with the files it named — each selected one read
/// and guarded, an unselected one handed over only when the folder does
/// not hold it. A refusal is the codec's
/// [`Error::CodecRefused`](relate_core::Error::CodecRefused); a guarded
/// file changed on disk, or an answer outside the protocol, refuses as
/// the folder's. The wait for the folder's I/O — a checkpoint's apply may
/// hold it — stops on `cancel`, the commit's token. Every file the check
/// reads grows `charge`, the commit's workspace charge (ADR-0463), by its
/// recorded size before it is read.
pub fn check_commit(
    target: &StoreTarget,
    writes: &PendingWrites<'_>,
    cancel: &CancelToken,
    charge: &mut WorkspaceCharge,
) -> Result<()> {
    let open = require_open(target)?;
    let _io = open.hold_io(Some(cancel))?;
    let loaded = open.resolved()?;
    let class = FolderFiles::over(open, &loaded);
    guard_store_files(
        target,
        &class,
        &loaded.store_stats,
        loaded.checkpoint.lsn,
        charge,
    )?;
    let ontology = loaded.ontology.as_deref();
    let delta = delta(&loaded.keys, writes)?;
    let mut needed = Needed::default();
    for _ in 0..MAX_CHECK_CALLS {
        let answer = class
            .codec()
            .check(&needed.paths, &needed.files, &delta, ontology)
            .map_err(|e| codec_failure(class.name(), "check", e))?;
        match answer {
            CheckAnswer::Admit => return Ok(()),
            CheckAnswer::Need(paths) => needed.read(target, &class, &loaded, paths, charge)?,
        }
    }
    Err(folder_error(
        class.name(),
        format!("check: the codec still needed files after {MAX_CHECK_CALLS} calls"),
    ))
}

/// The store's own files, read and matched against `recorded`, their
/// stats as the last checkpoint left them: every recorded one unchanged,
/// and no reserved root file or locator file it did not record now
/// present.
fn guard_store_files(
    target: &StoreTarget,
    class: &FolderFiles<'_>,
    recorded: &BTreeMap<String, FileStat>,
    checkpoint_lsn: u64,
    charge: &mut WorkspaceCharge,
) -> Result<()> {
    let mut folded = BTreeSet::new();
    for (path, stat) in recorded {
        let _ = read_unchanged(target, class, path, stat, checkpoint_lsn, charge)?;
        folded.insert(fold_path(path));
    }
    let vfs = target.vfs();
    let unrecorded = RESERVED_ROOT_FILES
        .into_iter()
        .chain(class.locator.as_deref())
        .filter(|path| !folded.contains(&fold_path(path)));
    for path in unrecorded {
        if vfs.exists(path)? {
            return Err(changed_while_open_at_lsn(
                target,
                class,
                &DriftSummary::added(path),
                checkpoint_lsn,
            )?);
        }
    }
    Ok(())
}

/// A guarded file's bytes, read and matched against `stat`, its stat as
/// the last checkpoint left it: a file gone or changed since is a change
/// on disk. Its recorded size grows `charge` before the read.
fn read_unchanged(
    target: &StoreTarget,
    class: &FolderFiles<'_>,
    path: &str,
    stat: &FileStat,
    checkpoint_lsn: u64,
    charge: &mut WorkspaceCharge,
) -> Result<Vec<u8>> {
    let vfs = target.vfs();
    if !vfs.exists(path)? {
        return Err(changed_while_open_at_lsn(
            target,
            class,
            &DriftSummary::deleted(path),
            checkpoint_lsn,
        )?);
    }
    charge.grow(stat.len)?;
    let bytes = read_to_vec(&*vfs, path)?;
    if stat.differs_from(&bytes) {
        return Err(changed_while_open_at_lsn(
            target,
            class,
            &DriftSummary::modified(path),
            checkpoint_lsn,
        )?);
    }
    Ok(bytes)
}

/// The delta the codec judges: the pending nodes and their relationships
/// in the exchange's form, keyed as the last checkpoint left them, the
/// key of every relationship end that is not pending (unwritten since the
/// checkpoint, so keyed), and the key of every deleted node the folder
/// holds — a node created and deleted since the checkpoint has no key
/// and no file, so the folder never held it.
fn delta(keys: &BTreeMap<i64, String>, writes: &PendingWrites<'_>) -> Result<GraphDelta> {
    let EncodeGraph { nodes, rels } = encode_graph(writes.nodes, writes.rels, keys)?;
    let written: BTreeSet<i64> = nodes.iter().map(|node| node.id).collect();
    let mut endpoints = BTreeMap::new();
    for id in rels.iter().flat_map(|rel| [rel.start, rel.end]) {
        if written.contains(&id) || endpoints.contains_key(&id) {
            continue;
        }
        let key = keys.get(&id).ok_or_else(|| {
            Error::internal(format!(
                "node {id} ends a pending relationship but is neither pending nor keyed"
            ))
        })?;
        endpoints.insert(id, key.clone());
    }
    let deleted = writes
        .deleted
        .iter()
        .filter_map(|id| {
            keys.get(id).map(|key| NodeKey {
                id: *id,
                key: key.clone(),
            })
        })
        .collect();
    Ok(GraphDelta {
        nodes,
        rels,
        endpoints: endpoints
            .into_iter()
            .map(|(id, key)| NodeKey { id, key })
            .collect(),
        deleted,
    })
}

/// The paths a codec asked for so far, and the files among them the
/// folder holds.
#[derive(Default)]
struct Needed {
    paths: Vec<String>,
    asked: BTreeSet<String>,
    files: Vec<FolderFile>,
}

impl Needed {
    /// Read the paths one `need` answer names: a selected file is read
    /// and must match its recorded stat; an unselected path must not be
    /// a file of the folder (one the load did not read is a change on
    /// disk). Every path must be new, plain and none of the store's own.
    fn read(
        &mut self,
        target: &StoreTarget,
        class: &FolderFiles<'_>,
        loaded: &LoadedFolder,
        paths: Vec<String>,
        charge: &mut WorkspaceCharge,
    ) -> Result<()> {
        let name = class.name();
        if paths.is_empty() {
            return Err(folder_error(name, "check: the codec needed no path"));
        }
        for path in paths {
            if !self.asked.insert(path.clone()) {
                return Err(folder_error(
                    name,
                    format!("check: the codec needed '{path}' again"),
                ));
            }
            check_codec_path(class, NEEDED_PATH, &path)?;
            match loaded.stats.get(&path) {
                Some(stat) => self.files.push(FolderFile {
                    path: path.clone(),
                    bytes: read_unchanged(
                        target,
                        class,
                        &path,
                        stat,
                        loaded.checkpoint.lsn,
                        charge,
                    )?,
                }),
                None if target.vfs().exists(&path)? => {
                    return Err(folder_error(
                        name,
                        format!(
                            "check: the codec needs '{path}', which the folder holds but the \
                             load did not read; the folder changed on disk while the database \
                             was open; close the database, let your edits in, and reopen"
                        ),
                    ));
                }
                None => {}
            }
            self.paths.push(path);
        }
        Ok(())
    }
}
