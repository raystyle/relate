//! ADR-0738's marker adoption — the one home for renaming a directory's
//! legacy ownership markers (`.cypherlite.lock` / `.cypherlite.writer`,
//! `CYPHERLITE-LOCK-v1` role bytes) to the adopted spelling
//! (`.relate.lock` / `.relate.writer`, `RELATE-LOCK-v1`), per family, at
//! a writable open or a reset. The shape follows ADR-0623's
//! engine-directory adoption: every refusing check speaks before any
//! rename, the guard is the writer lease, the rename is the host's
//! no-replace primitive, and a crash inside the window leaves a shape
//! the next writable open resumes. What differs from the
//! engine-directory adoption stays here: the two marker families
//! ([`LOCK_FAMILY`](super::LOCK_FAMILY) and
//! [`WRITER_FAMILY`](super::WRITER_FAMILY)), the per-family
//! classification, the role retype, and the read-only leg's refusal.

use std::io::Read;
use std::path::Path;
use std::time::Duration;

use relate_core::{Error, Result};

use super::adopt_rename;
use super::identity::{
    lstat_meta, wrong_role, LEGACY_ROOT_ROLE, LEGACY_WAL_ROLE, ROOT_ROLE, WAL_ROLE,
};
use super::{
    MarkerFamily, LEGACY_LOCK_MARKER, LEGACY_WRITER_LEASE, LOCK_FAMILY, LOCK_MARKER, WRITER_FAMILY,
    WRITER_LEASE,
};
use crate::vfs::native::lease::PreflightLease;
use crate::vfs::native::{native_entry_kind, NativeEntryKind};
use crate::vfs::NativeVfs;

/// One marker entry's shape (ADR-0738) — the file twin of the
/// engine-directory adoption's `EngineEntry`: the entry is absent, a
/// plain regular file (the shape the adoption renames), or anything
/// else (a directory, a symlink).
#[derive(Clone, Copy, PartialEq, Eq)]
enum MarkerEntry {
    Absent,
    File,
    Other,
}

/// ADR-0738's per-family adoption classification — the marker twin of
/// the engine-directory adoption's `EngineEntry::adoption` (ADR-0623):
/// the one verdict both marker families consult, so the family
/// adoptions, the guard, and the read-only leg can never disagree
/// about what the shapes mean — and every refusal names the file its
/// family actually carries. `AdoptedPresent` is the shape only the
/// lock family can still owe work on: its adopted name may carry
/// legacy role bytes (the torn-window resume); the writer lease carries
/// no bytes, so for that family the shape is finished.
#[derive(Clone, Copy, PartialEq, Eq)]
enum MarkerVerdict {
    /// No legacy entry: a fresh or already-adopted family, nothing to do.
    Nothing,
    /// The adopted name is present and the legacy one is not.
    AdoptedPresent,
    /// The legacy entry is a regular file and the adopted name is free:
    /// the rename proceeds.
    Proceed,
    /// A shape the adoption refuses, with the shared case.
    Refuse(MarkerRefusalCase),
}

/// ADR-0738's refusal cases, each carrying what renders it: the
/// offending marker name for a present non-regular entry, nothing for
/// the both-spellings hand repair (that text spells all four names
/// itself).
#[derive(Clone, Copy, PartialEq, Eq)]
enum MarkerRefusalCase {
    /// `name` exists and is not a regular file.
    NotRegular(&'static str),
    /// Both spellings of one marker family are present in the directory.
    BothSpellings,
}

/// One family's two entries, probed once with the family it belongs to
/// — the single read of the shapes the owed-check, the refusal check,
/// the guard derivation, and both family adoptions consume, so none of
/// them can disagree with another about what the directory carries or
/// which file a refusal names.
#[derive(Clone, Copy, PartialEq, Eq)]
struct MarkerPair {
    family: MarkerFamily,
    legacy: MarkerEntry,
    adopted: MarkerEntry,
}

impl MarkerPair {
    /// The one classification over this pair — the single entry point
    /// every consumer consults. Every cell is spelled, never a
    /// wildcard: a present non-regular legacy entry refuses identically
    /// beside every adopted shape, and spelling the three cells keeps
    /// that visible.
    fn adoption(self) -> MarkerVerdict {
        match (self.legacy, self.adopted) {
            (MarkerEntry::Absent, MarkerEntry::Absent) => MarkerVerdict::Nothing,
            (MarkerEntry::Absent, MarkerEntry::File) => MarkerVerdict::AdoptedPresent,
            (MarkerEntry::Absent, MarkerEntry::Other) => {
                MarkerVerdict::Refuse(MarkerRefusalCase::NotRegular(self.family.adopted))
            }
            (MarkerEntry::Other, MarkerEntry::Absent)
            | (MarkerEntry::Other, MarkerEntry::File)
            | (MarkerEntry::Other, MarkerEntry::Other) => {
                MarkerVerdict::Refuse(MarkerRefusalCase::NotRegular(self.family.legacy))
            }
            (MarkerEntry::File, MarkerEntry::Other) => {
                MarkerVerdict::Refuse(MarkerRefusalCase::NotRegular(self.family.adopted))
            }
            (MarkerEntry::File, MarkerEntry::File) => {
                MarkerVerdict::Refuse(MarkerRefusalCase::BothSpellings)
            }
            (MarkerEntry::File, MarkerEntry::Absent) => MarkerVerdict::Proceed,
        }
    }
}

/// ADR-0738's marker-adoption refusals, one wording per case: the hand
/// repair when both spellings or a non-regular entry is present, and
/// the adopt-at-writable-open refusal the read-only leg raises.
fn marker_refusal(dir: &Path, case: MarkerRefusalCase) -> Error {
    let text = match case {
        MarkerRefusalCase::NotRegular(name) => format!(
            "refusing to open: `{}/{name}` exists and is not a regular file; \
             remove it by hand and retry",
            dir.display()
        ),
        MarkerRefusalCase::BothSpellings => format!(
            "refusing to open: {} carries both the legacy \
             `{LEGACY_LOCK_MARKER}`/`{LEGACY_WRITER_LEASE}` markers and the \
             `{LOCK_MARKER}`/`{WRITER_LEASE}` spelling; delete the stale \
             legacy marker files by hand and retry",
            dir.display()
        ),
    };
    Error::storage(text)
}

/// Whether `e` is one of this module's authored refusals — the one
/// typed answer for a caller that must distinguish a refused shape
/// from any other storage error, spelled once here, beside the
/// constructor whose text it reads — `marker_refusal`'s own
/// `"refusing to open:"` prefix, this module's words and no other
/// module's (the read-only leg's repair shares its opening words with
/// the markdown sidecar's refusal, so that prefix discriminates
/// nothing and stays out). `Error::Storage` carries no case of its
/// own, so the authored prefix is the only discriminator there is.
#[cfg(test)]
pub(crate) fn is_marker_refusal(e: &Error) -> bool {
    let Error::Storage(text) = e else {
        return false;
    };
    text.starts_with("refusing to open:")
}

/// The read-only leg's adopt-at-writable-open refusal (ADR-0738):
/// read-only never adopts, so a store the adoption still owes work to
/// refuses closed naming the one writable open that adopts it.
fn unadopted_store_refusal(dir: &Path) -> Error {
    Error::storage(format!(
        "the store still carries the legacy \
         `{LEGACY_LOCK_MARKER}`/`{LEGACY_WRITER_LEASE}` markers at {}; \
         open it writable once to adopt the \
         `{LOCK_MARKER}`/`{WRITER_LEASE}` spelling",
        dir.display()
    ))
}

/// The marker-adoption rename failure (ADR-0738): the store keeps its
/// legacy spelling — a crash inside the window re-adopts at the next
/// writable open, and the no-replace primitive refuses a raced-in
/// adopted name instead of moving over it.
fn marker_rename_error(err: impl std::fmt::Display) -> Error {
    Error::storage(format!("adopting the legacy ownership marker: {err}"))
}

fn marker_entry(dir: &Path, name: &str) -> Result<MarkerEntry> {
    match lstat_meta(&dir.join(name))? {
        None => Ok(MarkerEntry::Absent),
        Some(meta) => Ok(match native_entry_kind(&meta) {
            NativeEntryKind::File => MarkerEntry::File,
            _ => MarkerEntry::Other,
        }),
    }
}

fn marker_pair(dir: &Path, family: MarkerFamily) -> Result<MarkerPair> {
    Ok(MarkerPair {
        family,
        legacy: marker_entry(dir, family.legacy)?,
        adopted: marker_entry(dir, family.adopted)?,
    })
}

/// The legacy role bytes under the adopted name (ADR-0738) — the
/// non-refusing core of the torn-window probe and the retype: legacy
/// root and wal roles map onto their adopted spellings; anything else —
/// empty, already-adopted, foreign — is `None`, never an error. What
/// each caller does with a `None` is its own policy: the retype skips
/// it, the pre-rename read refuses it through [`retyped_role`].
fn legacy_role(bytes: &[u8]) -> Option<&'static [u8]> {
    if bytes == LEGACY_ROOT_ROLE {
        return Some(ROOT_ROLE);
    }
    if bytes == LEGACY_WAL_ROLE {
        return Some(WAL_ROLE);
    }
    None
}

/// The role a legacy-typed marker retypes to (ADR-0738), for the arm
/// that is about to rename: empty stays empty (the open path's existing
/// role-write rules apply once the store is adopted), and foreign bytes
/// refuse through the one foreign-marker refusal, naming the path that
/// carries them — before any mutation.
fn retyped_role(legacy_bytes: &[u8], marker: &Path) -> Result<Option<&'static [u8]>> {
    if legacy_bytes.is_empty() {
        return Ok(None);
    }
    match legacy_role(legacy_bytes) {
        Some(role) => Ok(Some(role)),
        None => Err(wrong_role(marker)),
    }
}

/// The torn window's resume shape (ADR-0738): a crash between the
/// rename and the retype leaves the adopted lock carrying legacy role
/// bytes with nothing at the legacy spelling. The read is deliberately
/// lock-free — the owed-check must never contend with a live opener's
/// or refuser's lock on a file it is only peeking at — through the
/// crate's one lock-free regular-file opener (a final-component symlink
/// never opens), and capped at the admission reader's 128-byte window,
/// so a corrupt marker cannot make every writable open read it whole; a
/// file whose first window carries a legacy role plus a tail is
/// foreign, not torn. The probed entry decides whether there is
/// anything to read; a marker that vanishes between the probe and the
/// read is not torn (the lease below speaks for the shape it then
/// finds).
fn adopted_lock_torn(dir: &Path, lock: &MarkerPair) -> Result<bool> {
    if lock.adopted != MarkerEntry::File {
        return Ok(false);
    }
    // The shape probe said a regular file is there. A marker that
    // vanishes before the read is not torn — the typed absence idiom
    // decides that, and the open below then fails closed through its
    // own error only when something is genuinely mutating the store.
    if lstat_meta(&dir.join(LOCK_FAMILY.adopted))?.is_none() {
        return Ok(false);
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    relate_core::file_identity::nofollow(&mut opts);
    let file = NativeVfs::open_checked_existing(&dir.join(lock.family.adopted), &opts)?;
    let mut window = Vec::new();
    match file
        .take(crate::vfs::native::lease::MARKER_READ_WINDOW)
        .read_to_end(&mut window)
    {
        Ok(_) => Ok(legacy_role(&window).is_some()),
        // A marker exclusively held by a live refuser or opener (a
        // reset's lease, a lock_directory taker) cannot be peeked at on
        // Windows — byte-range locks block cross-handle reads. The
        // probe answers "cannot tell" and never acts on it: the lease
        // below hits the same lock and surfaces the contention as the
        // typed `Locked` it is. Unix flock is per-handle and never
        // blocks the read, so the arm is Windows-only.
        Err(err) if is_windows_lock_violation(&err) => Ok(false),
        Err(err) => Err(err.into()),
    }
}

/// The Windows "another handle holds this file or region" errno pair —
/// `ERROR_SHARING_VIOLATION` (32) and `ERROR_LOCK_VIOLATION` (33),
/// matched as values because std's decode leaves them `Uncategorized`
/// on this toolchain (the same direct-errno discipline
/// `exclusive_rename_unsupported` applies).
fn is_windows_lock_violation(err: &std::io::Error) -> bool {
    #[cfg(windows)]
    {
        matches!(err.raw_os_error(), Some(32) | Some(33))
    }
    #[cfg(not(windows))]
    {
        let _ = err;
        false
    }
}

/// Whether the probed pairs leave adoption work owed (ADR-0738): any
/// legacy entry in either family, or the torn lock's legacy bytes under
/// the adopted name. Fresh and already-adopted directories answer
/// `false` here — the one fact every entry point relies on to skip the
/// guard entirely.
fn pairs_owed(dir: &Path, lock: &MarkerPair, writer: &MarkerPair) -> Result<bool> {
    Ok(lock.legacy != MarkerEntry::Absent
        || writer.legacy != MarkerEntry::Absent
        || adopted_lock_torn(dir, lock)?)
}

/// Both families' probed pairs, by name (ADR-0738) — the lock family's
/// pair is the torn probe's subject, and no consumer reaches for a
/// family by array position.
#[derive(PartialEq, Eq)]
struct ProbedFamilies {
    lock: MarkerPair,
    writer: MarkerPair,
}

/// One family's refusing case (ADR-0738's fail-before-mutation), or
/// none: a family that will refuse — both spellings, or a non-regular
/// entry — does so before any rename the writable leg would run. A pure
/// verdict over one probe; whether that probe's refusal may *speak* is
/// the caller's authority question (a re-probed straddle can
/// manufacture a phantom refusal — see [`adoption_policy`]).
fn refused_shape(probed: &ProbedFamilies) -> Option<MarkerRefusalCase> {
    for pair in [probed.lock, probed.writer] {
        if let MarkerVerdict::Refuse(case) = pair.adoption() {
            return Some(case);
        }
    }
    None
}

/// Probe both families' pairs — refusal and owed-ness decide nothing
/// here (the policy entry below and the read-only leg decide).
fn classify_families(dir: &Path) -> Result<ProbedFamilies> {
    let [lock, writer] = MarkerFamily::ALL;
    Ok(ProbedFamilies {
        lock: marker_pair(dir, lock)?,
        writer: marker_pair(dir, writer)?,
    })
}

/// The one policy entry over a probe (ADR-0738): answer what the
/// directory's shape admits — refused work, owed work, or a finished
/// adoption. Runs before the guard and again under it — a racing
/// adoption between the two may finish the work, and a finished store
/// is never renamed.
///
/// The entry never raises a refusal itself, because one probe's
/// refusal is not authoritative: the probe's two `lstat`s — legacy,
/// then adopted — can straddle a racing adoption's rename (legacy seen
/// at the first, the rename landing, adopted seen at the second) and so
/// report both spellings of a family the disk never carried together.
/// The callers decide authority: a probe run under a held guard
/// excludes every racing rename and may refuse outright; an unguarded
/// one rides [`settle`]'s budget and raises only a refusal that
/// persists across it.
enum AdoptionPolicy {
    /// A refusing shape — the hand-repair cases (ADR-0738). Not yet
    /// authoritative: see the entry's doc.
    Refused(MarkerRefusalCase),
    /// Adoption work is still owed; the pairs are ready for the guard.
    Owed(ProbedFamilies),
    /// Fresh or already-adopted: nothing to do.
    Finished,
}

fn adoption_policy(dir: &Path) -> Result<AdoptionPolicy> {
    let probed = classify_families(dir)?;
    if let Some(case) = refused_shape(&probed) {
        return Ok(AdoptionPolicy::Refused(case));
    }
    if pairs_owed(dir, &probed.lock, &probed.writer)? {
        Ok(AdoptionPolicy::Owed(probed))
    } else {
        Ok(AdoptionPolicy::Finished)
    }
}

/// One guard attempt's three-way answer, consumed by the adoption loop
/// below: the held lease, a shape owing no guard, and a raced attempt
/// to re-probe for. `Raced` keeps a concurrent first open's effect
/// inside the loop — the other open holds the guard right now, or
/// finished the rename between this open's probe and its lock — instead
/// of surfacing an error about a lease file that no longer exists or a
/// contention the caller cannot act on.
enum GuardOutcome {
    /// The writer lease is held; this open's renames run under it.
    Held(PreflightLease),
    /// This writer shape owes no guard (nothing to rename or retype on
    /// the writer family; the no-replace rename is the lock family's
    /// own protection for the pre-ADR-0136 shape, ADR-0738).
    Unneeded,
    /// A concurrent adoption holds the lease or renamed it away between
    /// the probe and the lock: re-probe — a finished adoption exits, a
    /// still-owed store retries with a freshly derived guard.
    Raced,
}

/// The adoption's guard (ADR-0738), derived from the same writer-pair
/// classification the writer adoption consumes — the two can never
/// disagree about the shapes. A legacy writer to rename is guarded by
/// the legacy lease (a live pre-rename writer, including an old binary,
/// contends instead of being renamed under); the torn shape's retype is
/// guarded by the adopted lease (no legacy file remains, but the retype
/// must still exclude a concurrent writable opener). Every other writer
/// shape — nothing owed, or a refusal [`refused_shape`] raised before
/// this point — needs no guard. The lease is opened existing-only,
/// nonblocking (creating the legacy spelling is what the adoption
/// exists to remove). The guard covers markers present when it is
/// taken: a legacy file created after the probe by a concurrent
/// pre-rename binary is the documented-unsupported mixed-generation race
/// (ADR-0738), caught by the both-spellings refusal at the next open.
/// The temporary lock is the lease module's own unlock-on-drop guard,
/// not a second copy of it.
///
/// Contention and the vanished legacy lease are both [`Raced`](GuardOutcome::Raced),
/// not failures: the adopted spelling is the rename's destination, so
/// only the legacy spelling can vanish, and its absence between the
/// probe and this lock means a racing adoption is finishing the work —
/// the caller re-probes, and a holder that never releases (the
/// pre-rename writer ADR-0738 pins) exhausts the caller's attempts and
/// fails the open with the typed [`Error::Locked`].
fn writer_guard(dir: &Path, writer: MarkerVerdict) -> Result<GuardOutcome> {
    let lease = match writer {
        MarkerVerdict::Proceed => WRITER_FAMILY.legacy,
        MarkerVerdict::AdoptedPresent => WRITER_FAMILY.adopted,
        // A refusing writer shape never reaches the guard: the policy
        // entry answers `Refused` for a refusing shape before a guard
        // is derived, and the under-guard re-probe re-raises it. If
        // that invariant ever breaks, the guard fails closed on the
        // refusal instead of adopting unguarded — never silently.
        MarkerVerdict::Refuse(case) => return Err(marker_refusal(dir, case)),
        // Fresh or finished writer work owes no guard; the pre-ADR-0136
        // shape (no lease file at either spelling) is the no-replace
        // rename's own to protect (ADR-0738).
        MarkerVerdict::Nothing => return Ok(GuardOutcome::Unneeded),
    };
    match NativeVfs::lock_existing_writer_lease(dir, lease) {
        Ok(guard) => Ok(GuardOutcome::Held(guard)),
        Err(Error::Locked(_)) => Ok(GuardOutcome::Raced),
        Err(err) => {
            // Only the family table's legacy spelling — the rename's
            // source — can vanish between the probe and this lock; the
            // adopted spelling is the rename's destination and nothing
            // ever renames it away, so its absence is a genuine
            // failure that fails closed through its own error.
            if lease == WRITER_FAMILY.legacy && lstat_meta(&dir.join(lease))?.is_none() {
                return Ok(GuardOutcome::Raced);
            }
            Err(err)
        }
    }
}

/// Read a marker file's bytes under a shared lock at an explicit path —
/// the adoption's one spelling-aware read (admission's
/// `lock_and_read_marker` reads the adopted spelling only).
fn read_marker_at(path: &Path) -> Result<Vec<u8>> {
    let file = NativeVfs::lock_existing_regular_file(path)?;
    NativeVfs::read_locked_marker(&file, path)
}

/// Retype a marker's role bytes in place under a shared lock (ADR-0738)
/// — the lease layer's retype primitive, which truncates the longer
/// legacy byte string *inside* the Windows lock transition (a
/// shared-locked handle rejects `SetEndOfFile` there just as it rejects
/// `WriteFile`; the lease module's doc carries the full rationale). A
/// crash between the truncate and the write leaves an empty marker —
/// the admissible pre-ADR-0097 shape, healed by reset, the recorded
/// migration barrier for untyped markers.
fn write_marker_role(path: &Path, bytes: &[u8]) -> Result<()> {
    let file = NativeVfs::lock_existing_regular_file(path)?;
    NativeVfs::retype_under_shared_lock(&file, path, bytes)
}

/// Adopt one directory's lock-marker family (ADR-0738) — the one shared
/// classification, then this family's own post-verdict work: the retype
/// (a legacy-typed role before the rename, and the torn shape's legacy
/// bytes under the adopted name) is the lock family's alone, because
/// only the lock marker carries role bytes. A rename preserves the
/// inode — a rename, never a replace.
fn adopt_lock_marker(dir: &Path, pair: MarkerPair) -> Result<()> {
    match pair.adoption() {
        MarkerVerdict::Nothing => Ok(()),
        // The torn-window resume: retype only when the adopted name
        // still carries LEGACY role bytes. Already-adopted, empty, or
        // foreign bytes are not this arm's to touch — the family may be
        // fully finished while another still owes work, and foreign
        // bytes are admission's refusal.
        MarkerVerdict::AdoptedPresent => {
            let marker = dir.join(pair.family.adopted);
            if let Some(role) = legacy_role(&read_marker_at(&marker)?) {
                write_marker_role(&marker, role)?;
            }
            Ok(())
        }
        MarkerVerdict::Proceed => {
            // The role is read before the rename: foreign bytes refuse
            // before any mutation, and the read role picks the retype.
            let legacy_marker = dir.join(pair.family.legacy);
            let role = retyped_role(&read_marker_at(&legacy_marker)?, &legacy_marker)?;
            adopt_rename(&legacy_marker, &dir.join(pair.family.adopted))
                .map_err(marker_rename_error)?;
            if let Some(bytes) = role {
                write_marker_role(&dir.join(pair.family.adopted), bytes)?;
            }
            Ok(())
        }
        MarkerVerdict::Refuse(case) => Err(marker_refusal(dir, case)),
    }
}

/// Adopt one directory's writer-lease family (ADR-0738) — the one
/// shared classification, no post-verdict work: the lease file carries
/// no bytes, so an adopted spelling is finished work and adoption is
/// the rename alone.
fn adopt_writer_marker(dir: &Path, pair: MarkerPair) -> Result<()> {
    match pair.adoption() {
        MarkerVerdict::Nothing | MarkerVerdict::AdoptedPresent => Ok(()),
        MarkerVerdict::Proceed => adopt_rename(
            &dir.join(pair.family.legacy),
            &dir.join(pair.family.adopted),
        )
        .map_err(marker_rename_error),
        MarkerVerdict::Refuse(case) => Err(marker_refusal(dir, case)),
    }
}

/// How many times the writable leg re-probes a raced guard before the
/// open fails — sized with [`GUARD_RETRY_PAUSE`] to span a concurrent
/// adoption's whole guard-held window (two local renames and a retype,
/// milliseconds) many times over, while a holder that never releases
/// (a live pre-rename writer) fails within a bounded fraction of a
/// second instead of blocking the open indefinitely.
const GUARD_ATTEMPTS: usize = 8;

/// The pause between raced guard attempts, so a concurrent adoption
/// finishing its renames is observed on the next probe rather than
/// spun past.
const GUARD_RETRY_PAUSE: Duration = Duration::from_millis(10);

/// One owed attempt's outcome for the settlement driver: the work is
/// done, or the attempt hit contention and the driver re-probes. No
/// state carries between attempts; a leg that owes no attempt — the
/// read-only leg's owed action is the refusal itself — never produces
/// these values, because its error propagates through the driver
/// directly.
enum Attempt {
    /// The adoption finished, or the directory turned out to need
    /// none.
    Done,
    /// The guard was raced (see [`GuardOutcome::Raced`]), or an
    /// unguarded attempt met a racing first open: re-probe.
    Raced,
}

/// The writable leg's one attempt (ADR-0738): derive the guard the
/// probed writer shape yields, then run the regime that guard leaves
/// the directory in — authoritative under the held lease,
/// reconciling without one (the pre-ADR-0136 shape, no lease file at
/// either spelling, nothing to exclude a racing first open).
fn adopt_with_derived_guard(dir: &Path, before: &ProbedFamilies) -> Result<Attempt> {
    match writer_guard(dir, before.writer.adoption())? {
        GuardOutcome::Held(lease) => adopt_authoritatively(dir, lease),
        GuardOutcome::Unneeded => adopt_reconciling(dir, before),
        GuardOutcome::Raced => Ok(Attempt::Raced),
    }
}

/// Both families, in the one recorded order — lock first, writer
/// second (ADR-0738's sequencing: the lock's rename is what the
/// writer's guard expects to find at the adopted spelling) — the one
/// home of the order each regime hands its error policy to.
fn adopt_families(dir: &Path, owed: &ProbedFamilies) -> Result<()> {
    adopt_lock_marker(dir, owed.lock)?;
    adopt_writer_marker(dir, owed.writer)
}

/// The authoritative regime: under the held writer lease nothing can
/// rename, so every verdict the under-guard re-probe returns is final
/// — a refusal speaks at once (that probe cannot have straddled), and
/// a family adoption that fails is the genuine error.
fn adopt_authoritatively(dir: &Path, _lease: PreflightLease) -> Result<Attempt> {
    // The policy again, under the guard (see [`adoption_policy`]): a
    // racing adoption between the two probes may have finished the
    // work, and a finished store is never renamed.
    match adoption_policy(dir)? {
        AdoptionPolicy::Finished => Ok(Attempt::Done),
        AdoptionPolicy::Refused(case) => Err(marker_refusal(dir, case)),
        AdoptionPolicy::Owed(probed) => {
            adopt_families(dir, &probed)?;
            Ok(Attempt::Done)
        }
    }
}

/// The reconciling regime (the pre-ADR-0136 shape): no lease exists to
/// exclude a racing first open, so one rule governs every race the
/// attempt can meet — an error or refusal the immediate re-probe
/// *contradicts* is contention (the driver re-probes; its probe-level
/// arm remembers the refusal within the same budget), and only an
/// error the unchanged probe pair confirms is genuine. The comparison
/// is against the attempt's own probe pair, not a re-probe's owed-ness:
/// a racing winner mid-rename leaves the directory owed-looking (the
/// lock renamed but the writer not yet, or the retype mid-window), so
/// `Owed` alone cannot distinguish a race from a broken store — the
/// *changed* pair can.
fn adopt_reconciling(dir: &Path, before: &ProbedFamilies) -> Result<Attempt> {
    let owed = match adoption_policy(dir)? {
        AdoptionPolicy::Finished => return Ok(Attempt::Done),
        // Hand it back: the driver's next probe re-derives it and
        // remembers it — an unguarded refusal never speaks from inside
        // an attempt.
        AdoptionPolicy::Refused(_) => return Ok(Attempt::Raced),
        AdoptionPolicy::Owed(probed) => probed,
    };
    match adopt_families(dir, &owed) {
        Ok(()) => Ok(Attempt::Done),
        Err(err) => match adoption_policy(dir)? {
            // The racing first open finished the work, or left a
            // refusing shape behind: both are contention — the next
            // probe lands on Finished or remembers the refusal.
            AdoptionPolicy::Finished | AdoptionPolicy::Refused(_) => Ok(Attempt::Raced),
            // The re-probe still owes work: genuine only when the
            // directory probed exactly as this attempt found it — the
            // same pairs again — because a racing winner mid-rename
            // also leaves an owed-looking directory, with different
            // pairs than this attempt started from.
            AdoptionPolicy::Owed(reprobed) => {
                if reprobed == *before {
                    Err(err)
                } else {
                    Ok(Attempt::Raced)
                }
            }
        },
    }
}

/// One settlement driver for both legs (ADR-0738): the re-probe budget
/// a concurrent first open needs — the attempt count, the pause
/// cadence, and the remembered-refusal authority rule live here once —
/// and each leg supplies exactly its two decisions: its owed action
/// (the writable leg guards and adopts via [`adopt_with_derived_guard`]; the
/// read-only leg's owed action is its refusal, which propagates
/// straight through the driver) and its contended exit, the error a
/// budget exhausted with no refusal still remembered fails through
/// (the writable leg's typed [`Error::Locked`]; the read-only leg's
/// writable-repair refusal).
///
/// An unguarded probe's refusal never speaks on its own — it can
/// straddle a racing rename (see [`adoption_policy`]) — so the driver
/// remembers it, and any later non-refusing probe clears it: the exit
/// reflects the last observed state, never a refusal the disk already
/// contradicted. A refusal still remembered when the budget ends —
/// observed by the probes that carried it and never cleared by a later
/// live one — is the persistent, genuinely hand-mangled shape, and it
/// is the driver's exit.
///
/// The between-probes hook serves the resolution pins — the production
/// entries pass a no-op (the `lease_with` callback pattern); the pins
/// drive the disk between probes through it, deterministically, instead
/// of racing a wall-clock sleep against the budget.
fn settle_between_probes(
    dir: &Path,
    owed: impl Fn(&ProbedFamilies) -> Result<Attempt>,
    contended: impl Fn() -> Error,
    mut between_probes: impl FnMut(),
) -> Result<()> {
    let mut refusal = None;
    for _ in 0..GUARD_ATTEMPTS {
        match adoption_policy(dir)? {
            AdoptionPolicy::Finished => return Ok(()),
            // Not authoritative unguarded: remember it; the exit rule
            // (last observed state) clears it on any later live probe.
            AdoptionPolicy::Refused(case) => refusal = Some(marker_refusal(dir, case)),
            AdoptionPolicy::Owed(before) => {
                refusal = None;
                match owed(&before)? {
                    Attempt::Done => return Ok(()),
                    Attempt::Raced => (),
                }
            }
        }
        between_probes();
        std::thread::sleep(GUARD_RETRY_PAUSE);
    }
    Err(refusal.unwrap_or_else(contended))
}

/// ADR-0738's writable leg: adopt one directory's legacy ownership
/// markers in place. The open path calls it for the root (through
/// [`super::adopt_legacy_layout`], sequenced with the engine-directory
/// adoption) and, after the WAL path is resolved, for the WAL directory
/// (the engine-directory rename may have just moved the tree the WAL
/// markers live in); the reset and offline-adoption entry points call
/// it for their identities before they create any marker. Call it
/// unconditionally: fresh and already-adopted directories no-op here
/// before any lease is touched.
///
/// Concurrent first opens serialize through the settlement driver: a
/// racing adoption's guard contention or its vanished legacy lease
/// re-probes this one's policy, so the loser either finds the work
/// finished and proceeds or, against a holder that never releases,
/// fails with the typed [`Error::Locked`] instead of an error about a
/// lease file that no longer exists; a refusal seen under a held guard
/// refuses at once, and one that persists across the whole budget is
/// genuinely hand-mangled and refuses then.
pub(crate) fn adopt_legacy_markers(dir: &Path) -> Result<()> {
    adopt_legacy_markers_between_probes(dir, || ())
}

/// [`adopt_legacy_markers`] with the settlement driver's between-probes
/// hook exposed: the resolution pins drive the disk between probes
/// through this leg's own wiring, deterministically — production passes
/// a no-op.
fn adopt_legacy_markers_between_probes(dir: &Path, between_probes: impl FnMut()) -> Result<()> {
    settle_between_probes(
        dir,
        |before| adopt_with_derived_guard(dir, before),
        || Error::Locked(dir.display().to_string()),
        between_probes,
    )
}

/// ADR-0738's read-only leg: read-only never adopts, so a store the
/// adoption still owes work to refuses closed — through the same
/// per-family classification the writable adoption consults, so the
/// message always names the repair the writable open would actually
/// run: a family carrying both spellings names the hand repair, a
/// non-regular entry names the same removal the writable adoption
/// demands, a legacy entry or the torn lock names the one writable
/// open that adopts or finishes it. A directory with no markers at all
/// keeps the open path's own "requires an existing database" refusal.
/// A lexically distinct `wal` (the common case: the root's `wal/`
/// child) is probed after the root; a `wal` spelling equal to the root
/// skips the second probe. Alias spellings of one directory compare
/// unequal here — the probe pair is harmless (both probes are
/// read-only) and the lease that follows canonicalizes.
///
/// A refusal this leg's probe reports is re-probed within the writable
/// leg's budget before it speaks — an unguarded probe can straddle a
/// racing writable adoption's rename (see [`adoption_policy`]) — so a
/// read-only open racing an adoption fails closed with the repair the
/// store actually needs once the phantom resolves, never the hand
/// repair for a both-spellings shape the disk never carried.
pub(crate) fn refuse_unadopted_legacy_markers(root: &Path, wal: &Path) -> Result<()> {
    let second = (wal != root).then_some(wal);
    for dir in [Some(root), second].into_iter().flatten() {
        refuse_unadopted_dir_between_probes(dir, || ())?;
    }
    Ok(())
}

/// The read-only leg's one directory, through the shared driver: the
/// owed action is the refusal itself — work still owed names the one
/// writable open that adopts or finishes it, the recorded read-only
/// refusal, failing closed and succeeding on retry — and the contended
/// exit is the same repair, because contention with a live adoption is
/// unobservable from a read-only probe. The between-probes hook serves
/// the resolution pins, exactly as the writable leg's does.
fn refuse_unadopted_dir_between_probes(dir: &Path, between_probes: impl FnMut()) -> Result<()> {
    settle_between_probes(
        dir,
        |_: &ProbedFamilies| Err(unadopted_store_refusal(dir)),
        || unadopted_store_refusal(dir),
        between_probes,
    )
}

#[cfg(test)]
pub(crate) mod tests;
