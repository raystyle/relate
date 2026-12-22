//! Which defect a finding belongs to, decided from the crash image and trace.
//!
//! A confirmed defect is not fixed in the model change: it is a named entry of
//! [`EXPECTED_FAILURES`], and a finding is accepted only when its image shows
//! that defect's signature. Anything else is a new failure and fails the test.

use relate_storage::SnapshotCodecKind;
use relate_test_support::crash_vfs::{crash_image, CrashImage, Persistence, VfsEvent};

use relate_test_support::crash_vfs::PersistenceBound;

use crate::oracle::{Ctx, Finding, Invariant, Kind};
use crate::sut::{Model, Step};

/// A hypothesis about the WAL and publication protocol (design section 8).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Hyp {
    /// An LSN hole across segments: a complete frame survives above a lost one.
    H1,
    /// A zero-filled extended tail.
    H3,
    /// A reopened WAL treats the segment it adopts as synced, so a rotation
    /// skips its barrier and a frame written before the restart can be lost
    /// beneath later durable frames (found by the model).
    H8,
}

/// One confirmed defect awaiting its tracking record.
pub struct ExpectedFailure {
    pub hypothesis: Hyp,
    /// The tracking record.
    pub ticket: &'static str,
    pub invariant: Invariant,
    pub summary: &'static str,
    /// The shortest sequence whose crash points exhibit it.
    pub minimal: &'static [Step],
    /// The codec the minimal trace runs under.
    pub codec: SnapshotCodecKind,
    /// Whether it needs the strict-POSIX policy (`EntryDurability::DirSyncOnly`).
    pub strict_posix_only: bool,
    /// Whether it needs the opt-in zero-fill crash kind.
    pub zero_fill: bool,
}

/// What a red crash-model run tells whoever hit it (ADR-0966): the list of
/// confirmed defects only shrinks.
pub const FIX: &str = "\nWhy it is a rule: ADR-0966: recovery must restore the durable prefix after any power cut (INV-DUR-1..3); the model lists every defect it confirmed and the list only shrinks.\nHow to fix: an unexplained finding is a new durability bug: fix the WAL or checkpoint code so recovery holds, and keep the minimal trace as a regression test. A listed defect that no longer reproduces was fixed: delete its entry. Never add an entry to pass.\nEscalate when: a finding cannot be fixed in the change that exposed it: file it with the trace and ask the human driver before listing it.\nAll gates: docs/testing/verification-gates.md";

/// The one failure message for expected failures that no longer reproduce:
/// names every such entry, then each entry's detail.
pub fn stale_message(stale: &[(&ExpectedFailure, String)]) -> String {
    let names: Vec<String> = stale
        .iter()
        .map(|(entry, _)| format!("{:?} ({})", entry.hypothesis, entry.ticket))
        .collect();
    let details: Vec<String> = stale
        .iter()
        .map(|(entry, detail)| format!("{:?} ({}): {detail}", entry.hypothesis, entry.invariant))
        .collect();
    format!(
        "defect no longer reproduces: remove {} from EXPECTED_FAILURES in {}\n{}{FIX}",
        names.join(", "),
        file!(),
        details.join("\n")
    )
}

impl ExpectedFailure {
    /// Whether a sweep of sequences up to `n` steps under `bound` must
    /// reproduce this defect: its minimal trace fits, the bound admits the
    /// crash kind it needs, and its codec is compiled.
    pub fn applies(&self, n: usize, bound: &PersistenceBound) -> bool {
        self.minimal.len() <= n && (!self.zero_fill || bound.zero_fill) && self.codec.is_compiled()
    }
}

/// The confirmed defects. The list may only shrink: the driver fails when an
/// entry stops reproducing, and fails on any finding no entry explains.
pub const EXPECTED_FAILURES: [ExpectedFailure; 3] = [
    ExpectedFailure {
        hypothesis: Hyp::H1,
        ticket: "REL8-3879",
        invariant: Invariant::Dur3,
        summary: "a relaxed rotation leaves a hole: the later segment's frames survive without the earlier one's",
        minimal: &[Step::AppendA, Step::RotateRelaxed, Step::AppendA, Step::Sync],
        codec: SnapshotCodecKind::Json,
        strict_posix_only: false,
        zero_fill: false,
    },
    ExpectedFailure {
        hypothesis: Hyp::H3,
        ticket: "REL8-3881",
        invariant: Invariant::Dur1,
        summary: "a zero-filled unsynced tail of the active segment makes the open fail on a zero payload length",
        minimal: &[Step::AppendA],
        codec: SnapshotCodecKind::Json,
        strict_posix_only: false,
        zero_fill: true,
    },
    ExpectedFailure {
        hypothesis: Hyp::H8,
        ticket: "REL8-3886",
        invariant: Invariant::Dur3,
        summary: "a reopened WAL marks the adopted segment synced, so the next rotation skips its barrier and a hole follows",
        minimal: &[
            Step::AppendA,
            Step::Restart,
            Step::Rotate,
            Step::AppendA,
            Step::Sync,
        ],
        codec: SnapshotCodecKind::Json,
        strict_posix_only: false,
        zero_fill: false,
    },
];

/// Whether the first frame missing from `img` was written, never barriered,
/// and then followed by a live restart: the open adopted its segment as synced.
fn lost_frame_predates_a_restart(
    model: &Model,
    trace: &[VfsEvent],
    img: &CrashImage,
) -> Option<bool> {
    let c = model.checkpoint_lsn(img).ok()?;
    let Some(frame) = model
        .commits
        .iter()
        .filter(|f| f.lsn > c)
        .find(|f| !f.complete_in(img))
    else {
        return Some(false);
    };
    Some(model.restarts.iter().any(|restart| {
        *restart >= frame.end_idx
            && !trace[frame.end_idx..*restart].iter().any(|event| {
                matches!(event, VfsEvent::FileSync { path } | VfsEvent::Barrier { path } if path == frame.path())
            })
    }))
}

/// What a listed defect's findings look like, decided before any image is
/// read: the finding kinds the defect may carry, the ones it must carry, and
/// the steps without which the sequence cannot produce it. A finding is the
/// defect only when every one of its kinds is allowed, every required kind is
/// present and the sequence has the enabling steps: a finding with an extra
/// kind, or from a sequence that cannot cause the defect, is a new failure
/// that happens to share an image shape with it.
struct Shape {
    allowed: &'static [Kind],
    required: &'static [Kind],
    enabled_by: fn(&[Step]) -> bool,
}

impl Shape {
    fn admits(&self, finding: &Finding, steps: &[Step]) -> bool {
        finding.kinds.iter().all(|kind| self.allowed.contains(kind))
            && self
                .required
                .iter()
                .all(|kind| finding.kinds.contains(kind))
            && (self.enabled_by)(steps)
    }
}

/// The relaxed rotation is the only step that rotates without a barrier.
pub(crate) fn uses_relaxed_rotation(steps: &[Step]) -> bool {
    steps.contains(&Step::RotateRelaxed)
}

/// A rotation (a `Rotate`, or a `Checkpoint`, which rotates first) after a
/// live restart: the rotation whose barrier the adopted segment's synced flag
/// skips.
pub(crate) fn rotates_after_a_restart(steps: &[Step]) -> bool {
    steps
        .iter()
        .position(|step| *step == Step::Restart)
        .is_some_and(|restart| {
            steps[restart..]
                .iter()
                .any(|step| matches!(step, Step::Rotate | Step::Checkpoint))
        })
}

/// No step is needed: the open alone creates the first segment.
fn any_sequence(_: &[Step]) -> bool {
    true
}

/// The kinds the hole defects (H1, H8) show: the complete frame above the
/// hole, the barriered commit recovery then drops (only once a barrier has
/// covered it: a crash before the barrier carries no such kind), and the
/// state that differs from the model's. Never an INV-DUR-2 kind: a finding
/// about the recovery open itself is not the hole's.
const HOLE_KINDS: &[Kind] = &[
    Kind::SuffixHole,
    Kind::BarrieredCommitLost,
    Kind::StateMismatch,
];

fn shape(hyp: Hyp) -> Shape {
    match hyp {
        Hyp::H1 => Shape {
            allowed: HOLE_KINDS,
            required: &[Kind::SuffixHole],
            enabled_by: uses_relaxed_rotation,
        },
        Hyp::H8 => Shape {
            allowed: HOLE_KINDS,
            required: &[Kind::SuffixHole],
            enabled_by: rotates_after_a_restart,
        },
        Hyp::H3 => Shape {
            allowed: &[
                Kind::OpenFailed,
                Kind::BarrieredCommitLost,
                Kind::SuffixHole,
            ],
            required: &[Kind::OpenFailed],
            enabled_by: any_sequence,
        },
    }
}

/// Whether opening `img` recovers exactly what the hole defects recover: the
/// checkpointed prefix plus every complete frame above it, the frames lost
/// to the hole simply absent (recovery skips the hole and replays what
/// survives), or, when the image holds a journaled checkpoint intent the open
/// rolls forward, that checkpoint's whole prefix. A recovery that fails, stops
/// early, replays something else or lands anywhere else is a different failure
/// with the same kinds.
fn recovery_skips_the_hole(model: &Model, codec: SnapshotCodecKind, img: &CrashImage) -> bool {
    let Ok(c) = model.checkpoint_lsn(img) else {
        return false;
    };
    let Ok((opened, _)) = crate::oracle::open_image(img, codec) else {
        return false;
    };
    let expected = relate_executor::Graph::default();
    for commit in &model.commits {
        if commit.lsn <= c || commit.complete_in(img) {
            expected
                .apply_redo(commit.ops.clone(), commit.lsn)
                .expect("model apply");
        }
    }
    let recovered = crate::sut::codec_state(codec, &opened);
    let rolled_forward = model
        .roll_forward_lsn(img)
        .ok()
        .flatten()
        .filter(|lsn| *lsn >= c)
        .map(|lsn| crate::sut::codec_state(codec, &model.prefix_graph(lsn)));
    recovered == crate::sut::codec_state(codec, &expected) || rolled_forward == Some(recovered)
}

/// The defect `finding` shows, if one is listed. `steps` is the sequence that
/// produced it.
pub fn explain(ctx: &Ctx<'_>, steps: &[Step], finding: &Finding) -> Option<Hyp> {
    structural(ctx.model, ctx.trace, steps, finding)
}

fn structural(model: &Model, trace: &[VfsEvent], steps: &[Step], finding: &Finding) -> Option<Hyp> {
    let img = finding.inner.clone().unwrap_or_else(|| {
        crash_image(trace, finding.at, &finding.persistence, &finding.policy)
            .expect("crash image of a recorded trace")
    });
    let shows = |hyp: Hyp| shape(hyp).admits(finding, steps).then_some(hyp);
    if matches!(finding.persistence, Persistence::ZeroFill { .. }) {
        return shows(Hyp::H3);
    }
    if finding.kinds.contains(&Kind::SuffixHole) {
        if !recovery_skips_the_hole(model, finding.codec, &img) {
            return None;
        }
        // A lost frame that predates a restart is H8's when the sequence
        // rotates after the restart; a relaxed rotation before it leaves the
        // same hole whatever the restart did (H1's cause is enough).
        let after_restart = lost_frame_predates_a_restart(model, trace, &img)?;
        return after_restart
            .then(|| shows(Hyp::H8))
            .flatten()
            .or_else(|| shows(Hyp::H1));
    }
    None
}
