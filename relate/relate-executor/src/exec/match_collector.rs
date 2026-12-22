//! The streamed run's collector (`match_chain`): the retained output a
//! barrier the run does not feed directly takes as its input rows, charged
//! per row (ADR-0463), and kept to the leading rows an un-ordered
//! `SKIP/LIMIT` page takes so the run stops once the page has them.

use std::cell::RefCell;
use std::collections::HashSet;
use std::num::NonZeroUsize;

use relate_core::Result;

use crate::overlay::{ExecGraph, RetainedTotal};
use crate::row::Row;

use super::match_chain::LandingKind;
use super::pattern_policies::RowFold;
use super::project::RowSource;
use super::pushdown::trim_rows;

/// The run's retained output: what the barrier after the run takes as its
/// input rows, charged per row (ADR-0463).
pub(super) struct Collector {
    shape: Collected,
    /// The leading rows an un-ordered `SKIP/LIMIT` page keeps
    /// ([`super::match_cap::PageWant::Keep`]): the collector stores none past them and
    /// reports its page full, so the run stops producing. `None` keeps
    /// every row. An empty page never reaches a collector: the run counts
    /// its rows in the count-only sink instead.
    keep: Option<NonZeroUsize>,
    rows: RefCell<Vec<Row>>,
    retained: RefCell<RetainedTotal>,
}

/// What a collector's rows are, decided once at open.
pub(super) enum Collected {
    /// Bindings; the set is what the barrier after the run still names,
    /// `None` keeps every binding. A `WITH`'s rows (its projection already
    /// dropped the rest) are never trimmed.
    Bindings(Option<HashSet<String>>),
    /// The sink projection's columns (their columns are the output),
    /// never trimmed.
    SinkProjected,
}

impl Collected {
    fn source(&self) -> RowSource {
        match self {
            Self::Bindings(_) => RowSource::Bindings,
            Self::SinkProjected => RowSource::SinkProjected,
        }
    }
}

impl Collector {
    pub(super) fn open(
        graph: &ExecGraph<'_>,
        shape: Collected,
        keep: Option<NonZeroUsize>,
    ) -> Result<Self> {
        Ok(Self {
            shape,
            keep,
            rows: RefCell::new(Vec::new()),
            retained: RefCell::new(graph.retain_bytes(0)?),
        })
    }

    /// The bytes the collector retains (the PROFILE terminal-retention
    /// fact, read before the rows leave the run).
    pub(super) fn retained_bytes(&self) -> u64 {
        self.retained.borrow().total()
    }

    /// The collected rows, schemas shared, as the run's landing.
    pub(super) fn finish<'a>(self) -> LandingKind<'a> {
        let mut rows = self.rows.into_inner();
        Row::share_schemas(&mut rows);
        LandingKind::Rows {
            rows,
            source: self.shape.source(),
        }
    }
}

impl RowFold for Collector {
    fn offer(&self, graph: &ExecGraph<'_>, mut row: Row) -> Result<()> {
        if self.page_full() {
            return Ok(());
        }
        if let Collected::Bindings(Some(live)) = &self.shape {
            trim_rows(graph, std::slice::from_mut(&mut row), live);
        }
        self.retained.borrow_mut().add_row(graph, row.values())?;
        self.rows.borrow_mut().push(row);
        Ok(())
    }

    fn page_bound(&self) -> Option<usize> {
        self.keep
            .map(|keep| keep.get().saturating_sub(self.rows.borrow().len()))
    }
}
