//! The streamed-generator feed spine (ADR-0555): the one copy of the
//! protocol every generator clause (`UNWIND`, `LOAD CSV`, `CALL`) shares —
//! the input iteration, the PROFILE stats, the ADR-0463 materializing charge,
//! and the push-driven fold form — over a per-producer [`FeedSource`] that
//! owns exactly its own facts: how a source opens, how a row is pulled, and
//! how open state is dropped on exit. The inter-clause [`RowStream`] that
//! wraps a spine lives in `stream.rs`.

use std::rc::Rc;

use relate_core::Result;

use crate::ctx::ExecCtx;
use crate::metrics::ParkedRecord;
use crate::overlay::RetainedTotal;
use crate::row::Row;

use super::pattern_policies::RowFold;
use super::profile_tick::{timed, ParkedFacts};
use super::stream::{Pending, RowStream};

/// One streamed producer's source protocol. The spine
/// ([`StreamedFeed`]) drives it: opens each input row's source, pulls its
/// rows one at a time, and bills the materializing form.
pub(crate) trait FeedSource {
    /// Open `row`'s source. `Ok(false)`: this row contributes nothing (a
    /// null URL, an empty expansion) — the spine samples `cancel_tick` and
    /// moves to the next input row; the inputs' exhaustion is the spine's
    /// own fact, read from its iterator.
    fn open(&mut self, ctx: ExecCtx<'_>, row: Row) -> Result<bool>;

    /// The charge facts of the open source — the rows it will add and the
    /// carried width — read by the materializing form alone, before its
    /// first row is built. A source whose count costs a walk (the LOAD
    /// CSV record count re-walks the remaining text) pays it here only:
    /// the streamed path never counts what it will not bill.
    fn charge_facts(&self) -> Result<(usize, usize)>;

    /// The next row of the open source, `Ok(None)` once it is spent, an
    /// error when the source fails (the producer's natural answer: next
    /// row, done, or error). The implementation samples `cancel_tick` once
    /// per loop iteration — including the iterations that skip a non-row (a
    /// blank record, a spent element). The PROFILE timing and row note are
    /// the stream's: [`RowStream::next_row`]'s `counted` wrap on the
    /// streamed path, `held_rows` on the materializing drain.
    fn pull(&mut self, ctx: ExecCtx<'_>) -> Result<Option<Row>>;

    /// Drop any open input row and remaining elements: called by [`drive`] on
    /// exit (normal, early stop, or error) so a half-consumed source does not
    /// retain state.
    fn abandon(&mut self);
}

/// The rows of a generator clause, produced one at a time and never
/// retained: the spine over a [`FeedSource`]. A consumer that folds rows
/// as they arrive (an aggregation) holds constant state however long the
/// source is, and a consumer that stops early never generates the rest.
pub(crate) struct StreamedFeed<'a> {
    ctx: ExecCtx<'a>,
    /// The outer rows, a stream: a held vector (`new`) or the upstream
    /// itself (`over_stream`). Boxed: a stream may itself be a feed.
    inputs: Box<RowStream<'a>>,
    source: Box<dyn FeedSource + 'a>,
    /// Shared with the dispatcher so the PROFILE record of this clause can
    /// report after a consumer drained the feed. `None` when unprofiled.
    facts: Option<Rc<ParkedFacts<'a>>>,
}

impl<'a> StreamedFeed<'a> {
    /// The feed owns its PROFILE facts — built here from the clause's
    /// record, never carried beside the feed by every producer that parks
    /// one.
    pub(crate) fn new(
        ctx: ExecCtx<'a>,
        rows: Vec<Row>,
        source: Box<dyn FeedSource + 'a>,
        record: Option<ParkedRecord<'a>>,
    ) -> Self {
        Self::with_inputs(ctx, RowStream::held(rows), source, record)
    }

    /// A feed over an upstream stream: the outer rows are pulled one at a
    /// time as the consumer pulls, never drained into a vector first, so a
    /// long upstream expansion is never held.
    /// Only a source whose opening cannot write what the upstream reads
    /// may take this form — the caller owns that admission (the `CALL`
    /// product's park admission is the precedent), and the eager clause
    /// boundary has already drained any upstream work that conflicts with
    /// the clause (ADR-0859).
    pub(crate) fn over_stream(
        ctx: ExecCtx<'a>,
        upstream: RowStream<'a>,
        source: Box<dyn FeedSource + 'a>,
        record: Option<ParkedRecord<'a>>,
    ) -> Self {
        Self::with_inputs(ctx, upstream, source, record)
    }

    fn with_inputs(
        ctx: ExecCtx<'a>,
        inputs: RowStream<'a>,
        source: Box<dyn FeedSource + 'a>,
        record: Option<ParkedRecord<'a>>,
    ) -> Self {
        Self {
            ctx,
            inputs: Box::new(inputs),
            source,
            facts: ParkedFacts::new(record),
        }
    }

    /// Move the upstream's pending work out (ADR-0859): the product's
    /// stream inherits it, so a later clause's boundary sees what pulling
    /// the product still runs. `None` for a held input.
    pub(super) fn take_pending(&mut self) -> Option<Box<Pending<'a>>> {
        self.inputs.take_pending()
    }

    /// The consumer's early exit reaches the upstream: its generator
    /// generates nothing further and reports its facts.
    pub(super) fn stop_inputs(&mut self) -> Result<()> {
        self.inputs.stop()
    }

    /// The feed's own PROFILE facts, shared with [`RowStream::profiled`]
    /// before a consumer takes the feed.
    pub(super) fn facts(&self) -> Option<Rc<ParkedFacts<'a>>> {
        self.facts.clone()
    }

    /// The next generated row: the open source's next row, or — once it is
    /// spent — the next input row's source. `Ok(None)` once the inputs are
    /// exhausted. The opener's charge facts are never read here: a
    /// generated row is never retained, so they serve the materializing
    /// form alone.
    pub(super) fn generate(&mut self) -> Result<Option<Row>> {
        loop {
            if let Some(row) = self.source.pull(self.ctx)? {
                return Ok(Some(row));
            }
            loop {
                let Some(row) = self.inputs.next_row()? else {
                    return Ok(None);
                };
                if self.source.open(self.ctx, row)? {
                    break;
                }
                self.ctx.graph.cancel_tick()?;
            }
        }
    }

    /// Drain the feed into a held vector, charging each source's output to
    /// the running total before its first row is built: the clause's
    /// materializing form, for a consumer that cannot fold as rows arrive
    /// (ADR-0463 — the output vector is one retaining container; its
    /// running total is the guard's). The drain books the same PROFILE
    /// facts the streaming walk does — each row noted, the whole drain
    /// under the clause's clock — so a parked feed that resolves to a
    /// collecting consumer reports the rows it generated, whichever
    /// consumer drained it.
    pub(crate) fn materialize(&mut self) -> Result<Vec<Row>> {
        let Self {
            ctx,
            inputs,
            source,
            facts,
        } = self;
        timed(facts.as_deref(), || {
            let rows = std::iter::from_fn(|| inputs.next_row().transpose());
            held_rows(*ctx, rows, source.as_mut(), facts.as_deref())
        })
    }
}

/// Sink receiving rows from the spine's one drive loop ([`drive`]): either the
/// materializing collector ([`Collect`]) or a push-driven [`RowFold`]
/// ([`Fold`]).
trait DriveSink {
    fn is_full(&self) -> bool {
        false
    }

    fn on_open(&mut self, _ctx: ExecCtx<'_>, _source: &dyn FeedSource) -> Result<()> {
        Ok(())
    }

    fn accept(&mut self, ctx: ExecCtx<'_>, row: Row) -> Result<()>;
}

/// The materializing [`DriveSink`]: charges each opened source's output on the
/// workspace ledger, notes PROFILE rows, and collects into `rows`.
struct Collect<'r, 'a> {
    retained: RetainedTotal,
    rows: Vec<Row>,
    facts: Option<&'r ParkedFacts<'a>>,
}

impl DriveSink for Collect<'_, '_> {
    fn on_open(&mut self, ctx: ExecCtx<'_>, source: &dyn FeedSource) -> Result<()> {
        let (count, width) = source.charge_facts()?;
        self.retained.add_rows(ctx.graph, count, width)
    }

    fn accept(&mut self, _: ExecCtx<'_>, row: Row) -> Result<()> {
        if let Some(facts) = self.facts {
            facts.note_row(&row);
        }
        self.rows.push(row);
        Ok(())
    }
}

/// The push-folding [`DriveSink`]: stops at `page_full()` and offers each row
/// directly to the consumer's [`RowFold`].
struct Fold<'a>(&'a dyn RowFold);

impl DriveSink for Fold<'_> {
    fn is_full(&self) -> bool {
        self.0.page_full()
    }

    fn accept(&mut self, ctx: ExecCtx<'_>, row: Row) -> Result<()> {
        self.0.offer(ctx.graph, row)
    }
}

/// The spine's one drive loop over `inputs`: open each input row, skip rows
/// that contribute nothing while sampling `cancel_tick`, let `sink` observe
/// the open source (materializing charge), pull rows into `sink` until the
/// source is spent or `sink.is_full()`, and always [`FeedSource::abandon`] on
/// exit (normal, early stop, or error).
fn drive(
    ctx: ExecCtx<'_>,
    source: &mut dyn FeedSource,
    inputs: impl IntoIterator<Item = Result<Row>>,
    sink: &mut impl DriveSink,
) -> Result<()> {
    let result = (|| {
        for row in inputs {
            if sink.is_full() {
                break;
            }
            let row = row?;
            // A row that contributes nothing is skipped, never billed.
            if !source.open(ctx, row)? {
                ctx.graph.cancel_tick()?;
                continue;
            }
            sink.on_open(ctx, source)?;
            while !sink.is_full() {
                let Some(row) = source.pull(ctx)? else {
                    break;
                };
                sink.accept(ctx, row)?;
            }
        }
        Ok(())
    })();
    source.abandon();
    result
}

/// The materializing drain: open each input row's source, charge its output
/// before its first row is built, pull the rows. `facts` is the PROFILE
/// facts of a feed whose rows are being collected; a source drained alone
/// (the `CALL` composition's materializing form, which has no streamed
/// clause to report) passes none, so nothing is fabricated for the rows a
/// consumer holds.
pub(super) fn held_rows(
    ctx: ExecCtx<'_>,
    inputs: impl IntoIterator<Item = Result<Row>>,
    source: &mut dyn FeedSource,
    facts: Option<&ParkedFacts<'_>>,
) -> Result<Vec<Row>> {
    let mut sink = Collect {
        retained: ctx.graph.retain_bytes(0)?,
        rows: Vec::new(),
        facts,
    };
    drive(ctx, source, inputs, &mut sink)?;
    Ok(sink.rows)
}

/// Push-drive `source` over `inputs` into `fold` (ADR-0555): open each input
/// row and offer every pulled row to `fold` as it is produced, stopping once
/// `fold.page_full()` holds so rows the page would drop are never generated.
/// Calls [`FeedSource::abandon`] on exit (normal, early stop, or error) so no
/// half-consumed input row stays retained on the source.
pub(crate) fn drive_source_into_fold(
    ctx: ExecCtx<'_>,
    source: &mut dyn FeedSource,
    inputs: impl IntoIterator<Item = Row>,
    fold: &dyn RowFold,
) -> Result<()> {
    drive(ctx, source, inputs.into_iter().map(Ok), &mut Fold(fold))
}

#[cfg(test)]
#[path = "feed_tests.rs"]
mod tests;
