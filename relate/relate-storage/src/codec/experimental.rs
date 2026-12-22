//! The experimental codec's shared machinery (ADR-0537): the checkpoint
//! image it publishes and reads, and the load tail its decoder hands off
//! to. One module cfg — the whole file compiles with the experimental
//! codec and not otherwise.

use relate_core::{Error, Result};
use relate_engine_api::GraphExport;

use super::catalog;
use super::model::SnapshotRows;
use super::Envelope;
use crate::snapshot::LoadedSnapshot;
use crate::StoreTarget;

/// The experimental codec's checkpoint image: the wire envelope plus the
/// format marker, the checkpoint theater and the catalog. The theater must
/// ride the image (not the codec payload) — the engine's marker discipline
/// and its forgery tests read it there, exactly as the Parquet manifest
/// carries it; the envelope and the catalog ride their own wire carriers,
/// flattened in, so the field sets are defined once.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct CodecManifest {
    pub(crate) format_version: u32,
    #[serde(flatten)]
    pub(crate) envelope: Envelope,
    #[serde(
        default,
        deserialize_with = "crate::manifest::deserialize_checkpoint_theater",
        skip_serializing_if = "Option::is_none"
    )]
    pub(crate) theater: Option<relate_engine_api::CheckpointTheater>,
    #[serde(flatten)]
    pub(crate) catalog: catalog::CatalogWire,
    /// Whether the store selects an ontology document — the content flag
    /// the format marker classifies against (ADR-0120 §8: the format
    /// follows the content), exactly as the Parquet manifest's
    /// `ontology_path` presence is its flag.
    #[serde(default)]
    pub(crate) has_ontology: bool,
}

/// Publish the experimental codec's manifest — the envelope, the format
/// marker (`version::manifest::version_for_write`) and the theater.
pub(crate) fn write_codec_manifest(
    target: &StoreTarget,
    cut: &crate::codec::cut::CheckpointCut<'_>,
    wire: catalog::CatalogWire,
) -> Result<crate::version::PublishedMarker> {
    let codec = target.snapshot_codec();
    // The LSN, the commit timestamp, the theater and the ontology document
    // all come off the cut: the pairing the cut exists for is made once, in
    // the type, not unpacked again at this call site.
    let ontology = cut.ontology_document();
    let checkpoint_lsn = cut.lsn();
    let commit_ts = cut.snapshot_ts();
    let theater = Some(cut.checkpoint_theater_for_write()?);
    let manifest = CodecManifest {
        // An experimental codec never writes wide parts: ADR-0534's
        // encoding belongs to the Parquet codec's parts.
        format_version: crate::version::manifest::version_for_write(
            ontology.is_some(),
            codec.writes_wide_parts(),
        ),
        envelope: Envelope {
            codec,
            checkpoint_lsn,
            commit_ts,
            query_engine: relate_engine_api::MEMORY_QUERY_ENGINE.to_owned(),
            write_engine: relate_engine_api::LOCAL_WRITE_ENGINE.to_owned(),
        },
        theater,
        catalog: wire,
        has_ontology: ontology.is_some(),
    };
    let bytes = serde_json::to_vec_pretty(&manifest).map_err(|e| Error::storage(e.to_string()))?;
    crate::snapshot::put_object(target, crate::snapshot::MANIFEST_JSON, &bytes)?;
    // The typed marker of the manifest this publication just stamped, so
    // every dump reports the published fact without re-deriving which
    // subsystem its loader classifies (ADR-0747).
    let published = crate::version::PublishedMarker::ManifestVersion(manifest.format_version);
    Ok(published)
}

/// Read it back, running the one format gate (ADR-0114 Decision 2 /
/// ADR-0127 Decision 2) before anything else inspects the manifest: the
/// marker classifies against the manifest's own ontology flag, the same
/// content fact the writer derived the version from.
pub(crate) fn read_codec_manifest(
    target: &StoreTarget,
) -> Result<Option<(CodecManifest, crate::version::SnapshotMarker)>> {
    // One read: the canonical optional getter owns the absence policy.
    let Some(bytes) = crate::snapshot::get_object_opt(target, crate::snapshot::MANIFEST_JSON)?
    else {
        return Ok(None);
    };
    let manifest: CodecManifest =
        serde_json::from_slice(&bytes).map_err(|e| Error::storage(e.to_string()))?;
    let marker = crate::version::manifest::gate(manifest.format_version, manifest.has_ontology)?;
    Ok(Some((manifest, marker)))
}

/// The manifest-implies-payload invariant every experimental loader
/// enforces: `read_codec_manifest` returning `Some` is proof a checkpoint
/// was published, so the payload that checkpoint names must exist — an
/// absent one is a damaged store, never a fresh one (serving an empty
/// graph would let the next checkpoint publish that emptiness over the
/// real data).
pub(crate) fn missing_payload(manifest: &CodecManifest, what: &str) -> Error {
    Error::storage(format!(
        "experimental codec store is damaged: {} names checkpoint lsn {} but its {what} is missing",
        crate::snapshot::MANIFEST_JSON,
        manifest.envelope.checkpoint_lsn,
    ))
}

/// The payload/manifest checkpoint-identity policy every experimental
/// loader enforces (the rkyv archive's cross-check): the payload names the checkpoint it was published
/// with, and a disagreement with the manifest is a torn publication (the
/// two halves publish separately) — the store is refused, never served.
/// The codec named in the message is the manifest envelope's own typed
/// fact, the one resolution already matched against this loader.
pub(crate) fn checkpoint_identity_mismatch(
    manifest: &CodecManifest,
    what: &str,
    payload_lsn: u64,
) -> Error {
    Error::storage(format!(
        "{} store is damaged: the {what} holds checkpoint lsn {payload_lsn} but {} names {}",
        manifest.envelope.codec,
        crate::snapshot::MANIFEST_JSON,
        manifest.envelope.checkpoint_lsn,
    ))
}

/// The payload content gate every experimental loader enforces (the JSON
/// codec's rule): the payload's own value-encoding marker must classify,
/// and the loader decodes with the marker it already holds. The gate's
/// verdict is deliberately discarded — the store-level marker the load
/// carries stays the manifest's (the format gate), exactly as before.
pub(crate) fn check_payload_encoding(payload_encoding: u64, has_ontology: bool) -> Result<()> {
    crate::version::value_encoding::gate(payload_encoding, has_ontology)?;
    Ok(())
}

/// Put a store object back the way a failed publication found it: a
/// previous object is rewritten, an object that did not exist before is
/// removed if the failed publication managed to create one, and nothing
/// is done when there is nothing to undo.
pub(crate) fn restore_object(
    target: &StoreTarget,
    name: &str,
    previous: Option<Vec<u8>>,
) -> Result<()> {
    match previous {
        Some(bytes) => crate::snapshot::put_object(target, name, &bytes),
        None if crate::snapshot::object_exists(target, name)? => target.vfs.remove_file(name),
        None => Ok(()),
    }
}

/// Fold a rollback failure into the publication error the caller sees: a
/// restore that itself failed leaves a store the load must refuse, so it
/// is never swallowed. The message is rewritten through
/// [`crate::map_message`], so the error keeps its variant and its one
/// display prefix instead of nesting a second one.
pub(crate) fn publication_failure(error: Error, rollback: Result<()>) -> Error {
    match rollback {
        Ok(()) => error,
        Err(rollback) => crate::map_message(error, |message| {
            format!("{message} (and the rollback failed: {rollback})")
        }),
    }
}

/// The staged-object publication swap — the one policy every fixed-name
/// payload object publishes through (the rkyv archive, the Vortex codec's
/// payload manifest): the caller has already written the new bytes to
/// `staging`; this moves the live object aside to `backup` by rename and
/// the staging object into the live name, so the live name never holds a
/// half-written payload and the previous payload stays recoverable at
/// `backup`. [`restore_swapped_object`] rolls the move back. A hard crash
/// between the two renames is the family's recorded window: the next
/// publication replaces both strays, never adopts one.
pub(crate) fn swap_object_in(
    target: &StoreTarget,
    what: &str,
    live: &str,
    staging: &str,
    backup: &str,
) -> Result<()> {
    if crate::snapshot::object_exists(target, live)? {
        // A stale backup from an interrupted publication is replaced, not
        // adopted.
        if crate::snapshot::object_exists(target, backup)? {
            target.vfs.remove_file(backup)?;
        }
        target.vfs.rename(live, backup)?;
    }
    target.vfs.rename(staging, live).map_err(|err| {
        publication_failure(
            Error::storage(format!("{what} publication failed: {err}")),
            restore_swapped_object(target, live, backup),
        )
    })
}

/// The staged-payload publication protocol — the one sequence every
/// fixed-name payload object publishes through (the rkyv archive, the
/// Vortex codec's payload manifest): the caller holds the new payload's
/// bytes; this stages them, captures the previous envelope, swaps the
/// staged object into the live name (the previous live aside to
/// `backup`), and publishes the envelope — rolling BOTH back when the
/// envelope publish fails, so neither half of a checkpoint is ever left
/// published alone and a failed checkpoint leaves the previous one
/// loadable instead of a store every later open refuses. The staged
/// write never touches a live name, and the swap is rename-only (the
/// previous payload is never read back).
/// The three object names a staged publication moves through — the
/// caller's codec-local constants, bound once.
pub(crate) struct StagedNames<'a> {
    /// What the payload is, in the publication-failure messages.
    pub what: &'a str,
    /// The live name the swap installs into.
    pub live: &'a str,
    /// The staging name the caller's bytes are written under.
    pub staging: &'a str,
    /// The backup name the previous live object waits at.
    pub backup: &'a str,
}

pub(crate) fn publish_staged_payload(
    target: &StoreTarget,
    names: &StagedNames<'_>,
    staged: &[u8],
    cut: &crate::codec::cut::CheckpointCut<'_>,
    wire: catalog::CatalogWire,
) -> Result<crate::version::PublishedMarker> {
    crate::snapshot::put_object(target, names.staging, staged)?;
    let previous = crate::snapshot::get_object_opt(target, crate::snapshot::MANIFEST_JSON)?;
    swap_object_in(target, names.what, names.live, names.staging, names.backup)?;
    let published = match write_codec_manifest(target, cut, wire) {
        Ok(published) => published,
        Err(error) => {
            let rollback = restore_swapped_object(target, names.live, names.backup)
                .and_then(|()| restore_object(target, crate::snapshot::MANIFEST_JSON, previous));
            return Err(publication_failure(error, rollback));
        }
    };
    // The protocol's own residue, retired by the protocol: the backup
    // the swap created and any staging stray a failed earlier publication
    // left are dropped best-effort once the envelope has published — a
    // cleanup failure leaves harmless strays, never a wrongly reported
    // checkpoint — so no caller remembers its own retirement idiom.
    let _ = target.vfs.remove_file(names.backup);
    let _ = target.vfs.remove_file(names.staging);
    Ok(published)
}

/// [`swap_object_in`]'s rollback: whatever the failed publication left at
/// the live name goes, and the backup returns to the live name.
pub(crate) fn restore_swapped_object(target: &StoreTarget, live: &str, backup: &str) -> Result<()> {
    if crate::snapshot::object_exists(target, live)? {
        target.vfs.remove_file(live)?;
    }
    if crate::snapshot::object_exists(target, backup)? {
        target.vfs.rename(backup, live)?;
    }
    Ok(())
}

/// The experimental codec's shared load tail: rebuild the graph from the
/// decoded rows (the shared `SnapshotRows::into_graph`), floor its commit
/// ts from the manifest envelope, and assemble the [`LoadedSnapshot`] —
/// everything after a codec's own row decode. The manifest's ontology
/// flag and the decoded payload's document are cross-checked here: the
/// content fact is written to both carriers, so a store where they
/// disagree is a corrupt or forged image and fails closed.
pub(crate) fn assemble_loaded<G: relate_engine_api::SnapshotGraph>(
    rows: SnapshotRows,
    manifest: &CodecManifest,
    ontology: Option<String>,
    marker: crate::version::SnapshotMarker,
) -> Result<LoadedSnapshot<G>> {
    if manifest.has_ontology != ontology.is_some() {
        return Err(Error::storage(format!(
            "manifest {} the ontology document the payload {}",
            if manifest.has_ontology {
                "names"
            } else {
                "does not name"
            },
            if ontology.is_some() {
                "carries"
            } else {
                "does not carry"
            },
        )));
    }
    let (envelope_commit_ts, checkpoint_lsn) = manifest.envelope.envelope_meta()?;
    let graph = rows.into_graph(
        manifest.catalog.clone(),
        envelope_commit_ts,
        manifest.theater.clone(),
    )?;
    Ok(LoadedSnapshot::loaded(
        graph,
        checkpoint_lsn,
        ontology,
        marker,
    ))
}
