//! The INV-DUR-1, INV-DUR-2 and INV-DUR-3 predicates over a crash image.
//!
//! The expected recovered state is `D(I) = prefix(commits, k(I))`, with `k(I)`
//! read from the image through the model's own record: the manifest bytes each
//! checkpoint published give `c(I)`, and the byte writes each commit frame made
//! give the set of frames complete in the image. Nothing here calls the WAL
//! scanner to decide what the image holds.

use std::collections::{BTreeSet, HashSet};
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::sync::Arc;

use relate_executor::Graph;
use relate_storage::{open_store, SnapshotCodecKind, StoreTarget};
use relate_test_support::crash_vfs::{
    crash_image, crash_points, persistence_choices, CrashImage, CrashPolicy, CrashVfs,
    EntryDurability, Persistence, PersistenceBound, VfsEvent,
};
use serde_json::Value as Json;

use crate::sut::codec_state;
use crate::sut::{kill_image, Model};

/// Whether the policy lets a file sync persist the file's own new entry.
pub fn entries_persist(policy: &CrashPolicy) -> bool {
    policy.entry_durability == EntryDurability::FileSyncPersists
}

/// The durability invariant a [`Kind`] belongs to; the id every report names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Invariant {
    /// INV-DUR-1: every acknowledged commit survives, and the open recovers
    /// exactly the model's prefix.
    Dur1,
    /// INV-DUR-2: recovery is idempotent and crash-safe.
    Dur2,
    /// INV-DUR-3: the publication protocol's ordering holds.
    Dur3,
}

impl std::fmt::Display for Invariant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Invariant::Dur1 => "INV-DUR-1",
            Invariant::Dur2 => "INV-DUR-2",
            Invariant::Dur3 => "INV-DUR-3",
        })
    }
}

/// What a predicate found wrong.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    /// INV-DUR-1 R1: a crash-reachable image failed to open.
    OpenFailed,
    /// INV-DUR-1 R1: the image opened to a state other than `D(I)`.
    StateMismatch,
    /// INV-DUR-1 mode bound: a commit a completed barrier covered is not in
    /// the image's recovered prefix.
    BarrieredCommitLost,
    /// INV-DUR-3(3): a complete frame survives above a missing one.
    SuffixHole,
    /// INV-DUR-3(2): the image holds a manifest no checkpoint published.
    UnexplainedManifest,
    /// INV-DUR-2 I1/I2: opening the recovered store again changed it.
    OpenNotFixpoint,
    /// INV-DUR-2 I3: a crash inside the recovery open broke the next open.
    CrashInsideOpen,
    /// INV-DUR-3(1): a WAL segment was removed before the manifest covering
    /// it was durable.
    RecycleBeforePublication,
}

impl Kind {
    /// The invariant this finding kind belongs to.
    pub fn invariant(self) -> Invariant {
        match self {
            Kind::OpenFailed | Kind::StateMismatch | Kind::BarrieredCommitLost => Invariant::Dur1,
            Kind::OpenNotFixpoint | Kind::CrashInsideOpen => Invariant::Dur2,
            Kind::SuffixHole | Kind::UnexplainedManifest | Kind::RecycleBeforePublication => {
                Invariant::Dur3
            }
        }
    }
}

/// One failed check on one image, with the context that identifies it.
#[derive(Clone, Debug)]
pub struct Finding {
    pub kinds: BTreeSet<Kind>,
    pub detail: String,
    pub codec: SnapshotCodecKind,
    pub policy: CrashPolicy,
    pub persistence: Persistence,
    pub at: usize,
    /// For an INV-DUR-2 I3 finding, the image a crash inside the recovery
    /// open left (the outer image is healthy).
    pub inner: Option<CrashImage>,
}

/// Images already verified clean, keyed by content and everything the check
/// does with it (expectation, depth, codec, crash policy, disk).
#[derive(Default)]
pub struct Seen(HashSet<u64>, Stops);

/// How many sequences stopped, by reason (see [`crate::sut::Stop`]).
pub type Stops = std::collections::BTreeMap<crate::sut::Stop, usize>;

impl Seen {
    /// Record that a sequence stopped where the model cannot judge it.
    pub fn stopped(&mut self, stop: crate::sut::Stop) {
        *self.1.entry(stop).or_default() += 1;
    }

    /// The stops recorded so far.
    pub fn stops(&self) -> &Stops {
        &self.1
    }

    /// How many distinct (image, check) pairs have been verified clean.
    pub fn verified(&self) -> usize {
        self.0.len()
    }
}

/// Where a sequence runs.
#[derive(Clone, Copy)]
pub enum Disk<'a> {
    /// `MemoryVfs` under the crash VFS.
    Memory,
    /// `NativeVfs` rooted in a fresh directory under `root`; a clean image is
    /// also reopened through a `NativeVfs` in a fresh directory under `root`
    /// and must recover the same state.
    Native(&'a Path),
}

/// What a check does beyond R1.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Depth {
    /// R1 and the DUR-3 image predicates only.
    Recovery,
    /// Also I1/I2 (open fixpoint) and I3 (a crash at every call of the open).
    Fixpoint,
}

fn trim(state: &Json) -> String {
    let text = state.to_string();
    text.chars().take(220).collect()
}

/// A content hash of `img` mixed with `key`, the expectation it is checked
/// against.
pub fn fingerprint(img: &CrashImage, key: impl Hash) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    img.iter().collect::<Vec<_>>().hash(&mut hasher);
    key.hash(&mut hasher);
    hasher.finish()
}

/// What the model says an image recovers to: `c(I)`, `k(I)` and the LSNs of
/// complete frames above the first hole.
pub(crate) struct Recovered {
    /// `c(I)`, the checkpoint LSN of the image's manifest.
    pub(crate) c: u64,
    /// `k(I)`, the largest LSN whose frame and every one below it (above `c`)
    /// is complete: `D(I) = prefix(commits, k)`.
    pub(crate) k: u64,
    /// LSNs of complete frames above `k`.
    pub(crate) above: Vec<u64>,
}

/// Derive the expectation for `img` from the model's own record.
pub(crate) fn recovered_prefix(model: &Model, img: &CrashImage) -> Result<Recovered, String> {
    let c = model.checkpoint_lsn(img)?;
    let mut k = c;
    while model
        .commits
        .iter()
        .find(|f| f.lsn == k + 1)
        .is_some_and(|f| f.complete_in(img))
    {
        k += 1;
    }
    let above = model
        .commits
        .iter()
        .filter(|f| f.lsn > k && f.complete_in(img))
        .map(|f| f.lsn)
        .collect();
    Ok(Recovered { c, k, above })
}

/// The largest LSN a barrier completed before trace position `at` covers.
fn barriered_lsn(model: &Model, trace: &[VfsEvent], at: usize) -> u64 {
    model
        .commits
        .iter()
        .filter(|frame| {
            frame.end_idx <= at
                && trace[frame.end_idx..at].iter().any(|event| {
                    matches!(event, VfsEvent::FileSync { path } | VfsEvent::Barrier { path } if path == frame.path())
                })
        })
        .map(|frame| frame.lsn)
        .max()
        .unwrap_or(0)
}

/// Open `img` on a traced memory disk. Returns the graph and the disk so a
/// caller can read what the open wrote.
pub fn open_image(
    img: &CrashImage,
    codec: SnapshotCodecKind,
) -> Result<(Graph, std::sync::Arc<CrashVfs>), String> {
    let vfs = CrashVfs::over_image(img, true).map_err(|e| e.to_string())?;
    let target = StoreTarget::from_vfs_with_codec(Arc::clone(&vfs) as _, codec)
        .map_err(|e| e.to_string())?;
    let (graph, wal) = open_store::<Graph>(&target).map_err(|e| e.to_string())?;
    drop(wal);
    Ok((graph, vfs))
}

/// R3: the same image, written to a real directory and opened through the
/// native VFS, recovers the same state.
fn native_agrees(
    img: &CrashImage,
    root: &Path,
    codec: SnapshotCodecKind,
    expected: &Json,
) -> Result<(), String> {
    let dir = tempfile::tempdir_in(root).map_err(|e| e.to_string())?;
    let vfs = relate_test_support::crash_vfs::materialize_native(img, dir.path())
        .map_err(|e| e.to_string())?;
    let target = StoreTarget::from_vfs_with_codec(vfs, codec).map_err(|e| e.to_string())?;
    let (graph, wal) = open_store::<Graph>(&target).map_err(|e| format!("native open: {e}"))?;
    drop(wal);
    if codec_state(codec, &graph) == *expected {
        Ok(())
    } else {
        Err("native open recovered a different state than the memory open".into())
    }
}

/// What a check runs against: one recorded run and how deeply to check it.
#[derive(Clone, Copy)]
pub struct Ctx<'a> {
    pub model: &'a Model,
    pub trace: &'a [VfsEvent],
    pub codec: SnapshotCodecKind,
    pub depth: Depth,
    /// Where the run lives; on a native disk a clean image is also reopened
    /// natively.
    pub disk: Disk<'a>,
}

/// Check one crash image against INV-DUR-1, INV-DUR-2 (at the context's
/// depth) and the image predicates of INV-DUR-3. `Ok` means every predicate
/// held.
pub fn check_image(
    ctx: &Ctx<'_>,
    at: usize,
    persistence: &Persistence,
    policy: &CrashPolicy,
    seen: &mut Seen,
) -> Result<(), Box<Finding>> {
    let Ctx {
        model,
        trace,
        codec,
        depth,
        disk,
    } = *ctx;
    let img = crash_image(trace, at, persistence, policy).expect("crash image of a recorded trace");
    let finding = |kinds: BTreeSet<Kind>, detail: String| Finding {
        kinds,
        detail,
        codec,
        policy: *policy,
        persistence: persistence.clone(),
        at,
        inner: None,
    };
    let Recovered { c, k, above } = match recovered_prefix(model, &img) {
        Ok(recovered) => recovered,
        Err(detail) => {
            return Err(Box::new(finding(
                BTreeSet::from([Kind::UnexplainedManifest]),
                detail,
            )))
        }
    };
    // Each violation is one (kind, detail) entry: the kind set and the
    // detail text are both derived from this list when a finding is built.
    let mut violations: Vec<(Kind, String)> = Vec::new();
    if !above.is_empty() {
        violations.push((
            Kind::SuffixHole,
            format!("frames {above:?} survive above the hole after {k}"),
        ));
    }
    let barriered = barriered_lsn(model, trace, at);
    if barriered > k {
        violations.push((
            Kind::BarrieredCommitLost,
            format!("barrier covered commit {barriered}, image recovers to {k}"),
        ));
    }
    // Everything that changes what the check does with an image is part of
    // the key: the expectation, the depth, the codec, the crash policy the
    // open-crash sweep enumerates under, and whether a native reopen runs.
    let key = fingerprint(
        &img,
        (
            k,
            c,
            depth,
            codec.as_str(),
            format!("{policy:?}"),
            matches!(disk, Disk::Native(_)),
        ),
    );
    if violations.is_empty() && seen.0.contains(&key) {
        return Ok(());
    }
    let mut expected = codec_state(codec, &model.prefix_graph(k));
    let rolled_forward = match model.roll_forward_lsn(&img) {
        // Rolling forward never goes below what the image already holds:
        // an older intent recovering older is a lost commit, not a roll.
        Ok(lsn) => lsn
            .filter(|lsn| *lsn >= k)
            .map(|lsn| codec_state(codec, &model.prefix_graph(lsn))),
        Err(detail) => {
            return Err(Box::new(finding(
                BTreeSet::from([Kind::UnexplainedManifest]),
                detail,
            )))
        }
    };
    let mut inner = None;
    match open_image(&img, codec) {
        Err(e) => {
            violations.push((Kind::OpenFailed, format!("open failed: {e}")));
        }
        Ok((graph, vfs)) => {
            // An open that rolls a journaled checkpoint forward recovers the
            // newer checkpoint, which is as correct as the older one.
            if rolled_forward.is_some_and(|rolled| rolled == codec_state(codec, &graph)) {
                expected = codec_state(codec, &graph);
            }
            if codec_state(codec, &graph) != expected {
                violations.push((
                    Kind::StateMismatch,
                    format!(
                        "recovered state is not prefix {k}: got {} expected {}",
                        trim(&codec_state(codec, &graph)),
                        trim(&expected)
                    ),
                ));
            } else if depth == Depth::Fixpoint {
                if let Some((kind, why, image)) = fixpoint(&img, &vfs, &expected, codec, policy) {
                    violations.push((kind, why));
                    inner = image;
                }
            }
            if violations.is_empty() {
                if let Disk::Native(root) = disk {
                    if let Err(why) = native_agrees(&img, root, codec, &expected) {
                        violations.push((Kind::StateMismatch, why));
                    }
                }
            }
        }
    }
    if violations.is_empty() {
        seen.0.insert(key);
        Ok(())
    } else {
        let kinds = violations.iter().map(|(kind, _)| *kind).collect();
        let detail = violations
            .iter()
            .map(|(_, why)| why.as_str())
            .collect::<Vec<_>>()
            .join("; ");
        let mut found = finding(kinds, detail);
        found.inner = inner;
        Err(Box::new(found))
    }
}

/// INV-DUR-2: I1/I2 (the open of the recovered store is a no-op) and I3 (a
/// crash at every mutating call of the recovery open still recovers the same
/// state), under the same crash policy as the outer image.
fn fixpoint(
    img: &CrashImage,
    open_vfs: &CrashVfs,
    expected: &Json,
    codec: SnapshotCodecKind,
    policy: &CrashPolicy,
) -> Option<(Kind, String, Option<CrashImage>)> {
    let s1 = kill_image(open_vfs);
    match open_image(&s1, codec) {
        Err(e) => {
            return Some((
                Kind::OpenNotFixpoint,
                format!("second open failed: {e}"),
                None,
            ))
        }
        Ok((graph, vfs)) => {
            if codec_state(codec, &graph) != *expected {
                return Some((
                    Kind::OpenNotFixpoint,
                    "second open changed the state".into(),
                    None,
                ));
            }
            if kill_image(&vfs).iter().ne(s1.iter()) {
                return Some((
                    Kind::OpenNotFixpoint,
                    "second open changed the bytes".into(),
                    None,
                ));
            }
        }
    }
    let trace = open_vfs.trace();
    let seeded = {
        let seed = CrashVfs::over_image(img, true).expect("seed");
        seed.trace().len()
    };
    let bound = PersistenceBound::default();
    let mut tried = HashSet::new();
    for at in crash_points(&trace).filter(|at| *at > seeded) {
        let choices = persistence_choices(&trace, at, &bound, policy).expect("choices");
        for p in choices {
            let inner = crash_image(&trace, at, &p, policy).expect("image");
            if !tried.insert(fingerprint(&inner, ())) {
                continue;
            }
            match open_image(&inner, codec) {
                Ok((graph, _)) if codec_state(codec, &graph) == *expected => {}
                Ok(_) => {
                    return Some((
                        Kind::CrashInsideOpen,
                        format!("crash at open event {at} ({p:?}) recovered a different state"),
                        Some(inner),
                    ))
                }
                Err(e) => {
                    return Some((
                        Kind::CrashInsideOpen,
                        format!("crash at open event {at} ({p:?}) failed the next open: {e}"),
                        Some(inner),
                    ))
                }
            }
        }
    }
    None
}

/// INV-DUR-3(1) over the recorded trace, for removals in `(lo, hi]`: when a
/// WAL segment is removed, the durable image at that instant already holds a
/// manifest covering every commit in the segment.
pub fn recycle_after_publication(
    model: &Model,
    trace: &[VfsEvent],
    lo: usize,
    hi: usize,
    policy: &CrashPolicy,
) -> Result<(), String> {
    for (index, event) in trace.iter().enumerate().take(hi).skip(lo) {
        let VfsEvent::Remove { path } = event else {
            continue;
        };
        if !(model.is_wal_path(path) && path.ends_with(".log")) {
            continue;
        }
        let max_lsn = model
            .commits
            .iter()
            .filter(|f| f.path() == path)
            .map(|f| f.lsn)
            .max()
            .unwrap_or(0);
        let durable = crash_image(trace, index, &Persistence::PowerLoss, policy).expect("image");
        let c = model.checkpoint_lsn(&durable)?;
        if c < max_lsn {
            return Err(format!(
                "{path} (commits up to {max_lsn}) removed with durable manifest at {c}"
            ));
        }
    }
    Ok(())
}
