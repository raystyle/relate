//! The guarded-file walk (ADR-0406 §4, ADR-0834 §6): the walked models
//! and the guard stats — plus the shared `vault_matches` predicate and
//! its stat-first form. The traversal half (the `VaultWalk` context and
//! its machinery) lives in `walk`; the byte-fetching half — the serial
//! and striped read pass — lives in [`read`].
//!
//! Every walk runs under its class's exclusion set
//! ([`crate::codec::exclude::VaultExclusions`], ADR-0804): an excluded path —
//! file or directory — is not store content to the engine, skipped
//! before the walk stats it, exactly like a hidden entry, and a
//! directory excluded here is never descended into. Which files the
//! walk guards — and which it enumerates at all — is the store's
//! [`FolderFiles`](crate::codec::folder::FolderFiles).

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fmt;

use super::manifest::{FileStat, SidecarManifest};
use crate::codec::folder::FolderFiles;
use crate::vfs::{read_to_vec, Vfs, VfsMeta};
use relate_core::{escape_unsafe_output, Result};

mod walk;

#[cfg(not(target_arch = "wasm32"))]
pub(in crate::codec) use walk::visible_sorted_entries;
pub(in crate::codec) use walk::{engine_entries, VaultWalk};

/// One walked guarded entry: its path and the stat the walk's own
/// metadata fetch captured — the bytes-free shape the walk context's
/// [`vault`](VaultWalk::vault) read passes over. Clone: the read pass
/// carries each walked entry into its [`VaultFile`] by clone, so the
/// model's field list lives in this one home.
#[derive(Clone)]
pub(in crate::codec) struct WalkedPath {
    pub(in crate::codec) path: String,
    /// The entry's stat as the walk saw it — length, mtime, shape —
    /// carried so the guard's stat-first comparison (ADR-0406 §5)
    /// consults the walk's own fetch instead of a second stat pass.
    pub(in crate::codec) meta: VfsMeta,
}

/// One guarded file: the walked entry (path and stat — the walked
/// model's one field list) plus its bytes.
pub(in crate::codec) struct VaultFile {
    pub(in crate::codec) walked: WalkedPath,
    pub(in crate::codec) bytes: Vec<u8>,
}

/// The walk's byte-fetching half — the serial and striped read pass
/// (ADR-0406 §4); the family re-exports the pass and its test seams.
pub(super) mod read;

/// The path's final segment — the whole path at the store root.
pub(in crate::codec) fn file_name(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, name)| name)
}

/// Whether `manifest` guards the walked `path` — the one reading of
/// the sidecar's guard scope both guard predicates consult: every
/// walked file, or, for a sidecar that does not guard the store's own
/// files (a markdown sidecar an older engine wrote, ADR-0877), the
/// codec's files alone.
fn guarded_by(manifest: &SidecarManifest, class: &FolderFiles<'_>, path: &str) -> bool {
    manifest.guards_store_files || !class.is_store_file(path)
}

pub(in crate::codec) const DRIFT_PATH_CAP: usize = 5;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::codec) struct Bucket {
    pub(in crate::codec) paths: Vec<String>,
    pub(in crate::codec) more: usize,
}

impl Bucket {
    pub(in crate::codec) fn is_empty(&self) -> bool {
        self.paths.is_empty()
    }

    fn is_full(&self) -> bool {
        self.paths.len() >= DRIFT_PATH_CAP
    }

    fn single(path: impl Into<String>) -> Self {
        Self {
            paths: vec![path.into()],
            more: 0,
        }
    }

    fn push(&mut self, path: &str) {
        if self.paths.len() < DRIFT_PATH_CAP {
            self.paths.push(path.to_owned());
        } else {
            self.more += 1;
        }
    }

    fn write(
        &self,
        f: &mut fmt::Formatter<'_>,
        label: &str,
        truncated: bool,
        first: &mut bool,
    ) -> fmt::Result {
        if self.paths.is_empty() {
            return Ok(());
        }
        if !*first {
            f.write_str("; ")?;
        }
        *first = false;
        write!(f, "{label}: ")?;
        for (i, path) in self.paths.iter().enumerate() {
            if i > 0 {
                f.write_str(", ")?;
            }
            f.write_str(&escape_unsafe_output(path))?;
        }
        if truncated {
            f.write_str(" (+more)")?;
        } else if self.more > 0 {
            write!(f, " (+{} more)", self.more)?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::codec) struct DriftSummary {
    pub(in crate::codec) added: Bucket,
    pub(in crate::codec) modified: Bucket,
    pub(in crate::codec) deleted: Bucket,
    pub(in crate::codec) truncated_scan: bool,
}

impl DriftSummary {
    pub(in crate::codec) fn is_empty(&self) -> bool {
        self.added.is_empty() && self.modified.is_empty() && self.deleted.is_empty()
    }

    pub(in crate::codec) fn added(path: impl Into<String>) -> Self {
        Self {
            added: Bucket::single(path),
            ..Self::default()
        }
    }

    pub(in crate::codec) fn modified(path: impl Into<String>) -> Self {
        Self {
            modified: Bucket::single(path),
            ..Self::default()
        }
    }

    pub(in crate::codec) fn deleted(path: impl Into<String>) -> Self {
        Self {
            deleted: Bucket::single(path),
            ..Self::default()
        }
    }
}

impl fmt::Display for DriftSummary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut first = true;
        self.added.write(f, "added", false, &mut first)?;
        self.modified
            .write(f, "modified", self.truncated_scan, &mut first)?;
        self.deleted.write(f, "deleted", false, &mut first)?;
        Ok(())
    }
}

enum EntryDiff {
    Unchanged,
    Modified,
}

fn drift_merge<'a, A, E>(
    actual: impl IntoIterator<Item = (&'a str, A)>,
    manifest: &SidecarManifest,
    class: &FolderFiles<'_>,
    mut check_equal: impl FnMut(&str, A, &FileStat) -> std::result::Result<EntryDiff, E>,
) -> std::result::Result<DriftSummary, E> {
    let mut drift = DriftSummary::default();
    let mut actual = actual
        .into_iter()
        .filter(|(path, _)| guarded_by(manifest, class, path))
        .peekable();
    let mut expected = manifest.files.iter().peekable();
    loop {
        let ord = match (actual.peek(), expected.peek()) {
            (Some((a_path, _)), Some((e_path, _))) => (*a_path).cmp(e_path.as_str()),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => break,
        };
        match ord {
            Ordering::Less => {
                let (a_path, _) = actual.next().expect("peeked actual entry");
                drift.added.push(a_path);
            }
            Ordering::Greater => {
                let (e_path, _) = expected.next().expect("peeked expected entry");
                drift.deleted.push(e_path);
            }
            Ordering::Equal => {
                let (a_path, a_val) = actual.next().expect("peeked actual entry");
                let (_, e_stat) = expected.next().expect("peeked expected entry");
                if drift.modified.is_full() {
                    drift.truncated_scan = true;
                } else {
                    match check_equal(a_path, a_val, e_stat)? {
                        EntryDiff::Unchanged => {}
                        EntryDiff::Modified => drift.modified.push(a_path),
                    }
                }
            }
        }
    }
    Ok(drift)
}

pub(in crate::codec) fn stats_drift(
    stats: &BTreeMap<String, FileStat>,
    manifest: &SidecarManifest,
    class: &FolderFiles<'_>,
) -> DriftSummary {
    let Ok(drift) = drift_merge(
        stats.iter().map(|(path, stat)| (path.as_str(), stat)),
        manifest,
        class,
        |_, a_stat, e_stat| {
            Ok::<_, std::convert::Infallible>(if a_stat != e_stat {
                EntryDiff::Modified
            } else {
                EntryDiff::Unchanged
            })
        },
    );
    drift
}

pub(in crate::codec) fn walked_drift_stat_first(
    vfs: &dyn Vfs,
    class: &FolderFiles<'_>,
    walked: &[WalkedPath],
    manifest: &SidecarManifest,
) -> Result<DriftSummary> {
    debug_assert!(walked.windows(2).all(|pair| pair[0].path < pair[1].path));
    drift_merge(
        walked.iter().map(|entry| (entry.path.as_str(), entry.meta)),
        manifest,
        class,
        |path, meta, e_stat| {
            if meta.len != e_stat.len {
                Ok(EntryDiff::Modified)
            } else if matches!(
                (e_stat.mtime, meta.mtime),
                (Some(recorded), Some(current)) if recorded == current
            ) {
                Ok(EntryDiff::Unchanged)
            } else {
                let bytes = read_to_vec(vfs, path)?;
                Ok(if e_stat.differs_from(&bytes) {
                    EntryDiff::Modified
                } else {
                    EntryDiff::Unchanged
                })
            }
        },
    )
}

pub(super) fn vault_drift_stat_first(
    walk: &VaultWalk<'_>,
    manifest: &SidecarManifest,
) -> Result<DriftSummary> {
    let walked = walk.paths()?;
    walked_drift_stat_first(walk.vfs(), walk.class(), &walked, manifest)
}

/// The guard stats of the walked files (a codec's views are never
/// walked into this half: regenerated wholesale, never guarded).
pub(in crate::codec) fn vault_stats(files: &[VaultFile]) -> BTreeMap<String, FileStat> {
    files
        .iter()
        .map(|file| {
            (
                file.walked.path.clone(),
                FileStat {
                    mtime: file.walked.meta.mtime,
                    ..FileStat::of(&file.bytes)
                },
            )
        })
        .collect()
}
