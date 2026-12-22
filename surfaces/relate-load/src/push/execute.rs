//! Push execution (ADR-0401 §2/§4/§6): pre-read the remote's current keyed
//! rows per entity (one Query API SELECT per label/type group), classify
//! every planned row against them (created / updated / skipped with its
//! reason, `--updated-at` conflict decisions), then send the applying rows
//! as batched parameterized statements through the shared Query API v2
//! client. A failing batch fails the push with the statement, the batch's
//! row offset, and which batches had already landed — never a silent
//! partial state.

use std::collections::BTreeMap;
use std::time::Instant;

use relate::Value;
use serde_json::Value as Json;

use super::plan::{
    EntityBody, EntityFacts, IdentityLayout, Keyed, PlanRow, PlannedEntity, PushPlan,
};
use super::policy::{resolve_candidate, updated_at_decision, ConflictDecision, UpdatePolicy};
use super::report::{BatchSize, EntityReport, Outcome, PushReport, Totals};
use super::statement::pre_read_statement;
use super::wire::{encode_value, envelope_rows, write_row, TypedRequestVersion, ROWS_PARAM};
use super::PushOutcome;
use crate::{http, LoadError, PushOpts};

/// Execute the plan (not a dry run): pre-read, classify, write, report.
/// A failed batch yields `PushOutcome::Partial`: the partial report,
/// exactly which batches landed, plus the failure (ADR-0401 §6).
pub(crate) fn execute(
    opts: &PushOpts,
    batch_size: BatchSize,
    plan: &PushPlan,
    started: Instant,
) -> PushOutcome {
    let mut entities: Vec<EntityReport> = Vec::with_capacity(plan.entities.len());
    let mut sent = Totals::default();
    let mut failure: Option<LoadError> = None;
    let mut iter = plan.entities.iter();
    for entity in &mut iter {
        let facts = entity.report_facts();
        let mut report = EntityReport::from_facts(&facts);
        let outcome = run_entity(opts, batch_size, entity, &facts, &mut report, &mut sent);
        entities.push(report);
        if let Err(error) = outcome {
            failure = Some(error);
            break;
        }
    }
    // An entity already failed: the rest were never attempted — planned
    // totals, no batches, no writes.
    entities.extend(iter.map(EntityReport::planned));
    let report = PushReport::build(false, entities, &sent, started.elapsed());
    match failure {
        None => PushOutcome::Completed(report),
        Some(error) => PushOutcome::Partial { report, error },
    }
}

/// The dry-run report (ADR-0401 §6): planned counts, merge keys, statement
/// shapes, batch counts — without touching the remote.
pub(crate) fn dry_run_report(
    batch_size: BatchSize,
    plan: &PushPlan,
    started: Instant,
) -> PushReport {
    let entities: Vec<EntityReport> = plan
        .entities
        .iter()
        .map(|entity| EntityReport::dry_run(batch_size, entity))
        .collect();
    PushReport::build(true, entities, &Totals::default(), started.elapsed())
}

/// One entity's classification → batched writes, one orchestrator over
/// the phase helpers. Mutates the entity's report counters as it goes,
/// so a mid-entity failure still reports what landed.
fn run_entity(
    opts: &PushOpts,
    batch_size: BatchSize,
    entity: &PlannedEntity,
    facts: &EntityFacts<'_>,
    report: &mut EntityReport,
    sent: &mut Totals,
) -> Result<(), LoadError> {
    let EntityBody::Written { group, .. } = facts.body else {
        return Ok(());
    };
    let apply = classify(opts, entity, facts, report)?;
    send_batches(
        opts,
        batch_size,
        &facts.name,
        group.statement,
        &apply,
        report,
        sent,
    )
}

/// The classification phase (ADR-0401 §4): which of the entity's rows
/// apply, each with the outcome it will count as once its batch lands —
/// the one owner of the keyed-ness decision. The never-written skips
/// (`skipped_policy`, `skipped_remote_newer`) count here, at decision
/// time. An unkeyed CREATE group has no identity to classify by: its
/// rows apply wholesale, all created (documented in --help). A keyed
/// group pre-reads the remote and folds the decision table over the map.
fn classify<'a>(
    opts: &PushOpts,
    entity: &'a PlannedEntity,
    facts: &EntityFacts<'a>,
    report: &mut EntityReport,
) -> Result<Vec<(&'a PlanRow, Outcome)>, LoadError> {
    let rows = facts.rows();
    let Some(keyed) = entity.keyed() else {
        return Ok(rows.iter().map(|row| (row, Outcome::Created)).collect());
    };
    let remote = pre_read(opts, &facts.name, &keyed)?;
    classify_keyed(opts, &facts.name, rows, &keyed, &remote, report)
}

/// Fold the pre-read map over the entity's rows, recording policy and
/// remote-newer skips on `report` at decision time and returning the
/// applying rows.
fn classify_keyed<'a>(
    opts: &PushOpts,
    name: &str,
    rows: &'a [PlanRow],
    keyed: &Keyed<'_>,
    remote: &BTreeMap<String, Option<Value>>,
    report: &mut EntityReport,
) -> Result<Vec<(&'a PlanRow, Outcome)>, LoadError> {
    let policy = keyed.policy;
    let mut apply: Vec<(&'a PlanRow, Outcome)> = Vec::new();
    for row in rows {
        let identity = row_identity(&keyed.layout, name, row)?;
        // One lookup decides the three-way fact: absent on the remote
        // (a new row), present without a candidate, present with one.
        let remote_value = match remote.get(&identity) {
            None => {
                apply.push((row, Outcome::Created));
                continue;
            }
            Some(value) => value.as_ref(),
        };
        if policy == UpdatePolicy::Skip {
            report.skipped_policy += 1;
            continue;
        }
        let local = resolve_candidate(row.props(), &opts.updated_at);
        let decision = match (local, remote_value) {
            (Some(local), Some(remote)) => updated_at_decision(local, remote),
            // No candidate named, or a candidate missing on either side:
            // no conflict to decide, the scoped policy applies
            // (ADR-0401 §4).
            _ => ConflictDecision::Apply,
        };
        match decision {
            ConflictDecision::Apply => apply.push((row, Outcome::Updated)),
            ConflictDecision::RemoteNewer => report.skipped_remote_newer += 1,
            ConflictDecision::Incomparable => apply.push((row, Outcome::UpdatedIncomparable)),
        }
    }
    Ok(apply)
}

/// One batched slice of an entity's applying rows — the value the
/// sender and the failure constructor share: the 1-based number a
/// failure names the batch by, the offset of its first row in the
/// entity's row list, and the rows themselves.
struct Batch<'a> {
    no: usize,
    offset: usize,
    rows: &'a [(&'a PlanRow, Outcome)],
}

impl Batch<'_> {
    /// The one failure context a rejected write batch carries
    /// (ADR-0401 §6): the offending statement rides the error — the
    /// parameters themselves stay off stderr, a 1000-row batch is not
    /// printable — and the row range names exactly which rows of the
    /// entity the statement carried. A `Push` failure re-enters as the
    /// detail, so the message carries one `push failed:` prefix, not
    /// two. A 415 is the one non-2xx interpreted here: the dialect
    /// version is value-derived, so the batch provably carries the tag
    /// that gates the dialect the server rejected — the push side's
    /// knowledge, named here
    /// ([`TypedRequestVersion::rejection_hint`]).
    fn failure(
        &self,
        name: &str,
        statement: &str,
        version: TypedRequestVersion,
        error: LoadError,
    ) -> LoadError {
        let detail = match error {
            LoadError::Http { status: 415, reply } => format!(
                "HTTP 415: the server rejected the typed request media type {} ({reply}); {}",
                version.media_type(),
                version.rejection_hint(),
            ),
            LoadError::Push(detail) => detail,
            other => other.to_string(),
        };
        LoadError::Push(format!(
            "batch {no} of {name} (rows {offset}..{end}) failed: {detail}\nstatement: {statement}",
            no = self.no,
            offset = self.offset,
            end = self.offset + self.rows.len(),
        ))
    }
}

/// The batched writes (ADR-0401 §6): one parameterized statement per
/// `--batch-size` slice, one failure context per batch. `batches` and the
/// created/updated counters count what actually landed: each batch's
/// outcomes are recorded only after its statement succeeded, and each
/// batch is sent the moment its rows are built, so the wire form of an
/// entity is never held whole (ADR-0555).
fn send_batches(
    opts: &PushOpts,
    batch_size: BatchSize,
    name: &str,
    statement: &str,
    writes: &[(&PlanRow, Outcome)],
    report: &mut EntityReport,
    sent: &mut Totals,
) -> Result<(), LoadError> {
    for (no, offset, rows) in batch_size.batches(writes) {
        // The slice's three facts become one value here, and only here —
        // everything downstream (the sender, the failure constructor)
        // reads the whole batch.
        let batch = Batch { no, offset, rows };
        let body_bytes = send_one_batch(opts, name, statement, &batch)?;
        sent.statements += 1;
        sent.rows += batch.rows.len();
        sent.bytes += body_bytes;
        report.batches += 1;
        report.record_landed(batch.rows.iter().map(|&(_, outcome)| outcome));
    }
    Ok(())
}

/// Send one batch: encode its rows, wrap them as the rows parameter —
/// which carries the typed request dialect the batch's values gate, the
/// lowest version that carries them, so a batch of base types reaches
/// servers that reject newer typed-JSON versions (e.g. Neo4j 2026.04
/// stopping at v1.1) while a batch carrying version-gated tags still
/// asks for the dialect it needs — POST, and return the serialized
/// request body's byte count. A failure carries the batch's full
/// context ([`Batch::failure`]).
fn send_one_batch(
    opts: &PushOpts,
    name: &str,
    statement: &str,
    batch: &Batch<'_>,
) -> Result<u64, LoadError> {
    let rows = batch
        .rows
        .iter()
        .map(|&(row, _)| write_row(name, row))
        .collect::<Result<Vec<_>, LoadError>>()?;
    // The rows parameter is the wire module's List-of-Map envelope under
    // the statements' one parameter name — and it carries the batch's
    // request dialect, the fold of its rows' versions, as the
    // envelope's own fact.
    let (rows_parameter, version) = envelope_rows(rows);
    let mut parameters = serde_json::Map::new();
    parameters.insert(ROWS_PARAM.into(), rows_parameter);
    http::run_query_typed_params(
        &opts.credentials,
        statement,
        &parameters,
        version.media_type(),
        opts.allow_plaintext,
    )
    .map(|(_, body_bytes)| body_bytes)
    .map_err(|error| batch.failure(name, statement, version, error))
}

/// Pre-read the remote's current rows for one entity: the identity columns
/// (merge key, endpoint keys, the keyed mode's resolved rel keys), then the
/// `--updated-at` candidate columns — decoded through the typed wire so
/// temporals and numbers compare as themselves. The result maps the
/// canonical identity string to the remote's first present candidate
/// (`None` when the remote row carries none).
fn pre_read(
    opts: &PushOpts,
    name: &str,
    keyed: &Keyed<'_>,
) -> Result<BTreeMap<String, Option<Value>>, LoadError> {
    let select = pre_read_statement(&keyed.target, &keyed.layout, &opts.updated_at)?;
    let key_len = keyed.layout.column_count();
    let mut remote: BTreeMap<String, Option<Value>> = BTreeMap::new();
    http::run_query_streaming_typed(
        &opts.credentials,
        &select,
        &serde_json::Map::new(),
        opts.allow_plaintext,
        // Rows are decoded as they stream off the body — the pre-read is
        // never buffered whole. The callback hands over batches of complete
        // rows; each element is one row's array of cells.
        &mut |batch: &[Json]| {
            for row in batch {
                let cells: &[Json] = row.as_array().ok_or_else(|| {
                    LoadError::Push(format!("pre-read of {name} returned a non-array row"))
                })?;
                decode_pre_read_row(name, cells, key_len, &mut remote)?;
            }
            Ok(())
        },
    )
    .map_err(|error| LoadError::Push(format!("pre-read of {name} failed: {error}")))?;
    Ok(remote)
}

/// Decode one pre-read row into the remote map: identity cells first (null
/// cannot identify a row — a remote row missing its key property is not
/// usable as an identity; a malformed cell fails closed), then the first
/// present candidate cell, in the SELECT's order.
fn decode_pre_read_row(
    name: &str,
    cells: &[Json],
    key_len: usize,
    remote: &mut BTreeMap<String, Option<Value>>,
) -> Result<(), LoadError> {
    if cells.len() < key_len {
        return Err(LoadError::Push(format!(
            "pre-read of {name} returned a short row ({:?} columns)",
            cells.len()
        )));
    }
    let mut key = Vec::with_capacity(key_len);
    for cell in &cells[..key_len] {
        match decode_pre_read_cell(cell)? {
            Some(value) => key.push(value),
            None => return Ok(()),
        }
    }
    // Candidate cells: the first present one — the same "first present
    // wins" order the local side resolves in.
    let mut candidate = None;
    for cell in &cells[key_len..] {
        candidate = decode_pre_read_cell(cell)?;
        if candidate.is_some() {
            break;
        }
    }
    remote.insert(canonical_identity(key.iter())?, candidate);
    Ok(())
}

/// Decode one pre-read cell: a typed envelope into its engine value,
/// null into `None`. Both null spellings — a bare JSON null, and the
/// typed `Null` envelope — are the one wire value, **absent**: null
/// cannot identify a row, so it never becomes `Some(Value::Null)`
/// however the server spells it. A malformed cell fails closed.
fn decode_pre_read_cell(cell: &Json) -> Result<Option<Value>, LoadError> {
    let decoded = match cell {
        Json::Null => return Ok(None),
        other => relate::typed_response_value(other).map_err(|e| {
            LoadError::Push(format!(
                "the pre-read returned a value the engine cannot decode: {e}"
            ))
        })?,
    };
    Ok(match decoded {
        Value::Null => None,
        present => Some(present),
    })
}

/// The canonical identity string one row of identity values folds into —
/// the one encode-and-render step both sides of the classification go
/// through: the local row's identity ([`row_identity`]) and the remote
/// pre-read's decoded cells ([`decode_pre_read_row`]), so the two sides'
/// identity strings are assembled by one code path, never two hand-copied
/// encode steps.
fn canonical_identity<'a>(values: impl Iterator<Item = &'a Value>) -> Result<String, LoadError> {
    let encoded = values
        .map(|value| encode_value(value).map(|(json, _)| json))
        .collect::<Result<Vec<_>, LoadError>>()?;
    Ok(serde_json::to_string(&encoded).expect("serde_json serializes its own values"))
}

/// The identity of one planned row, encoded through the same identity
/// layout the pre-read selects by: node keys; rel start keys, end keys,
/// then rel keys.
fn row_identity(
    layout: &IdentityLayout<'_>,
    name: &str,
    row: &PlanRow,
) -> Result<String, LoadError> {
    canonical_identity(layout.row_values(name, row)?.into_iter())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Both null spellings are one wire value — absent — and a value
    /// cell stays present: null cannot identify a row however the
    /// server spells it (the boundaries round's collapsed spelling).
    #[test]
    fn pre_read_null_spellings_are_absent_and_values_stay_present() {
        assert_eq!(decode_pre_read_cell(&Json::Null).unwrap(), None);
        assert_eq!(
            decode_pre_read_cell(&serde_json::json!(
                {"$type": "Null", "_value": null}))
            .unwrap(),
            None
        );
        assert_eq!(
            decode_pre_read_cell(&serde_json::json!(
                {"$type": "Integer", "_value": "42"}))
            .unwrap(),
            Some(Value::Int(42))
        );
        assert!(decode_pre_read_cell(&serde_json::json!(5)).is_err());
    }
}
