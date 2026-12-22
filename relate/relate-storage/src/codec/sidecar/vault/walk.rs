//! The vault filesystem traversal (ADR-0406 §4, ADR-0804): the one
//! `VaultWalk` context — its entry, the entry enumeration with the
//! dir/file split it owns, and the serial tails (the wasm32
//! recursion, the post-order prune). The native concurrent traversal
//! and its queue kit live in `queue`; the byte-fetching half in
//! `read`. Extracted from `vault.rs`, the no-1k-line rule (LABS-311).

use super::super::super::exclude::VaultExclusions;
use super::super::super::folder::{unprintable_name, FolderFiles};
use super::super::super::paths::{is_hidden_name, is_printable_name};
use super::{file_name, read, VaultFile, WalkedPath};
use crate::vfs::{virt_join, Vfs, VfsEntryKind, VfsMeta};
use relate_core::Result;

#[cfg(not(target_arch = "wasm32"))]
mod queue;

/// The walk's one context (ADR-0804): the store's VFS beside its
/// guarded file class (the files its folder codec selects, ADR-0834 §6)
/// and the exclusion set that class walks under — one carrier so every walk role reads the same triple, no
/// signature carries the admission policy as a positional argument, and
/// no caller can invent a policy the store did not resolve. Engine-owned
/// trees (the checkpoint journal's own directory) enumerate through
/// [`engine_entries`] instead — state the engine authored wholesale,
/// outside the store's admission contract.
pub(in crate::codec) struct VaultWalk<'a> {
    vfs: &'a dyn Vfs,
    exclusions: &'a VaultExclusions,
    class: &'a FolderFiles<'a>,
}

/// The one traversal's answer, both halves of the walked tree: every
/// guarded `.md` node path (with its stat) and every generated-view
/// path, each half in the one global path order. The traversal's
/// SHAPE is spelled once — both halves classified in one pass per
/// directory, on both platforms — while each public accessor
/// ([`VaultWalk::paths`], [`VaultWalk::vault`],
/// [`VaultWalk::view_paths`]) is one walk of the tree returning its
/// own half: a caller that needs both classes walks twice, by
/// design — the checkpoint's census and its post-apply view prune
/// read the tree at two different moments, before and after the
/// apply writes.
struct Walked {
    paths: Vec<WalkedPath>,
    views: Vec<String>,
}

impl<'a> VaultWalk<'a> {
    /// A walk under the class's own admission set: a store root's VFS
    /// and the family's guarded class — which decides the files the
    /// walk admits, the generated views it collects, the entries it
    /// enumerates, and the exclusion set it walks under.
    pub(in crate::codec) fn new(vfs: &'a dyn Vfs, class: &'a FolderFiles<'a>) -> Self {
        Self::under(vfs, class, class.exclusions())
    }

    /// A walk of `class` under a set a sidecar recorded (ADR-0804) — a
    /// crashed checkpoint's intent, the cold byte accounting's record —
    /// named at the walk, never wrapped into the class.
    pub(in crate::codec) fn under(
        vfs: &'a dyn Vfs,
        class: &'a FolderFiles<'a>,
        exclusions: &'a VaultExclusions,
    ) -> Self {
        Self {
            vfs,
            exclusions,
            class,
        }
    }

    /// The vault root's VFS this context walks — for the guard
    /// predicate's crc fallback beside the walk (`vault.rs`), which
    /// reads the bytes of a walked entry the stats cannot prove.
    pub(super) fn vfs(&self) -> &'a dyn Vfs {
        self.vfs
    }

    /// The class this context walks.
    pub(super) fn class(&self) -> &'a FolderFiles<'a> {
        self.class
    }

    /// The one traversal, both halves: every guarded `.md` entry
    /// (root classification derived at the push site) and every
    /// generated-view path, with each half's global sort. The mode
    /// follows the value that decides whether concurrency pays — the
    /// worker count: more than one worker runs the concurrent walk
    /// (`queue`); a single worker — wasm32, or a native host whose
    /// available parallelism is one — runs the serial recursion
    /// ([`Self::walk_dir`]), never a queue, a lock, and a spawned
    /// thread for a serial walk. Both modes share the one enumeration
    /// and classifier and stop at the same first failure under the DFS
    /// visit order, so the answer is the same either way.
    fn walked(&self) -> Result<Walked> {
        // The sort is the entry's own, once: both modes return
        // traversal order (the concurrent pass's merge order is whatever
        // the workers finished in; the serial recursion's is
        // parent-then-siblings), and the entry imposes the one global
        // path order every consumer reads — each half its own sort.
        let mut walked = self.traverse()?;
        walked.paths.sort_by(|a, b| a.path.cmp(&b.path));
        walked.views.sort();
        Ok(walked)
    }

    /// The traversal in its own order, mode chosen by worker count: a
    /// native host with more than one worker takes the concurrent walk;
    /// every other host — a single-worker native host, and wasm32,
    /// which has no concurrent walk at all — falls through to the
    /// serial recursion. No platform carries an impossible branch.
    fn traverse(&self) -> Result<Walked> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let workers = queue::walk_workers();
            if workers > 1 {
                return self.walked_concurrent(workers);
            }
        }
        let mut walked = Walked {
            paths: Vec::new(),
            views: Vec::new(),
        };
        self.walk_dir("", &mut walked)?;
        Ok(walked)
    }

    /// The serial recursion (the single-worker mode; more workers run
    /// the concurrent traversal over the same [`Self::entries`]): every
    /// non-hidden, non-reserved `.md` is a node file; the only
    /// root/label difference — whether the file loads under the
    /// implicit `:Vault` label (ADR-0406 §2) — is derived where it is
    /// pushed, never threaded as a mode flag. Depth-first, so its first
    /// failure is the one the concurrent verdict selects.
    fn walk_dir(&self, dir: &str, walked: &mut Walked) -> Result<()> {
        let entries = self.entries(dir)?;
        classify(self.class, entries.files, walked);
        for subdir in entries.dirs {
            self.walk_dir(&subdir, walked)?;
        }
        Ok(())
    }

    /// The node-path half of the one traversal — the paths-only walk
    /// the byte-sum twin (`snapshot_data_bytes`) consumes: no bytes
    /// fetched, the stats read from the walked entries themselves.
    pub(in crate::codec) fn paths(&self) -> Result<Vec<WalkedPath>> {
        Ok(self.walked()?.paths)
    }

    pub(in crate::codec) fn walked_both(&self) -> Result<(Vec<WalkedPath>, Vec<String>)> {
        let walked = self.walked()?;
        Ok((walked.paths, walked.views))
    }

    /// The one entry enumeration this context binds its VFS and
    /// resolved admission set to: names sorted for deterministic
    /// order, hidden entries skipped unstated unless the class's scope
    /// walks hidden files (ADR-0863), excluded paths skipped (ADR-0804
    /// — before the stat, so an excluded entry's shape refuses
    /// nothing), every surviving entry through the one admission
    /// ([`admit`]: symlinks and special files refused) — yielding each
    /// with its stat, split into the directories and files of
    /// [`WalkedEntries`], so every walker keeps only its own tail (node
    /// classification, view collection, or directory pruning) and the
    /// dir/file decision exists once, here. A hidden directory is never
    /// descended into, in either scope.
    fn entries(&self, dir: &str) -> Result<WalkedEntries> {
        let mut entries = WalkedEntries {
            dirs: Vec::new(),
            files: Vec::new(),
        };
        for entry in sorted_entries(self.vfs, dir)? {
            let hidden = is_hidden(&entry);
            if hidden && !self.class.walks_hidden_files() {
                continue;
            }
            // An excluded path is not vault content to the engine — skipped
            // before the stat, exactly like a hidden entry, and a directory
            // excluded here is never pushed to any walker, so its subtree
            // is never visited, stated, or refused (ADR-0804).
            if self.exclusions.excludes(&entry) {
                continue;
            }
            // The admitted verdict's two roles — `admit` owns every
            // entry-level refusal, so no impossible shape is
            // representable here.
            match admit(self.vfs, self.class, &entry)? {
                Admitted::Dir if hidden => {}
                Admitted::Dir => entries.dirs.push(entry),
                Admitted::File(meta) => entries.files.push(WalkedPath { path: entry, meta }),
            }
        }
        Ok(entries)
    }

    /// Read every walked entry. The one read pass — no other vault walk
    /// fetches bytes. The serial and striped implementations live in
    /// [`read`]; this entry owns the ordering contract they fold under.
    pub(in crate::codec) fn vault(&self) -> Result<Vec<VaultFile>> {
        let paths = self.walked()?.paths;
        read::read_walked(self.vfs, &paths)
    }

    /// Every generated-view file present on disk — the view half of the
    /// one traversal (the reserved names at any depth), the class the
    /// checkpoint's deletion phase diffs against the views it rendered,
    /// so a stale view is deleted by class membership, never by
    /// re-deriving label directories from the guarded manifest. A view
    /// under an excluded path is not on-disk engine content (ADR-0804)
    /// and never joins the class.
    pub(in crate::codec) fn view_paths(&self) -> Result<Vec<String>> {
        Ok(self.walked()?.views)
    }
}

/// The engine-owned tree's entry enumeration: the checkpoint journal's
/// own directory, enumerated with no exclusion set — every entry under
/// it is engine-authored restorable state, never store content the
/// exclusion contract governs (ADR-0804's set belongs to the guarded
/// walk). The carrier rule holds here too — this is the one sanctioned
/// empty-set spelling, never a free signature taking the policy as a
/// positional pair; the family's class speaks its refusals and its
/// scope decides which staged names enumerate (a folder store's hidden
/// files among them). Returns the same dir/file split the guarded walk
/// consumes.
pub(in crate::codec) fn engine_entries<'a>(
    vfs: &'a dyn Vfs,
    class: &'a FolderFiles<'a>,
    dir: &str,
) -> Result<WalkedEntries> {
    VaultWalk::under(vfs, class, VaultExclusions::empty()).entries(dir)
}

/// One directory's tail over the enumeration's file half: the guarded
/// files and the class's generated views (a markdown vault's; a folder
/// codec's class has none, ADR-0834 §6) into the traversal's one
/// answer — the two engine-owned classes, mutually exclusive by the
/// class's admission rule, one pass over the half. Both platform
/// traversals call it; the dir/file decision stays the enumeration's
/// own, and which files are guarded — a store-reserved root file among
/// them — is the class's admission alone.
fn classify(class: &FolderFiles<'_>, files: Vec<WalkedPath>, walked: &mut Walked) {
    for file in files {
        if class.admits(&file.path) {
            walked.paths.push(file);
        } else if class.is_view(&file.path) {
            walked.views.push(file.path);
        }
    }
}

/// Visible (non-hidden) children of `dir` in sorted order — the
/// folder host's unbootstrapped evidence probe.
#[cfg(not(target_arch = "wasm32"))]
pub(in crate::codec) fn visible_sorted_entries(vfs: &dyn Vfs, dir: &str) -> Result<Vec<String>> {
    Ok(sorted_entries(vfs, dir)?
        .into_iter()
        .filter(|entry| !is_hidden(entry))
        .collect())
}

/// Every child of `dir` in sorted order, hidden ones included.
fn sorted_entries(vfs: &dyn Vfs, dir: &str) -> Result<Vec<String>> {
    let mut names = vfs.list_dir(dir)?;
    names.sort();
    Ok(names
        .into_iter()
        .map(|name| virt_join(dir, &name))
        .collect())
}

/// One directory's walked children in the enumeration's sorted order,
/// split by the one kind→role decision the enumeration itself owns:
/// the subdirectories a walker descends into and the plain files it
/// classifies, each file the walk's one named entry shape
/// ([`WalkedPath`]: path and stat) — never a bare pair rebuilt into it
/// downstream. [`engine_entries`] hands the same shape to the
/// journal's engine-owned tree.
pub(in crate::codec) struct WalkedEntries {
    pub(in crate::codec) dirs: Vec<String>,
    pub(in crate::codec) files: Vec<WalkedPath>,
}

/// An admitted entry's role — the only two shapes a store holds. The
/// refusal ([`admit`]) decides the whole `VfsEntryKind` vocabulary, so
/// a consumer matches two variants and an impossible shape is never
/// representable, let alone silently dropped.
enum Admitted {
    Dir,
    /// A plain file, with the stat the walk's one metadata fetch took.
    File(VfsMeta),
}

/// A sidecar store is a hand-authored folder of plain files and
/// directories; a symlinked entry would redirect the store's read,
/// write, and delete surface outside the store root, so it is refused
/// before any of the three can reach it — and a FIFO, socket, or
/// device entry is not store content either, refused at the walk with
/// its own shape named, never deferred to a later open's regular-file
/// check. The one exhaustive match over the kind vocabulary, then the
/// name grammar: every entry-level refusal lives here, speaking the
/// family's class, and the surviving verdict is the entry's
/// [`Admitted`] role.
fn admit(vfs: &dyn Vfs, class: &FolderFiles<'_>, entry: &str) -> Result<Admitted> {
    let meta = vfs.metadata(entry)?;
    let noun = class.noun();
    let admitted = match meta.kind {
        VfsEntryKind::Dir => Admitted::Dir,
        VfsEntryKind::File => Admitted::File(meta),
        VfsEntryKind::Symlink => {
            return Err(class.error(format!(
                "{noun} entry {entry} is a symlink; a {noun} refuses symlinked entries"
            )))
        }
        VfsEntryKind::Other => {
            return Err(class.error(format!(
                "{noun} entry {entry} is not a plain file or directory; a {noun} holds only \
                 those"
            )))
        }
    };
    // A C0/DEL control byte in a GUARDED file's name is not content:
    // the name grammar's own set (the sanitizer's), refused at the walk
    // — such a name can never round-trip (sanitize replaces the bytes
    // on every write), so it fails closed like the symlink and FIFO
    // shapes rather than loading as a node whose key no value can ever
    // match. Scoped to the entries the walk would load: a foreign
    // non-`.md` name the engine never reads (macOS custom-icon `Icon\r`
    // files, extraction residue) is skipped like any other non-node
    // entry, never fatal to the walk.
    if class.guards_names() && class.admits(entry) && !is_printable_name(file_name(entry)) {
        return Err(unprintable_name(class, entry));
    }
    Ok(admitted)
}

fn is_hidden(path: &str) -> bool {
    is_hidden_name(file_name(path))
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::vfs::MemoryVfs;

    /// The two traversal modes are one answer: the serial recursion
    /// (the single-worker mode — wasm32, or a native host whose
    /// available parallelism is one) and the concurrent walk return the
    /// same candidate paths and the same views, in the same global
    /// order, so the worker count changes cost and never the result. A
    /// host with many cores never takes the serial mode on its own; this
    /// pin is its native coverage.
    #[test]
    fn the_serial_and_concurrent_modes_walk_the_same_tree() {
        let vfs = MemoryVfs::new();
        for path in [
            "Root.md",
            "index.md",
            "Person/Ada.md",
            "Person/Grace.md",
            "Person/index.md",
            "Person/notes.txt",
            "Team/deep/er/Core.md",
            "inbox/Clip.md",
            ".hidden/Skip.md",
            ".env",
        ] {
            crate::atomic_write(&vfs, path, b"---\n---\n").unwrap();
        }
        let open = crate::codec::markdown::builtin(None);
        let class = FolderFiles::candidates(&open, &["inbox".to_string()]);
        let walk = VaultWalk::new(&vfs, &class);
        let sorted = |mut walked: Walked| {
            walked.paths.sort_by(|a, b| a.path.cmp(&b.path));
            walked.views.sort();
            (
                walked.paths.into_iter().map(|p| p.path).collect::<Vec<_>>(),
                walked.views,
            )
        };
        let mut serial = Walked {
            paths: Vec::new(),
            views: Vec::new(),
        };
        walk.walk_dir("", &mut serial).unwrap();
        let serial = sorted(serial);
        let concurrent = sorted(walk.walked_concurrent(4).unwrap());
        assert_eq!(serial, concurrent);
        // And the answer is the tree's: excluded and hidden paths out
        // (the markdown codec walks visible files only), views in their
        // own half.
        assert_eq!(
            serial.0,
            [
                "Person/Ada.md",
                "Person/Grace.md",
                "Person/notes.txt",
                "Root.md",
                "Team/deep/er/Core.md"
            ]
        );
        assert_eq!(serial.1, ["Person/index.md", "index.md"]);
    }
}
