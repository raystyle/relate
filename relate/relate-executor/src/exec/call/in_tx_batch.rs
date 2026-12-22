//! The `CALL { … } IN TRANSACTIONS` shared batch vocabulary
//! (ADR-0660/ADR-0463): [`ChargedRows`] (the rows with the workspace
//! reservation that must outlive them), [`BatchOutcome`] (the one value
//! the `REPORT STATUS` row derives from), and [`land_batch`] (the
//! per-allocation cap check). Split out of `in_transactions.rs` so the
//! arm, the strategy producers and the residual drain import it one-way.

use std::collections::BTreeMap;

use relate_core::tokens::WorkspaceCharge;
use relate_core::{Result, Value};

use crate::exec::stream::RowStream;
use crate::overlay::ExecGraph;
use crate::row::Row;

/// A batch's rows with the workspace reservation that must outlive them —
/// the pair's invariant in its shape, so no `_`-prefixed binding can
/// silently drop the charge while the rows are still live. One type for
/// both sides of the arm: the input batch [`ChargedRows::fill`] pulls and a
/// batch's output `run_batch` produces, so the rows and the charge that
/// bounds them are never two independent bindings a caller can let drift.
pub(super) struct ChargedRows {
    rows: Vec<Row>,
    charge: WorkspaceCharge,
}

impl ChargedRows {
    pub(super) fn new() -> Self {
        Self {
            rows: Vec::new(),
            charge: WorkspaceCharge::empty(),
        }
    }

    pub(super) fn fill(
        input: &mut RowStream<'_>,
        first: Option<Row>,
        bound: usize,
        mut map: impl FnMut(Row) -> Result<Row>,
    ) -> Result<Self> {
        let mut batch = Self::new();
        if let Some(first) = first {
            batch.push(map(first)?)?;
        }
        while batch.rows().len() < bound {
            let Some(row) = input.next_row()? else {
                break;
            };
            batch.push(map(row)?)?;
        }
        Ok(batch)
    }

    /// A container over rows already in hand, measured on construction —
    /// the seed-container twin of [`Self::new`], so a second copy of a
    /// batch is billed by the same type rather than a binding beside it.
    pub(super) fn from_rows(rows: Vec<Row>) -> Result<Self> {
        let mut batch = Self::new();
        batch.extend(rows)?;
        Ok(batch)
    }

    /// Append one row and re-measure — the pairing lives in the type, so
    /// a producer cannot grow the rows without billing them.
    pub(super) fn push(&mut self, row: Row) -> Result<()> {
        self.rows.push(row);
        self.measure()
    }

    /// Append rows and re-measure, the batch-major twin of [`Self::push`].
    pub(super) fn extend(&mut self, rows: impl IntoIterator<Item = Row>) -> Result<()> {
        self.rows.extend(rows);
        self.measure()
    }

    /// The rows, read-only — the arm's report, profile and cap sites read
    /// them; growth is only ever [`Self::push`]/[`Self::extend`], so the
    /// billing cannot drift from the contents.
    pub(super) fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// Rows and charge, moved out together for a crossing that consumes
    /// them — the pair travels as one value, so the reservation is never
    /// replaced apart from the rows it bounds.
    pub(super) fn into_parts(self) -> (Vec<Row>, WorkspaceCharge) {
        (self.rows, self.charge)
    }

    /// The rows, moved out for a crossing that consumes them — the charge
    /// stays in `self`, which the caller keeps alive for exactly the rows'
    /// use, so the reservation never outlives what it bounds. No
    /// re-measure: the reservation is the rows' bound, and it stays.
    pub(super) fn take_rows(&mut self) -> Vec<Row> {
        std::mem::take(&mut self.rows)
    }

    /// Stamp an outcome onto these rows and re-measure: the `REPORT STATUS`
    /// entry widens every row, so the reservation must be re-taken after it
    /// — the one home for the stamp-then-measure pair, so no site can widen
    /// the rows without re-billing them.
    pub(super) fn stamp(&mut self, outcome: &BatchOutcome, name: Option<&str>) -> Result<()> {
        outcome.stamp(&mut self.rows, name);
        self.measure()
    }

    /// Re-measure the rows held against the workspace ledger — the one
    /// spelling every producer shares, so a batch size the statement's own
    /// `OF n ROWS` chose cannot hold an unbilled container.
    pub(super) fn measure(&mut self) -> Result<()> {
        self.charge
            .resize_with(|| crate::workspace::retained_rows_of(&self.rows))
    }
}

/// The stateless per-allocation size check on a batch about to be handed
/// to the consumer (the expression cap's meter) — not the workspace
/// reservation: that lives in the arm's `InstalledBatch`, resized when a
/// batch is installed and held for exactly the rows' lifetime. The retain
/// disposition's declared state is one batch (ADR-0660): a call of many
/// batches holds and charges one batch's rows, never a running total of
/// the statement's output.
pub(super) fn land_batch(graph: &ExecGraph<'_>, rows: &[Row]) -> Result<()> {
    graph.check_expression_allocation(crate::workspace::retained_rows_of(rows))
}

/// The outcome of one `CALL { … } IN TRANSACTIONS` batch, as the
/// `REPORT STATUS AS <name>` row reports it: `started`, `committed`, the
/// transaction id and the error message all derive from this one value, so
/// an invalid combination (committed without an id, a failed batch with no
/// error) is not representable. The RETRY states get their home here once
/// retry is implemented (LABS-712 follow-up).
pub(super) enum BatchOutcome {
    Committed { id: String },
    Failed { id: String, error: String },
    NeverStarted,
}

impl BatchOutcome {
    /// Write this outcome's `REPORT STATUS AS <name>` column onto every row,
    /// when the call declares one. The one writer of that column: every
    /// reporting site hands its rows over instead of re-spelling the
    /// `Option<(&str, Value)>` policy.
    pub(super) fn stamp(&self, rows: &mut [Row], status_name: Option<&str>) {
        let Some(name) = status_name else {
            return;
        };
        let status = self.status();
        for row in rows {
            row.insert(name.to_owned(), status.clone());
        }
    }

    /// The REPORT STATUS row's wire map, built from the one outcome value.
    fn status(&self) -> Value {
        let (started, committed, id, error) = match self {
            Self::Committed { id } => (true, true, Some(id.as_str()), None),
            Self::Failed { id, error } => (true, false, Some(id.as_str()), Some(error.as_str())),
            Self::NeverStarted => (false, false, None, None),
        };
        Value::map(BTreeMap::from([
            ("started".into(), Value::Bool(started)),
            ("committed".into(), Value::Bool(committed)),
            (
                "transactionId".into(),
                crate::exec::catalog::optional_string_cell(id),
            ),
            (
                "errorMessage".into(),
                crate::exec::catalog::optional_string_cell(error),
            ),
        ]))
    }
}
