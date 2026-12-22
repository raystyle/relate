//! The sampled tier (ADR-0985): sequences too long to enumerate, drawn by
//! `proptest` from a seeded stream, over the cut alphabet plus a *kill* inside
//! a step. A kill stops the process after a drawn number of mutating calls,
//! restarts it on what it left in the trace (`CrashVfs::revive`), and goes on;
//! a power cut continues on the pessimistic image. After the last step every
//! crash point of that step is judged by the same oracle, explainer and
//! `EXPECTED_FAILURES` as the exhaustive tiers: a finding passes only as a
//! listed defect.
//!
//! Deterministic: the seed is fixed unless `PROPTEST_RNG_SEED` is set (the
//! nightly job sets it per run), no clock is read, and the store is memory-backed.

use std::collections::BTreeSet;

use proptest::prelude::*;
use proptest::test_runner::{Config, RngSeed};
use relate_storage::SnapshotCodecKind;
use relate_test_support::crash_vfs::{crash_image, Persistence, PersistenceBound};

use crate::driver::{check_last_step, Located, Scope};
use crate::explain::{rotates_after_a_restart, uses_relaxed_rotation, Hyp, EXPECTED_FAILURES};
use crate::facts::CodecFacts;
use crate::oracle::{open_image, Depth, Disk, Kind, Seen};
use crate::sut::{epoch_steps, Run, Step, Stop, CUT_ALPHABET};

/// The seed every pull-request run draws from.
const PINNED_SEED: u64 = 0x5a_3b1ed;

/// The steps a kill can interrupt: a checkpoint's publication is not killed
/// mid-way (the model would have to record a half-published manifest), and a
/// restart or a cut is not a step that writes.
const KILLABLE: [Step; 4] = [Step::AppendA, Step::AppendB, Step::Sync, Step::Rotate];

/// The relaxed rotation is left to the exhaustive tiers. Its two listed
/// defects (H1's hole, H7's empty segment) compose in a long sequence into
/// images that carry both kinds at once, which no entry may admit (a strict
/// signature matches one defect alone, ADR-0985): sampling it would only
/// report listed defects as new ones.
fn sampled_steps() -> Vec<Step> {
    CUT_ALPHABET
        .iter()
        .copied()
        .filter(|step| *step != Step::RotateRelaxed)
        .collect()
}

/// One transition of a sampled sequence.
#[derive(Clone, Copy, Debug)]
enum Op {
    /// A step that runs to completion.
    Plain(Step),
    /// A killable step, the process dying after this many mutating calls (a
    /// budget the step may not use up, in which case it completes).
    Killed(Step, usize),
}

impl Op {
    fn step(self) -> Step {
        match self {
            Op::Plain(step) | Op::Killed(step, _) => step,
        }
    }
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        5 => prop::sample::select(sampled_steps()).prop_map(Op::Plain),
        3 => (prop::sample::select(&KILLABLE[..]), 0usize..40)
            .prop_map(|(step, after)| Op::Killed(step, after)),
    ]
}

fn config() -> Config {
    let mut config = Config::default();
    if matches!(config.rng_seed, RngSeed::Random) {
        config.rng_seed = RngSeed::Fixed(PINNED_SEED);
    }
    config
}

/// Whether the epoch a power cut ended holds a cause of the hole the engine
/// recovers around: the relaxed rotation (H1), or a rotation after a restart
/// (H8).
fn before_the_last_cut(steps: &[Step]) -> bool {
    let cut = steps
        .iter()
        .rposition(|step| *step == Step::PowerCut)
        .expect("a cut stopped the run");
    let epoch = epoch_steps(&steps[..cut]);
    uses_relaxed_rotation(epoch) || rotates_after_a_restart(epoch)
}

/// A defect only the sampled tier reaches: a kill the exhaustive tiers cannot
/// continue past. Listed with its ticket and a witness that must keep
/// reproducing, so the list can only shrink, like `EXPECTED_FAILURES`
/// (ADR-0985 decision 6): a defect first found by a model extension is
/// admitted on a strict signature, never class-wide.
struct SampledFailure {
    ticket: &'static str,
    summary: &'static str,
    /// The codec the witness runs under.
    codec: SnapshotCodecKind,
    /// The shortest sequence found that shows it.
    witness: &'static [Op],
    /// Whether a finding of `run` over `steps` is this defect.
    shows: fn(&Run, &[Step], &Located) -> bool,
}

/// How a crash image was reached, from the finding's typed persistence.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Crash {
    /// The process died: nothing reordered, nothing lost.
    Kill,
    /// A directory-entry reordering.
    DirOrder,
}

impl Crash {
    fn is(self, persistence: &Persistence) -> bool {
        matches!(
            (self, persistence),
            (Crash::Kill, Persistence::Kill) | (Crash::DirOrder, Persistence::DirOrder { .. })
        )
    }
}

/// The signature of one listed vault defect: everything the finding carries
/// that tells it from another defect of the same kind.
struct VaultSignature {
    kind: Kind,
    crashes: &'static [Crash],
    /// The sequence ends with these steps (the witness's tail).
    ends_with: &'static [Step],
    /// For a state mismatch: the image holds the manifest of the checkpoint
    /// in flight (the last one the run published, above LSN 0) yet opens to
    /// exactly the previous checkpoint's nodes, fewer than that checkpoint's:
    /// all read from the image itself, not the message.
    rolled_back: bool,
    /// The engine's error text class, for an open failure: a finding carries
    /// no typed cause for it (the string-matched limitation), so it is a
    /// secondary check beside the kind, crash and sequence.
    detail: &'static str,
}

/// Whether `located` is a markdown-vault finding with `signature` on an image
/// inside a checkpoint publication. The finding carries no kind but the
/// signature's and, when the epoch rotates after a restart, the hole kinds of
/// H8 that the same image shows beside it.
fn vault_checkpoint_finding(
    run: &Run,
    steps: &[Step],
    located: &Located,
    signature: &VaultSignature,
) -> bool {
    let finding = &located.finding;
    let mut allowed = BTreeSet::from([signature.kind]);
    if rotates_after_a_restart(epoch_steps(steps)) {
        allowed.extend([Kind::SuffixHole, Kind::BarrieredCommitLost]);
    }
    let shape = CodecFacts::of(finding.codec).is_vault()
        && steps.last() == Some(&Step::Checkpoint)
        && ends_with_ignoring_restarts(steps, signature.ends_with)
        && signature
            .crashes
            .iter()
            .any(|crash| crash.is(&finding.persistence))
        && finding.kinds.contains(&signature.kind)
        && finding.kinds.is_subset(&allowed)
        && finding.detail.contains(signature.detail);
    shape && (!signature.rolled_back || image_rolled_back(run, finding))
}

/// Whether `steps` end with `tail`, a restart (a kill's own, which the
/// sampled tier adds after the step it interrupts) not counting.
fn ends_with_ignoring_restarts(steps: &[Step], tail: &[Step]) -> bool {
    let without: Vec<Step> = steps
        .iter()
        .copied()
        .filter(|step| *step != Step::Restart)
        .collect();
    without.ends_with(tail)
}

/// Whether the finding's image holds the in-flight checkpoint's manifest and
/// opens to the previous checkpoint's nodes, fewer than the in-flight one's.
fn image_rolled_back(run: &Run, finding: &crate::oracle::Finding) -> bool {
    let Some(&(_, _, pin)) = run.model.manifests.last() else {
        return false;
    };
    let Some(previous) = run
        .model
        .manifests
        .iter()
        .map(|(_, _, lsn)| *lsn)
        .filter(|lsn| *lsn < pin)
        .max()
    else {
        return false;
    };
    let nodes = |lsn: u64| run.model.prefix_graph(lsn).all_node_ids().len();
    let Ok(img) = crash_image(
        &run.vfs.trace(),
        finding.at,
        &finding.persistence,
        &finding.policy,
    ) else {
        return false;
    };
    run.model.checkpoint_lsn(&img) == Ok(pin)
        && nodes(previous) < nodes(pin)
        && open_image(&img, finding.codec)
            .is_ok_and(|(graph, _)| graph.all_node_ids().len() == nodes(previous))
}

/// The markdown vault's checkpoint publication writes a journal, the vault's
/// files and the manifest, and a crash image inside it can fail to recover.
/// One entry per distinct recovery, each a strict signature (codec, finding
/// kind alone, crash kind, the witness's tail, and for the state mismatch the
/// recovered node count and manifest LSN read from the image).
const SAMPLED_FAILURES: [SampledFailure; 4] = [
    SampledFailure {
        ticket: "REL8-4131",
        summary: "an image inside a checkpoint publication opens to a state missing commits the published manifest covers (the journal rolls the vault's files back after the manifest was published)",
        codec: SnapshotCodecKind::Markdown,
        witness: &[
            Op::Plain(Step::Checkpoint),
            Op::Plain(Step::AppendA),
            Op::Plain(Step::Checkpoint),
        ],
        shows: |run, steps, located| {
            vault_checkpoint_finding(
                run,
                steps,
                located,
                &VaultSignature {
                    kind: Kind::StateMismatch,
                    crashes: &[Crash::Kill, Crash::DirOrder],
                    ends_with: &[Step::Checkpoint],
                    rolled_back: true,
                    detail: "",
                },
            )
        },
    },
    SampledFailure {
        ticket: "REL8-4132",
        summary: "an image inside a checkpoint publication holds a journal intent without its pre-image record, and the open fails",
        codec: SnapshotCodecKind::Markdown,
        witness: &[Op::Plain(Step::Checkpoint), Op::Plain(Step::Checkpoint)],
        shows: |run, steps, located| {
            vault_checkpoint_finding(
                run,
                steps,
                located,
                &VaultSignature {
                    kind: Kind::OpenFailed,
                    crashes: &[Crash::DirOrder],
                    ends_with: &[Step::Checkpoint, Step::Checkpoint],
                    rolled_back: false,
                    detail: "missing .relate/checkpoint-journal/preimage.json",
                },
            )
        },
    },
    SampledFailure {
        ticket: "REL8-4133",
        summary: "an image inside a checkpoint publication holds vault files the manifest does not name, and the open refuses them as an external change",
        codec: SnapshotCodecKind::Markdown,
        witness: &[
            Op::Plain(Step::Checkpoint),
            Op::Plain(Step::AppendA),
            Op::Plain(Step::Checkpoint),
        ],
        shows: |run, steps, located| {
            vault_checkpoint_finding(
                run,
                steps,
                located,
                &VaultSignature {
                    kind: Kind::OpenFailed,
                    crashes: &[Crash::DirOrder],
                    ends_with: &[Step::Checkpoint, Step::AppendA, Step::Checkpoint],
                    rolled_back: false,
                    detail: "changed on disk while uncheckpointed writes were pending",
                },
            )
        },
    },
    SampledFailure {
        ticket: "REL8-4134",
        summary: "an image inside a checkpoint publication holds a node file with relationship links but not the file declaring the relationship type, and the open fails",
        codec: SnapshotCodecKind::Markdown,
        witness: &[
            Op::Plain(Step::Checkpoint),
            Op::Plain(Step::AppendB),
            Op::Plain(Step::Checkpoint),
        ],
        shows: |run, steps, located| {
            vault_checkpoint_finding(
                run,
                steps,
                located,
                &VaultSignature {
                    kind: Kind::OpenFailed,
                    crashes: &[Crash::DirOrder],
                    ends_with: &[Step::Checkpoint, Step::AppendB, Step::Checkpoint],
                    rolled_back: false,
                    detail: "holds map-form link entries but no file declares the relationship type",
                },
            )
        },
    },
];

/// What a sampled sequence left: the run, the sequence it took and the
/// findings of its last step no listed hole defect explains.
struct Ran {
    run: Run,
    steps: Vec<Step>,
    unexplained: Vec<Located>,
}

/// Run `ops`. `Ok(None)` when the run ends where the model cannot judge it
/// and the stop is an allowed one; `Err` for any other stop.
fn ran(
    ops: &[Op],
    codec: SnapshotCodecKind,
    bound: &PersistenceBound,
) -> Result<Option<Ran>, String> {
    let mut run = Run::on_memory(codec);
    let mut steps = Vec::new();
    let (mut lo, mut hi) = (0, run.vfs.trace().len());
    for op in ops {
        lo = hi;
        steps.push(op.step());
        match *op {
            Op::Plain(step) => run.apply(step),
            Op::Killed(step, after) => {
                // A kill that interrupts the step restarts the process: the
                // sequence holds that restart (it adopts the segment, H8).
                if run.apply_killed(step, after) {
                    steps.push(Step::Restart);
                }
            }
        }
        hi = run.vfs.trace().len();
        if op.step() == Step::PowerCut {
            lo = hi;
        }
    }
    if let Some(stop) = run.stopped() {
        return match stop {
            Stop::StalePin => Ok(None),
            // A cut is the one image that can lose a frame beneath a later
            // one; the relaxed rotation's hole (H1), or a restart's adopted
            // segment (H8), is its only listed cause.
            Stop::CutRecoveredElsewhere if before_the_last_cut(&steps) => Ok(None),
            other => Err(format!("stopped at {other:?}: {ops:?}")),
        };
    }
    if steps.last() == Some(&Step::PowerCut) {
        return Ok(None);
    }
    let scope = Scope {
        codec,
        disk: Disk::Memory,
        bound,
        depth: Depth::Recovery,
    };
    let unexplained = check_last_step(&run, &steps, (lo, hi), &scope, &mut Seen::default())
        .into_iter()
        .filter(|located| located.hyp.is_none())
        .collect();
    Ok(Some(Ran {
        run,
        steps,
        unexplained,
    }))
}

/// Whether every step of `ops` is checked: `Ok(())` when each unexplained
/// finding is a listed sampled defect, `Err` carrying the first that is not.
fn check(ops: &[Op], codec: SnapshotCodecKind) -> Result<(), String> {
    let Some(ran) = ran(ops, codec, &CodecFacts::of(codec).sampled_bound())? else {
        return Ok(());
    };
    let listed = |located: &Located| {
        SAMPLED_FAILURES
            .iter()
            .any(|entry| (entry.shows)(&ran.run, &ran.steps, located))
    };
    match ran.unexplained.iter().find(|located| !listed(located)) {
        Some(located) => Err(format!(
            "unexplained finding on {ops:?}: {}",
            located.finding.detail
        )),
        None => Ok(()),
    }
}

/// Each listed sampled defect still reproduces on its witness; a fix retires
/// its entry.
#[test]
fn the_listed_sampled_defects_still_reproduce() {
    for entry in &SAMPLED_FAILURES {
        let shown = ran(entry.witness, entry.codec, &PersistenceBound::default())
            .expect("the witness runs to its last step")
            .is_some_and(|ran| {
                ran.unexplained
                    .iter()
                    .any(|located| (entry.shows)(&ran.run, &ran.steps, located))
            });
        assert!(
            shown,
            "defect no longer reproduces: remove {} from SAMPLED_FAILURES ({})",
            entry.ticket, entry.summary
        );
    }
}

/// Negative control for the lost-commit entry's signature: it matches the
/// finding it lists, and none of the near misses (another crash kind, an image
/// that still holds the checkpoint's nodes, another failure kind, another
/// entry's finding).
#[test]
fn the_lost_commit_signature_matches_only_its_own_finding() {
    let entry = &SAMPLED_FAILURES[0];
    let got = ran(entry.witness, entry.codec, &PersistenceBound::default())
        .expect("the witness runs")
        .expect("the witness has a last step");
    let hit = got
        .unexplained
        .iter()
        .find(|located| (entry.shows)(&got.run, &got.steps, located))
        .expect("the witness shows the listed defect");
    let shows = |located: &Located, steps: &[Step]| (entry.shows)(&got.run, steps, located);
    let mut other_crash = hit.clone();
    other_crash.finding.persistence = Persistence::PowerLoss;
    assert!(!shows(&other_crash, &got.steps));
    // The final image holds every node the checkpoint covers: no state is lost.
    let mut whole = hit.clone();
    whole.finding.at = got.run.vfs.trace().len();
    assert!(!shows(&whole, &got.steps));
    let mut other_kind = hit.clone();
    other_kind.finding.kinds = BTreeSet::from([Kind::OpenFailed]);
    assert!(!shows(&other_kind, &got.steps));
    let mut elsewhere = hit.clone();
    elsewhere.finding.codec = SnapshotCodecKind::Json;
    assert!(!shows(&elsewhere, &got.steps));
    // The open failures of the other entries are not this one's.
    for other in &SAMPLED_FAILURES[1..] {
        assert!(!got.unexplained.iter().any(|located| (entry.shows)(
            &got.run, &got.steps, located
        ) && (other.shows)(
            &got.run, &got.steps, located
        )));
    }
    // Not a checkpoint publication.
    assert!(!shows(hit, &[Step::AppendA]));
}

/// The exclusion above lasts only while H1 is listed: once its entry is gone
/// the relaxed rotation has no known defect to compose into an unlistable
/// image, so the sampled tier must draw it again.
#[test]
fn the_relaxed_rotation_is_sampled_once_h1_is_fixed() {
    let h1_listed = EXPECTED_FAILURES.iter().any(|e| e.hypothesis == Hyp::H1);
    let excluded = !sampled_steps().contains(&Step::RotateRelaxed);
    assert!(
        h1_listed || !excluded,
        "H1 is no longer in EXPECTED_FAILURES: draw Step::RotateRelaxed in `sampled_steps` and in `KILLABLE`'s sibling strategies again"
    );
}

proptest! {
    #![proptest_config(config())]

    /// INV-DUR-1 and INV-DUR-3 over sequences of up to 10 transitions with
    /// kills and power cuts, on every codec the build has, the markdown vault included.
    #[test]
    fn inv_dur_sampled_sequences_with_kills_and_cuts_hold(
        ops in prop::collection::vec(op(), 1..=10),
    ) {
        for codec in crate::driver::sampled_codecs() {
            check(&ops, codec).map_err(TestCaseError::fail)?;
        }
    }
}
