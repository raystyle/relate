//! The inter-clause boundary's pull stream (ADR-0660): [`RowStream`], the one
//! input every clause arm receives, pulling bounded [`RowBatch`]es. A
//! generator spine ([`StreamedFeed`], in `feed.rs`) is a source of that same
//! stream — the dispatcher parks a fused generator in the stream slot itself,
//! never in a channel beside it — and the stream carries the generator's
//! PROFILE facts until its consumer drains or stops it.

use std::rc::Rc;

use relate_core::tokens::WorkspaceCharge;
use relate_core::Result;

use crate::metrics::ParkedRecord;
use crate::overlay::ExecGraph;
use crate::row::Row;

use super::batch_tail::BATCH_ROWS;
use super::feed::StreamedFeed;
use super::footprint::Footprint;
use super::profile_tick::{counted, ParkedFacts};
use super::scope::refresh_rows;

/// The batch-construction stride between `retained_rows_of` repricings: the
/// walk is O(batch), so it is amortized over this many rows instead of per
/// row or once per batch (the tail past the last stride is priced at the
/// end of the loop).
const PRICE_CHECK_ROWS: usize = 64;

/// One batch of rows off a [`RowStream`] (ADR-0660), never more than
/// [`BATCH_ROWS`] — the ADR-0555 batch bound.
pub(crate) struct RowBatch(Vec<Row>);

impl RowBatch {
    /// The wrapped rows, moved out — the container's one handoff to the
    /// consumer that needs the `Vec` itself, so no batch is re-collected
    /// into a fresh buffer.
    pub(crate) fn into_vec(self) -> Vec<Row> {
        self.0
    }
}

impl IntoIterator for RowBatch {
    type Item = Row;
    type IntoIter = std::vec::IntoIter<Row>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

enum LiveSource<'a> {
    Produced(Box<dyn Iterator<Item = Result<Row>> + 'a>),
    Completing(Box<dyn Iterator<Item = Result<Row>> + 'a>),
    Generator(StreamedFeed<'a>),
    Mapped(MappedBatches<'a>),
}

impl LiveSource<'_> {
    fn exhausts_on_stop(&self) -> bool {
        matches!(self, Self::Completing(_))
    }

    fn stop_upstream(self) -> Result<()> {
        match self {
            Self::Mapped(mut mapped) => mapped.input.stop(),
            Self::Generator(mut feed) => feed.stop_inputs(),
            Self::Produced(_) | Self::Completing(_) => Ok(()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum StreamState<H, S, P, T> {
    Held(H),
    Live { source: S, pending: Option<P> },
    Exhausted { settle: T },
    Stopped { was_held: bool },
}

impl<H, S, P, T: Copy> StreamState<H, S, P, T> {
    fn is_held(&self) -> bool {
        matches!(self, Self::Held(_) | Self::Stopped { was_held: true })
    }

    fn pending(&self) -> Option<&P> {
        match self {
            Self::Live { pending, .. } => pending.as_ref(),
            Self::Held(_) | Self::Exhausted { .. } | Self::Stopped { .. } => None,
        }
    }

    fn settle_due(&self, from_pending: impl FnOnce(&P) -> T, none: T) -> T {
        match self {
            Self::Live {
                pending: Some(pending),
                ..
            } => from_pending(pending),
            Self::Exhausted { settle } => *settle,
            Self::Live { pending: None, .. } | Self::Held(_) | Self::Stopped { .. } => none,
        }
    }

    fn add_pending(&mut self, pending: P, merge: impl FnOnce(&mut P, P)) {
        if let Self::Live { pending: slot, .. } = self {
            match slot {
                Some(carried) => merge(carried, pending),
                None => *slot = Some(pending),
            }
        }
    }

    fn take_pending(&mut self) -> Option<P> {
        match self {
            Self::Live { pending, .. } => pending.take(),
            Self::Held(_) | Self::Exhausted { .. } | Self::Stopped { .. } => None,
        }
    }

    fn exhaust_live(&mut self, from_pending: impl FnOnce(&P) -> T, none: T) {
        let settle = match self {
            Self::Live { pending, .. } => pending.as_ref().map_or(none, from_pending),
            Self::Held(_) | Self::Exhausted { .. } | Self::Stopped { .. } => return,
        };
        *self = Self::Exhausted { settle };
    }

    fn stop_held(&mut self) -> Option<H> {
        if !matches!(self, Self::Held(_)) {
            return None;
        }
        match std::mem::replace(self, Self::Stopped { was_held: true }) {
            Self::Held(rows) => Some(rows),
            Self::Live { .. } | Self::Exhausted { .. } | Self::Stopped { .. } => None,
        }
    }

    fn stop_live(&mut self) -> Option<S> {
        if !matches!(self, Self::Live { .. }) {
            return None;
        }
        match std::mem::replace(self, Self::Stopped { was_held: false }) {
            Self::Live { source, .. } => Some(source),
            Self::Held(_) | Self::Exhausted { .. } | Self::Stopped { .. } => None,
        }
    }

    fn mark_stopped(&mut self, was_held: bool) {
        *self = Self::Stopped { was_held };
    }
}

type RowStreamState<'a> =
    StreamState<std::vec::IntoIter<Row>, LiveSource<'a>, Box<Pending<'a>>, Settle<'a>>;

/// One batch-at-a-time stream transform: pulls bounded batches from `input`,
/// hands each to `map`, charges the returned batch on the workspace ledger
/// for as long as the consumer holds it, and yields its rows one by one.
/// Drives both [`LiveSource::Mapped`] ([`RowStream::map_batches`] /
/// [`RowStream::map_batches_adaptive`], which stop `input` on early exit) and
/// [`RowStream::write_barrier`] (wrapped in [`LiveSource::Completing`] so writes
/// run to completion on early exit).
struct MappedBatches<'a> {
    input: Box<RowStream<'a>>,
    map: Box<dyn FnMut(Vec<Row>) -> Result<Vec<Row>> + 'a>,
    pending: std::vec::IntoIter<Row>,
    /// Input batch cap for the next upstream pull. Starts at `BATCH_ROWS` for
    /// unbounded consumers, or at `1` (doubling up to `BATCH_ROWS`) when a
    /// downstream `LIMIT` may stop early after a few passing rows.
    batch_size: usize,
    /// The batch the transform last handed back, charged for as long as the
    /// consumer holds it.
    retained: WorkspaceCharge,
}

impl<'a> MappedBatches<'a> {
    fn new(
        input: RowStream<'a>,
        map: impl FnMut(Vec<Row>) -> Result<Vec<Row>> + 'a,
        batch_size: usize,
    ) -> Self {
        Self {
            input: Box::new(input),
            map: Box::new(map),
            pending: Vec::new().into_iter(),
            batch_size,
            retained: WorkspaceCharge::empty(),
        }
    }

    /// The next transformed row: the pending batch's, or — once it is
    /// spent — the first row of the next non-empty transformed batch.
    fn pull(&mut self) -> Result<Option<Row>> {
        loop {
            if let Some(row) = self.pending.next() {
                return Ok(Some(row));
            }
            let Some(batch) = self.input.next_batch_up_to(self.batch_size)? else {
                return Ok(None);
            };
            if self.batch_size < BATCH_ROWS {
                self.batch_size = self.batch_size.saturating_mul(2).min(BATCH_ROWS);
            }
            let mapped = (self.map)(batch.into_vec())?;
            self.retained
                .resize_with(|| crate::workspace::retained_rows_of(&mapped))?;
            self.pending = mapped.into_iter();
        }
    }
}

impl Iterator for MappedBatches<'_> {
    type Item = Result<Row>;

    fn next(&mut self) -> Option<Self::Item> {
        self.pull().transpose()
    }
}

/// The inter-clause boundary's one input (ADR-0660): a pull stream of
/// bounded [`RowBatch`]es. The consumer never branches on the source — the
/// held container and a generator clause are the same stream to it — and a
/// fused generator's own PROFILE facts ride the stream until its consumer
/// drains or stops it. The lifetime is the producer's borrow scope; the
/// held source borrows nothing.
pub(crate) struct RowStream<'a> {
    state: RowStreamState<'a>,
    facts: Option<Rc<ParkedFacts<'a>>>,
}

/// A stream's pending work (ADR-0859): the footprint of the clauses its
/// pulls still run, and the graph view they run over — the view a drain
/// re-reads the drained rows' bound entities from when that work writes
/// entity state ([`Self::settle`]), so a row pulled in an early batch never
/// leaves a drain with a snapshot a later batch made stale.
pub(crate) struct Pending<'a> {
    footprint: Footprint,
    graph: &'a ExecGraph<'a>,
}

/// The re-read a stream's rows owe once its pending work is spent
/// (ADR-0859, [`RowStream::settle_due`]): re-read every bound entity when
/// that work wrote entity state, nothing otherwise.
#[derive(Clone, Copy)]
pub(crate) struct Settle<'a>(Option<&'a ExecGraph<'a>>);

impl Settle<'_> {
    /// Nothing owed: rows no pending write touched.
    pub(crate) const NONE: Settle<'static> = Settle(None);

    /// Whether the rows owe the re-read.
    pub(crate) fn is_due(self) -> bool {
        self.0.is_some()
    }

    /// Re-read the rows' bound entities when the re-read is owed.
    pub(crate) fn rows(self, rows: &mut [Row]) {
        if let Some(graph) = self.0 {
            refresh_rows(graph, rows);
        }
    }
}

impl<'a> Pending<'a> {
    /// The re-read this work owes its rows: due exactly when it writes
    /// entity state — the footprint's one answer, never a second field.
    fn settle(&self) -> Settle<'a> {
        Settle(self.footprint.writes_entities().then_some(self.graph))
    }

    /// Fold `other` in. One statement runs over one graph view, so the
    /// carried view stands for both.
    fn union(&mut self, other: &Pending<'a>) {
        self.footprint.union(&other.footprint);
    }
}

impl<'a> RowStream<'a> {
    fn from_state(state: RowStreamState<'a>, facts: Option<Rc<ParkedFacts<'a>>>) -> Self {
        Self { state, facts }
    }

    fn from_live(
        source: LiveSource<'a>,
        facts: Option<Rc<ParkedFacts<'a>>>,
        pending: Option<Box<Pending<'a>>>,
    ) -> Self {
        Self::from_state(StreamState::Live { source, pending }, facts)
    }

    fn wrapping<'b>(
        mut self,
        build: impl FnOnce(Self) -> LiveSource<'b>,
        facts: Option<Rc<ParkedFacts<'b>>>,
    ) -> RowStream<'b>
    where
        'a: 'b,
    {
        let inherited = self.take_pending();
        RowStream::from_live(build(self), facts, inherited)
    }

    pub(crate) fn empty() -> Self {
        Self::held(Vec::new())
    }

    pub(crate) fn held(rows: Vec<Row>) -> Self {
        Self::from_state(StreamState::Held(rows.into_iter()), None)
    }

    pub(crate) fn held_profiled(rows: Vec<Row>, record: Option<ParkedRecord<'a>>) -> Self {
        let facts = ParkedFacts::new(record);
        if let Some(facts) = &facts {
            for row in &rows {
                facts.note_row(row);
            }
        }
        Self::from_state(StreamState::Held(rows.into_iter()), facts)
    }

    pub(crate) fn emitting(rows: impl Iterator<Item = Result<Row>> + 'a) -> Self {
        Self::from_live(LiveSource::Produced(Box::new(rows)), None, None)
    }

    #[cfg(test)]
    pub(crate) fn emitting_to_completion(
        rows: impl Iterator<Item = Result<Row>> + 'a,
        record: Option<ParkedRecord<'a>>,
    ) -> Self {
        Self::from_live(
            LiveSource::Completing(Box::new(rows)),
            ParkedFacts::new(record),
            None,
        )
    }

    pub(crate) fn profiled(mut feed: StreamedFeed<'a>) -> Self {
        let facts = feed.facts();
        let inherited = feed.take_pending();
        Self::from_live(LiveSource::Generator(feed), facts, inherited)
    }

    pub(crate) fn wrap_completing<'b, I>(
        self,
        build: impl FnOnce(Self) -> I,
        record: Option<ParkedRecord<'a>>,
    ) -> RowStream<'b>
    where
        I: Iterator<Item = Result<Row>> + 'b,
        'a: 'b,
    {
        self.wrapping(
            |input| LiveSource::Completing(Box::new(build(input))),
            ParkedFacts::new(record),
        )
    }

    pub(crate) fn map_batches<'b>(
        self,
        map: impl FnMut(Vec<Row>) -> Result<Vec<Row>> + 'b,
        record: Option<ParkedRecord<'a>>,
    ) -> RowStream<'b>
    where
        'a: 'b,
    {
        self.map_batches_mode(map, record, BATCH_ROWS)
    }

    pub(crate) fn map_batches_adaptive<'b>(
        self,
        map: impl FnMut(Vec<Row>) -> Result<Vec<Row>> + 'b,
        record: Option<ParkedRecord<'a>>,
    ) -> RowStream<'b>
    where
        'a: 'b,
    {
        self.map_batches_mode(map, record, 1)
    }

    fn map_batches_mode<'b>(
        self,
        map: impl FnMut(Vec<Row>) -> Result<Vec<Row>> + 'b,
        record: Option<ParkedRecord<'a>>,
        batch_size: usize,
    ) -> RowStream<'b>
    where
        'a: 'b,
    {
        self.wrapping(
            |input| LiveSource::Mapped(MappedBatches::new(input, map, batch_size)),
            ParkedFacts::new(record),
        )
    }

    pub(crate) fn next_batch(&mut self) -> Result<Option<RowBatch>> {
        self.next_batch_up_to(BATCH_ROWS)
    }

    pub(crate) fn next_batch_up_to(&mut self, max_rows: usize) -> Result<Option<RowBatch>> {
        let cap = max_rows.clamp(1, BATCH_ROWS);
        let mut batch: Vec<Row> = Vec::new();
        let mut charge = WorkspaceCharge::empty();
        while batch.len() < cap {
            match self.next_row()? {
                Some(row) => {
                    batch.push(row);
                    if batch.len().is_multiple_of(PRICE_CHECK_ROWS) {
                        charge.resize_with(|| crate::workspace::retained_rows_of(&batch))?;
                    }
                }
                None => break,
            }
        }
        if !batch.is_empty() {
            charge.resize_with(|| crate::workspace::retained_rows_of(&batch))?;
        }
        drop(charge);
        if batch.is_empty() {
            Ok(None)
        } else {
            Ok(Some(RowBatch(batch)))
        }
    }

    pub(crate) fn next_row(&mut self) -> Result<Option<Row>> {
        let facts = self.facts.as_deref();
        match &mut self.state {
            StreamState::Exhausted { .. } | StreamState::Stopped { .. } => Ok(None),
            StreamState::Held(rows) => match rows.next() {
                Some(row) => Ok(Some(row)),
                None => {
                    self.state.mark_stopped(true);
                    self.report_facts();
                    Ok(None)
                }
            },
            StreamState::Live { source, .. } => {
                let next = match source {
                    LiveSource::Produced(rows) | LiveSource::Completing(rows) => {
                        counted(facts, || rows.next().transpose())
                    }
                    LiveSource::Generator(feed) => counted(facts, || feed.generate()),
                    LiveSource::Mapped(mapped) => counted(facts, || mapped.pull()),
                };
                match next {
                    Ok(Some(row)) => Ok(Some(row)),
                    Ok(None) => {
                        self.state
                            .exhaust_live(|pending| pending.settle(), Settle::NONE);
                        self.report_facts();
                        Ok(None)
                    }
                    Err(error) => {
                        self.state.mark_stopped(false);
                        self.report_facts();
                        Err(error)
                    }
                }
            }
        }
    }

    pub(crate) fn stop(&mut self) -> Result<()> {
        match &self.state {
            StreamState::Stopped { .. } => return Ok(()),
            StreamState::Exhausted { .. } => {
                self.state.mark_stopped(false);
                return Ok(());
            }
            StreamState::Held(_) => {
                self.state.mark_stopped(true);
                self.report_facts();
                return Ok(());
            }
            StreamState::Live { source, .. } if source.exhausts_on_stop() => {
                while self.next_batch()?.is_some() {}
                self.state.mark_stopped(false);
                return Ok(());
            }
            StreamState::Live { .. } => {}
        }
        if let Some(source) = self.state.stop_live() {
            let res = source.stop_upstream();
            self.report_facts();
            res?;
        }
        Ok(())
    }

    pub(crate) fn probe(&self) -> &[Row] {
        match &self.state {
            StreamState::Held(rows) => rows.as_slice(),
            StreamState::Live { .. }
            | StreamState::Exhausted { .. }
            | StreamState::Stopped { .. } => &[],
        }
    }

    pub(crate) fn is_held(&self) -> bool {
        self.state.is_held()
    }

    pub(crate) fn pending(&self) -> Option<&Footprint> {
        self.state.pending().map(|pending| &pending.footprint)
    }

    pub(crate) fn settle_due(&self) -> Settle<'a> {
        self.state
            .settle_due(|pending| pending.settle(), Settle::NONE)
    }

    pub(crate) fn note_pending<'f>(
        &mut self,
        footprint: impl FnOnce() -> &'f Footprint,
        graph: &'a ExecGraph<'a>,
    ) {
        if !matches!(self.state, StreamState::Live { .. }) {
            return;
        }
        let footprint = footprint();
        if footprint.is_empty() {
            return;
        }
        self.state.add_pending(
            Box::new(Pending {
                footprint: footprint.clone(),
                graph,
            }),
            |carried, next| carried.union(&next),
        );
    }

    pub(super) fn take_pending(&mut self) -> Option<Box<Pending<'a>>> {
        self.state.take_pending()
    }

    pub(super) fn facts(&self) -> Option<Rc<ParkedFacts<'a>>> {
        self.facts.clone()
    }

    fn report_facts(&self) {
        report_parked_facts(&self.facts);
    }

    pub(crate) fn materialize(mut self) -> Result<Vec<Row>> {
        match self.state {
            StreamState::Stopped { .. } | StreamState::Exhausted { .. } => Ok(Vec::new()),
            StreamState::Held(rows) => {
                report_parked_facts(&self.facts);
                Ok(rows.collect())
            }
            StreamState::Live {
                source: LiveSource::Generator(mut feed),
                pending,
            } => {
                let settle = pending.as_deref().map_or(Settle::NONE, Pending::settle);
                let mut rows = feed.materialize()?;
                settle.rows(&mut rows);
                Ok(rows)
            }
            StreamState::Live { .. } => self.drain(),
        }
    }

    pub(crate) fn drain(&mut self) -> Result<Vec<Row>> {
        if let Some(rows) = self.state.stop_held() {
            self.report_facts();
            return Ok(rows.collect());
        }
        if !matches!(self.state, StreamState::Live { .. }) {
            return Ok(Vec::new());
        }
        let mut rows = Vec::new();
        let mut retained = WorkspaceCharge::empty();
        while let Some(batch) = self.next_batch()? {
            rows.extend(batch);
            retained.resize_with(|| crate::workspace::retained_rows_of(&rows))?;
        }
        self.settle_due().rows(&mut rows);
        Ok(rows)
    }

    pub(crate) fn write_barrier<'b>(
        self,
        mut write: impl FnMut(Vec<Row>) -> Result<Vec<Row>> + 'b,
        record: Option<ParkedRecord<'a>>,
    ) -> RowStream<'b>
    where
        'a: 'b,
    {
        self.wrap_completing(
            move |input| {
                MappedBatches::new(
                    input,
                    move |input_rows| {
                        let input_charge = WorkspaceCharge::retain_with(|| {
                            crate::workspace::retained_rows_of(&input_rows)
                        })?;
                        let written = write(input_rows);
                        drop(input_charge);
                        written
                    },
                    BATCH_ROWS,
                )
            },
            record,
        )
    }
}

fn report_parked_facts(facts: &Option<Rc<ParkedFacts<'_>>>) {
    if let Some(facts) = facts {
        facts.report();
    }
}

#[cfg(test)]
#[path = "stream_tests.rs"]
mod tests;
