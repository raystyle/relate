//! The bounded-exhaustive driver: every sequence of at most `N` steps over the
//! alphabet, every mutating VFS call of the last step as a crash point, every
//! persistence choice inside the stated bound, under both values of the
//! trusted-base policy knob.

use std::sync::Arc;

use relate_storage::{NativeVfs, SnapshotCodecKind};
use relate_test_support::crash_vfs::{
    crash_points, persistence_choices, CrashPolicy, EntryDurability, PersistenceBound,
};

use crate::explain::{explain, stale_message, uses_relaxed_rotation, Hyp, EXPECTED_FAILURES};
use crate::oracle::{
    check_image, entries_persist, recycle_after_publication, Ctx, Depth, Disk, Finding, Kind, Seen,
    Stops,
};
use crate::sut::{epoch_steps, Run, Step, Stop, ALPHABET, KILL_POLICY};

/// The environment knob naming the sequence-length bound.
pub const DEPTH_ENV: &str = "RELATE_CRASH_DEPTH";

/// The length bound `N` of the pull-request lane.
pub const DEFAULT_DEPTH: usize = 4;

/// `N` from [`DEPTH_ENV`], else [`DEFAULT_DEPTH`].
pub fn crash_depth() -> usize {
    match std::env::var(DEPTH_ENV) {
        Ok(value) => value
            .parse()
            .unwrap_or_else(|_| panic!("{DEPTH_ENV} must be a number, got {value:?}")),
        Err(std::env::VarError::NotPresent) => DEFAULT_DEPTH,
        Err(std::env::VarError::NotUnicode(value)) => {
            panic!("{DEPTH_ENV} must be a number, got non-UTF-8 {value:?}")
        }
    }
}

/// Both values of the one trusted-base knob.
pub const POLICIES: [CrashPolicy; 2] = [
    KILL_POLICY,
    CrashPolicy::pessimistic(EntryDurability::DirSyncOnly),
];

/// The codecs the exhaustive enumeration covers (JSON always; Parquet when
/// compiled). The markdown vault is left to the sampled tier: its checkpoint
/// publication is many files and a journal, which multiplies the crash points
/// per step and would several-fold the sweep's wall clock.
pub fn codecs() -> Vec<SnapshotCodecKind> {
    [SnapshotCodecKind::Parquet, SnapshotCodecKind::Json]
        .into_iter()
        .filter(|codec| codec.is_compiled())
        .collect()
}

/// The codecs the sampled tier covers: [`codecs`] and the markdown vault.
pub fn sampled_codecs() -> Vec<SnapshotCodecKind> {
    let mut all = codecs();
    all.push(SnapshotCodecKind::Markdown);
    all
}

/// Every sequence of exactly `len` steps over `alphabet`.
pub fn sequences(alphabet: &[Step], len: usize) -> Vec<Vec<Step>> {
    let mut all = vec![Vec::new()];
    for _ in 0..len {
        all = all
            .into_iter()
            .flat_map(|seq| {
                alphabet.iter().map(move |step| {
                    let mut next = seq.clone();
                    next.push(*step);
                    next
                })
            })
            .collect();
    }
    all
}

/// A finding with the sequence that produced it.
#[derive(Clone, Debug)]
pub struct Located {
    pub steps: Vec<Step>,
    pub finding: Finding,
    /// The listed defect the image shows, if any.
    pub hyp: Option<Hyp>,
}

/// What makes two explained findings the same defect: the listed defect, the
/// finding kinds, the codec, whether file syncs persist entries, and whether
/// the sequence used the relaxed rotation.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Signature {
    hyp: Option<Hyp>,
    kinds: Vec<Kind>,
    codec: &'static str,
    entries_persist: bool,
    relaxed: bool,
}

impl Located {
    /// The key both dedupe stages group by.
    pub fn signature(&self) -> Signature {
        Signature {
            hyp: self.hyp,
            kinds: self.finding.kinds.iter().copied().collect(),
            codec: self.finding.codec.as_str(),
            entries_persist: entries_persist(&self.finding.policy),
            relaxed: epoch_steps(&self.steps).contains(&Step::RotateRelaxed),
        }
    }
}

/// Run `steps` and check every crash point of its last step (of the initial
/// open, for the empty sequence).
pub fn explore(
    steps: &[Step],
    codec: SnapshotCodecKind,
    disk: Disk<'_>,
    bound: &PersistenceBound,
    depth: Depth,
    seen: &mut Seen,
) -> Vec<Located> {
    let mut run = match disk {
        Disk::Memory => Run::on_memory(codec),
        Disk::Native(root) => {
            // The run directory must outlive the `NativeVfs` built over it;
            // it lives under the caller's root, which removes it.
            let dir = tempfile::tempdir_in(root).expect("run dir").keep();
            Run::start(Arc::new(NativeVfs::new(&dir)), codec)
        }
    };
    let mut lo = 0;
    let mut hi = run.vfs.trace().len();
    for step in steps {
        lo = hi;
        run.apply(*step);
        hi = run.vfs.trace().len();
        if *step == Step::PowerCut {
            // A new epoch's trace starts at the seeded image: the cut image
            // was a crash point of the shorter sequence, and the open that
            // follows is INV-DUR-2's.
            lo = hi;
        }
    }
    if let Some(stop) = run.stopped() {
        if stop == Stop::CutRecoveredElsewhere {
            // The one cut that may recover to other than the model's prefix
            // is the relaxed rotation's hole (H1): recovery keeps the frames
            // above it. Any other sequence is an unexplained recovery.
            let cut = steps
                .iter()
                .rposition(|step| *step == Step::PowerCut)
                .expect("a cut stopped the run");
            assert!(
                uses_relaxed_rotation(epoch_steps(&steps[..cut])),
                "a power cut recovered to a state the model does not hold, with no relaxed rotation to explain it: {steps:?}"
            );
        }
        seen.stopped(stop);
        return Vec::new();
    }
    if steps.last() == Some(&Step::PowerCut) {
        // The cut image was a crash point of the shorter sequence.
        return Vec::new();
    }
    let scope = Scope {
        codec,
        disk,
        bound,
        depth,
    };
    check_last_step(&run, steps, (lo, hi), &scope, seen)
}

/// What a check runs under: the codec, the disk, the persistence bound and
/// how deeply to check each image.
#[derive(Clone, Copy)]
pub struct Scope<'a> {
    pub codec: SnapshotCodecKind,
    pub disk: Disk<'a>,
    pub bound: &'a PersistenceBound,
    pub depth: Depth,
}

/// Check every crash point of the step that ran in the trace range
/// `(lo, hi]` of `run`, against the run's model: the one check both the
/// exhaustive driver and the sampled tier make.
pub fn check_last_step(
    run: &Run,
    steps: &[Step],
    (lo, hi): (usize, usize),
    scope: &Scope<'_>,
    seen: &mut Seen,
) -> Vec<Located> {
    let Scope {
        codec,
        disk,
        bound,
        depth,
    } = *scope;
    let trace = run.vfs.trace();
    let ctx = Ctx {
        model: &run.model,
        trace: &trace,
        codec,
        depth,
        disk,
    };
    let mut out = Vec::new();
    let mut points: Vec<usize> = crash_points(&trace)
        .filter(|at| *at > lo && *at <= hi)
        .collect();
    if steps.is_empty() {
        points.insert(0, 0);
    }
    for policy in POLICIES {
        if let Err(why) = recycle_after_publication(&run.model, &trace, lo, hi, &policy) {
            out.push(Located {
                steps: steps.to_vec(),
                finding: Finding {
                    kinds: [Kind::RecycleBeforePublication].into(),
                    detail: why,
                    codec,
                    policy,
                    persistence: relate_test_support::crash_vfs::Persistence::PowerLoss,
                    at: hi,
                    inner: None,
                },
                hyp: None,
            });
        }
        for &at in &points {
            for p in persistence_choices(&trace, at, bound, &policy).expect("choices") {
                if let Err(finding) = check_image(&ctx, at, &p, &policy, seen) {
                    let hyp = explain(&ctx, epoch_steps(steps), &finding);
                    let finding = *finding;
                    out.push(Located {
                        steps: steps.to_vec(),
                        finding,
                        hyp,
                    });
                }
            }
        }
    }
    out
}

/// What a worker retains: every unexplained finding, and the first explained
/// one per signature (defect, kinds, codec, policy, whether the sequence used
/// the relaxed rotation), so memory does not grow with the finding count.
#[derive(Default)]
struct Kept {
    unexplained: Vec<Located>,
    first: std::collections::BTreeMap<Signature, Located>,
}

impl Kept {
    fn keep(&mut self, located: Located) {
        if located.hyp.is_none() {
            self.unexplained.push(located);
            return;
        }
        self.first.entry(located.signature()).or_insert(located);
    }

    fn into_vec(self) -> Vec<Located> {
        self.unexplained
            .into_iter()
            .chain(self.first.into_values())
            .collect()
    }
}

/// Explore every sequence of length `0..=n` on `disk`, spread over the
/// available cores. Every unexplained finding comes back, and the shortest
/// explained one per signature (see [`Kept`]), sorted by sequence length.
pub fn explore_all(
    n: usize,
    disk: Disk<'_>,
    bound: &PersistenceBound,
    depth: Depth,
) -> Vec<Located> {
    explore_all_in(ALPHABET, n, disk, bound, depth)
}

/// [`explore_all`] over `alphabet`.
pub fn explore_all_in(
    alphabet: &[Step],
    n: usize,
    disk: Disk<'_>,
    bound: &PersistenceBound,
    depth: Depth,
) -> Vec<Located> {
    explore_all_counted(alphabet, n, disk, bound, depth).0
}

/// [`explore_all_in`], with the sequences that stopped where the model cannot
/// judge them, by reason.
pub fn explore_all_counted(
    alphabet: &[Step],
    n: usize,
    disk: Disk<'_>,
    bound: &PersistenceBound,
    depth: Depth,
) -> (Vec<Located>, Stops) {
    explore_codecs(&codecs(), alphabet, n, disk, bound, depth)
}

/// [`explore_all_counted`] over `codecs`.
pub fn explore_codecs(
    codecs: &[SnapshotCodecKind],
    alphabet: &[Step],
    n: usize,
    disk: Disk<'_>,
    bound: &PersistenceBound,
    depth: Depth,
) -> (Vec<Located>, Stops) {
    let jobs: Vec<(Vec<Step>, SnapshotCodecKind)> = (0..=n)
        .flat_map(|len| sequences(alphabet, len))
        .flat_map(|seq| codecs.iter().map(move |codec| (seq.clone(), *codec)))
        .collect();
    let workers = std::thread::available_parallelism().map_or(4, |n| n.get());
    let chunk = jobs.len().div_ceil(workers).max(1);
    let mut stops = Stops::new();
    let mut found: Vec<Located> = std::thread::scope(|scope| {
        let handles: Vec<_> = jobs
            .chunks(chunk)
            .map(|part| {
                std::thread::Builder::new()
                    .stack_size(32 << 20)
                    .spawn_scoped(scope, move || {
                        let mut seen = Seen::default();
                        let mut kept = Kept::default();
                        for (seq, codec) in part {
                            for located in explore(seq, *codec, disk, bound, depth, &mut seen) {
                                kept.keep(located);
                            }
                        }
                        (kept.into_vec(), seen.stops().clone())
                    })
                    .expect("spawn")
            })
            .collect();
        let mut all = Vec::new();
        for handle in handles {
            let (part, stopped) = handle.join().expect("worker");
            all.extend(part);
            for (stop, count) in stopped {
                *stops.entry(stop).or_default() += count;
            }
        }
        all
    });
    found.sort_by_key(|l| l.steps.len());
    let mut seen_signature = std::collections::BTreeSet::new();
    found.retain(|l| l.hyp.is_none() || seen_signature.insert(l.signature()));
    (found, stops)
}

/// Assert the INV-DUR contract over `found`, the findings of every sequence
/// up to `n` steps: no finding lacks a listed defect, and every listed defect
/// whose minimal trace fits in `n` steps still reproduces (so the list can
/// only shrink).
pub fn assert_only_expected_failures(found: &[Located], n: usize, bound: &PersistenceBound) {
    let unexplained: Vec<&Located> = found.iter().filter(|l| l.hyp.is_none()).collect();
    if let Some(first) = unexplained.first() {
        let invariants: Vec<String> = first
            .finding
            .kinds
            .iter()
            .map(|k| k.invariant().to_string())
            .collect();
        panic!(
            "{invariants:?}: {} unexplained findings; first on {:?}: {}\n{first:?}{}",
            unexplained.len(),
            first.steps,
            first.finding.detail,
            crate::explain::FIX
        );
    }
    let stale: Vec<_> = EXPECTED_FAILURES
        .iter()
        .filter(|entry| entry.applies(n, bound))
        .filter(|entry| !found.iter().any(|l| l.hyp == Some(entry.hypothesis)))
        .map(|entry| {
            (
                entry,
                format!("{}: not seen up to {n} steps", entry.summary),
            )
        })
        .collect();
    assert!(stale.is_empty(), "{}", stale_message(&stale));
}
