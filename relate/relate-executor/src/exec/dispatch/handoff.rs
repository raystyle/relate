//! The inter-clause handoff vocabulary: the guards that decide how one
//! clause's output reaches the next — a projection follower parks the
//! generator, a write crosses the barrier, the eager clause boundary
//! (ADR-0793, ADR-0859) drains conflicting pending work first — and the
//! epilogues that hand a produced stream's PROFILE facts to its consumer.

use std::cell::OnceCell;

use relate_core::Result;
use relate_ir::Clause;

use crate::metrics::ParkedRecord;
use crate::row::Row;

use super::super::classification::ProjectionFields;
use super::super::evidence::clause_evidence;
use super::super::feed::StreamedFeed;
use super::super::footprint::Footprint;
use super::super::profile_tick::ProfileTick;
use super::super::stream::RowStream;

/// Whether the clause after a generator is the `WITH`/`RETURN` that consumes
/// its feed (ADR-0660): every projection takes a generated feed, deciding
/// fold against collect from its own resolved bounds, so the dispatcher
/// reads only whether a projection follows — never which shape folds. The
/// one predicate the `LOAD CSV` and `CALL { … }` arms park by (`UNWIND` parks
/// unconditionally).
pub(super) fn projection_follows(next: Option<&Clause>) -> bool {
    next.and_then(ProjectionFields::from_clause).is_some()
}

/// One clause's [`Footprint`], folded at most once per dispatch and only
/// when a boundary question asks for it: the clause loop asks before the
/// dispatch (does the clause conflict with its input's pending work?) and
/// after it (what does the stream the arm produced still run?), and a
/// settled stream asks neither — the common held handoff walks nothing.
pub(super) struct ClauseFootprint<'c> {
    clause: &'c Clause,
    folded: OnceCell<Footprint>,
}

impl<'c> ClauseFootprint<'c> {
    pub(super) fn of(clause: &'c Clause) -> Self {
        Self {
            clause,
            folded: OnceCell::new(),
        }
    }

    /// The clause's footprint ([`Footprint::of`]), folded on first ask.
    pub(super) fn get(&self) -> &Footprint {
        self.folded.get_or_init(|| Footprint::of(self.clause))
    }
}

/// The eager clause boundary (ADR-0793, ADR-0859): a clause never runs
/// over a stream whose pending work it conflicts with. The write barrier
/// emits each batch lazily, and a mapping `WITH`, an expanding `UNWIND`
/// or a parked generator evaluates its reads as its consumer pulls, so a
/// clause dispatched straight over such a stream interleaves with it
/// batch by batch: a reader observes only the writes pulled so far (a
/// `CREATE`-then-`MERGE` creates a second node for a key whose batch has
/// not landed), a writer changes what a pending read still has to see (a
/// `MERGE`-then-`SET` of its key re-creates the node in every later
/// batch), and two writers of one name land in the wrong order. Which
/// pairs conflict is [`Footprint::conflicts_with`]'s answer, named down
/// to the keys and labels each side touches. Draining the stream first
/// runs every remaining batch (the drained rows one retained container
/// charged per ADR-0463), and the drain re-reads the rows' bound entities
/// when that work wrote entity state ([`RowStream::drain`]) — a row pulled
/// in an early batch would carry the snapshot its own batch refreshed, not
/// the one every later batch left. A stream whose pending work does not
/// conflict keeps streaming: the hold is paid only when serial clause
/// order demands it, so the ADR-0555/0660 streaming shapes (an `UNWIND`
/// feed into `MERGE`, a `CREATE` into a `SET`) are unchanged.
pub(super) fn drain_across_boundary<'a>(
    mut stream: RowStream<'a>,
    clause: &ClauseFootprint<'_>,
) -> Result<RowStream<'a>> {
    let Some(pending) = stream.pending() else {
        return Ok(stream);
    };
    if !pending.conflicts_with(clause.get()) {
        return Ok(stream);
    }
    Ok(RowStream::held(stream.drain()?))
}

/// The `CALL { … }` product's park admission — [`projection_follows`],
/// plus this clause's own fact: a body that writes the store never parks,
/// whatever its consumer. The writes fact is the shared evidence walk's
/// ([`clause_evidence`]: any store-mutating clause anywhere in the body,
/// nested bodies included — one walk, never a second fold beside it).
/// The parked form runs the body lazily, one outer row at a time, so a
/// writing body's writes would interleave with the consuming projection's
/// per-row graph reads (a `COUNT { MATCH … }` item would see the writes
/// of the rows pulled so far, not all of them); the materializing form
/// runs every body before any projection row is evaluated. A writing
/// body's semantics therefore never depend on when the consuming
/// projection evaluates its items.
pub(super) fn call_product_parks(next: Option<&Clause>, clause: &Clause) -> bool {
    projection_follows(next) && !clause_evidence(clause).writes
}

/// Park a clause's generator in the loop's one stream slot for the
/// projection that follows, and close its tick — the one epilogue every
/// parking arm (LOAD CSV, UNWIND, CALL) runs: no arm ran, the consumer's
/// own tick covers the work, and the parked clause reports its facts when
/// that tick closes (the taken tick is what keeps the shared tail from
/// recording it again).
pub(super) fn park_and_defer<'a>(
    feed: StreamedFeed<'a>,
    metrics_tick: &mut Option<ProfileTick<'a>>,
) -> RowStream<'a> {
    defer_produced(RowStream::profiled(feed), metrics_tick)
}

/// The write family's counterpart to the parking form: a write clause's
/// rows cross the write barrier (ADR-0660's `pass` disposition — one batch
/// written as it arrives, its rows handed to the consumer as the barrier's
/// own stream), and the produced stream defers its PROFILE facts like
/// every produced form. The one spelling of the two-layer handoff the
/// write arms share.
pub(super) fn write_and_defer<'a>(
    stream: RowStream<'a>,
    record: Option<ParkedRecord<'a>>,
    write: impl FnMut(Vec<Row>) -> Result<Vec<Row>> + 'a,
    metrics_tick: &mut Option<ProfileTick<'a>>,
) -> RowStream<'a> {
    defer_produced(stream.write_barrier(write, record), metrics_tick)
}

/// The produced-stream epilogue: a stream that carries its own PROFILE
/// facts reports the clause when its consumer drains or stops it, so the
/// arm hands over its tick and the shared tail never records the empty
/// probe. The one spelling of the deferral, beside the parking form.
pub(super) fn defer_produced<'a>(
    stream: RowStream<'a>,
    metrics_tick: &mut Option<ProfileTick<'a>>,
) -> RowStream<'a> {
    drop(metrics_tick.take());
    stream
}
