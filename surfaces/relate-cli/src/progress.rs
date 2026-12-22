//! The ADR-0199 statement-progress report and the run bookkeeping behind
//! it: [`Position`] says where a run stopped, [`Progress`] partitions the
//! statements that completed before the failure — durable, in the open
//! transaction, discarded — and [`TxnBook`] is the run's transaction
//! bookkeeping, the state the session's verbs drive (`.begin` opens,
//! `.commit` closes, `.rollback` discards) and the failure site reads one
//! snapshot from. The error envelope (ADR-0194, `errors.rs`) renders the
//! report's fields, the stderr line renders its prose, and the ADR-0402
//! zero-effect note renders its position.

/// Which statement of a multi-statement run is executing (ADR-0199). Built by
/// the batch loop per statement; there is none for a single statement. The
/// fields are private so the invariant the arithmetic below relies on, that
/// `1 <= statement <= statements`, is established once, in [`Position::new`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Position {
    statement: usize,
    statements: usize,
}

impl Position {
    /// How many statements precede this position. The private span base
    /// of the ADR-0199 bookkeeping: the `±1` corrections live here once,
    /// beside the invariant that makes them correct, and no getter leaks
    /// the raw index.
    fn completed_before(self) -> usize {
        self.statement - 1
    }

    /// How many statements a run at this position holds from a block that
    /// began at `opened`: from `opened` through the statement just before
    /// this one — the slice an open transaction reports when the run
    /// fails here. The `.begin` delimiter is included, this position is
    /// not: the statement failing here never completed.
    fn held_since(self, opened: Self) -> usize {
        self.statement - opened.statement
    }

    /// How many statements a block from `opened` through this position
    /// covered, both delimiters included — the span a `.rollback` here
    /// discards, its own statement with it.
    fn span_since(self, opened: Self) -> usize {
        self.statement - opened.statement + 1
    }

    /// The statements that completed at this position, minus `slices` —
    /// the open and discarded slices of a partition — guarded once: the
    /// two together can never exceed the statements that completed. The
    /// one spelling of the partition's bound; the constructor's durable
    /// count and the book's unknown-origin arm both route through it, so
    /// the rule and its diagnostic cannot drift apart.
    fn completed_minus(self, slices: usize) -> usize {
        self.completed_before()
            .checked_sub(slices)
            .expect("open and discarded slices exceed the statements that completed")
    }

    /// Statement number `statement` (1-based) of `statements`.
    pub(crate) fn new(statement: usize, statements: usize) -> Self {
        assert!(
            (1..=statements).contains(&statement),
            "statement {statement} of {statements}"
        );
        Self {
            statement,
            statements,
        }
    }
}

/// The one rendering of a position — `2 of 3` — shared by the ADR-0199
/// progress line and the ADR-0402 zero-effect note, so the two cannot spell
/// the numbering differently.
impl std::fmt::Display for Position {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} of {}", self.statement, self.statements)
    }
}

/// Where a multi-statement run stood when one of its statements failed
/// (ADR-0199): the failed statement's [`Position`] and the partition of the
/// statements that completed before it —
///
/// - `durable`: autocommit statements and the whole of committed
///   `.begin`…`.commit` blocks (delimiters included),
/// - `open`: the statements of the transaction still open at the failure,
///   from its `.begin` to just before the failure,
/// - `discarded`: the whole of blocks closed by `.rollback` (delimiters
///   included).
///
/// The three partition the completed statements exactly; the constructor
/// guards that, the way [`Position::new`] guards its own bounds, so no
/// caller can assemble a report whose arithmetic lies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Progress {
    at: Position,
    durable: usize,
    open: usize,
    discarded: usize,
}

impl Progress {
    /// The report for a failure at `at`, with `open` statements sitting in
    /// the transaction still open and `discarded` dropped by completed
    /// `.rollback` blocks; the durable rest is derived, and the partition
    /// is checked — the open and discarded slices together can never
    /// exceed the statements that completed.
    pub(crate) fn new(at: Position, open: usize, discarded: usize) -> Self {
        Self {
            durable: at.completed_minus(open + discarded),
            at,
            open,
            discarded,
        }
    }

    /// The failed statement's 1-based index, for the error envelope
    /// (ADR-0194): the `statement` field.
    pub(crate) fn statement(&self) -> usize {
        self.at.statement
    }

    /// How many statements the input held, for the error envelope
    /// (ADR-0194): the `statements` field.
    pub(crate) fn statements(&self) -> usize {
        self.at.statements
    }

    /// Statements that completed and are durable: the error object's
    /// `committed`. The one place the durability decision is stated; the
    /// stderr line and the error object both read it.
    pub(crate) fn committed(&self) -> usize {
        self.durable
    }

    /// Statements that completed before the failed one.
    fn completed(&self) -> usize {
        self.at.completed_before()
    }

    /// Statements that never ran.
    fn not_run(&self) -> usize {
        self.at.statements - self.at.statement
    }

    /// The stderr line: `statement 2 of 3 failed; 1 completed and committed;
    /// 1 not run`. When part of what completed is not durable, the middle
    /// clause partitions it:
    /// `3 completed (1 committed, 2 in the open transaction, not committed)`
    /// — and a completed `.rollback` block's slice reads `2 rolled back`.
    pub(crate) fn line(&self) -> String {
        let completed = self.completed();
        let done = if self.open == 0 && self.discarded == 0 {
            format!("{} completed and committed", self.committed())
        } else {
            let mut parts = vec![format!("{} committed", self.committed())];
            if self.open > 0 {
                parts.push(format!(
                    "{} in the open transaction, not committed",
                    self.open
                ));
            }
            if self.discarded > 0 {
                parts.push(format!("{} rolled back", self.discarded));
            }
            format!("{completed} completed ({})", parts.join(", "))
        };
        format!(
            "statement {} failed; {done}; {} not run",
            self.at,
            self.not_run()
        )
    }
}

/// The ADR-0199 bookkeeping of one run's explicit transactions: the
/// recorded origin of the transaction now open (when the run saw its
/// `.begin`), and how many statements completed `.rollback` blocks have
/// discarded. One typed home for the facts [`Progress::new`] partitions
/// and guards: the session's verbs drive it through [`TxnBook::begin`],
/// [`TxnBook::close`] and [`TxnBook::discard_through`], the failure site
/// reads one [`TxnBook::snapshot`], and the slice arithmetic never leaves
/// this module. Openness itself is the engine's fact — `snapshot` takes
/// it as `in_transaction` — so the book records only what the run knows:
/// `Some` origin, or `None` (no transaction begun by a statement of this
/// run, be it closed or begun in the shell, where nothing reports).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TxnBook {
    /// The batch position of the `.begin` that opened the transaction now
    /// open, when the run saw it begin.
    open: Option<Position>,
    /// Statements dropped by completed `.rollback` blocks, delimiters
    /// included.
    discarded: usize,
}

impl TxnBook {
    /// A fresh run: no recorded origin, nothing discarded.
    pub(crate) fn new() -> Self {
        Self {
            open: None,
            discarded: 0,
        }
    }

    /// A successful `.begin` at `at`: the origin is where the run saw it
    /// begin — `None` in the shell, where `at` is absent and nothing
    /// reports.
    pub(crate) fn begin(&mut self, at: Option<Position>) {
        self.open = at;
    }

    /// A successful `.commit`: the transaction closed, its statements are
    /// durable by derivation — nothing to keep but the closing.
    pub(crate) fn close(&mut self) {
        self.open = None;
    }

    /// A successful `.rollback` at `at`: the block it closed — from its
    /// `.begin` through the `.rollback`, delimiters included — is durable
    /// none of itself. A block whose origin the run never saw cannot be
    /// measured, and only the shell — which reports nothing — has one.
    pub(crate) fn discard_through(&mut self, at: Option<Position>) {
        if let (Some(at), Some(opened)) = (at, self.open) {
            self.discarded += at.span_since(opened);
        }
        self.open = None;
    }

    /// The failure report for a run at `at`, given the engine's word on
    /// whether an explicit transaction is open: the partition of the
    /// statements that completed before the failure. An open transaction
    /// slices the batch from the `.begin` the run recorded; an open one
    /// with no recorded origin — never in a reporting batch, where every
    /// `.begin` is a statement — swallows everything not discarded, so
    /// `committed` stays 0 rather than guess.
    pub(crate) fn snapshot(&self, at: Position, in_transaction: bool) -> Progress {
        let open = match (in_transaction, self.open) {
            (false, _) => 0,
            (true, Some(opened)) => at.held_since(opened),
            (true, None) => at.completed_minus(self.discarded),
        };
        Progress::new(at, open, self.discarded)
    }
}

#[cfg(test)]
mod tests {
    use super::{Position, Progress, TxnBook};

    #[test]
    fn progress_counts_what_completed_what_is_durable_and_what_never_ran() {
        let p = |statement, statements, open, discarded| {
            Progress::new(Position::new(statement, statements), open, discarded)
        };
        // The first statement fails: nothing completed, the rest never ran.
        let first = p(1, 3, 0, 0);
        assert_eq!(
            first.line(),
            "statement 1 of 3 failed; 0 completed and committed; 2 not run"
        );
        // The last fails outside any transaction: everything before it
        // completed and is durable, nothing is left.
        let last = p(3, 3, 0, 0);
        assert_eq!(
            last.line(),
            "statement 3 of 3 failed; 2 completed and committed; 0 not run"
        );
        // In a transaction opened by the first statement nothing is durable,
        // however much completed.
        let open = p(3, 4, 2, 0);
        assert_eq!(
            open.line(),
            "statement 3 of 4 failed; 2 completed (0 committed, 2 in the \
             open transaction, not committed); 1 not run"
        );
        assert_eq!(
            (open.completed(), open.committed(), open.not_run()),
            (2, 0, 1)
        );
        assert_eq!(p(2, 3, 0, 0).committed(), 1);
        // Statements before a mid-run `.begin` are durable: the autocommit
        // ones and an earlier committed `.begin`…`.commit` block alike.
        let mid = p(4, 5, 2, 0);
        assert_eq!(mid.committed(), 1);
        assert_eq!(
            mid.line(),
            "statement 4 of 5 failed; 3 completed (1 committed, 2 in the \
             open transaction, not committed); 1 not run"
        );
        let block = p(6, 7, 2, 0);
        assert_eq!(
            (block.completed(), block.committed(), block.not_run()),
            (5, 3, 1)
        );
        // A completed `.rollback` block is durable none of itself, so it
        // lands in the discarded slice — beside an open transaction…
        let rolled = p(6, 7, 2, 3);
        assert_eq!(
            (rolled.completed(), rolled.committed(), rolled.not_run()),
            (5, 0, 1)
        );
        assert_eq!(
            rolled.line(),
            "statement 6 of 7 failed; 5 completed (0 committed, 2 in the \
             open transaction, not committed, 3 rolled back); 1 not run"
        );
        // …and before a failure outside any transaction.
        let rolled_plain = p(5, 5, 0, 3);
        assert_eq!(rolled_plain.committed(), 1);
        assert_eq!(
            rolled_plain.line(),
            "statement 5 of 5 failed; 4 completed (1 committed, 3 rolled \
             back); 0 not run"
        );
        // The smallest real open transaction: only its `.begin` completed,
        // so the wording never claims a commit that did not happen.
        assert_eq!(
            p(2, 2, 1, 0).line(),
            "statement 2 of 2 failed; 1 completed (0 committed, 1 in the open \
             transaction, not committed); 0 not run"
        );
    }

    #[test]
    #[should_panic(expected = "slices exceed the statements that completed")]
    fn a_partition_that_exceeds_the_completed_statements_is_rejected() {
        // 2 completed, but 3 claimed for the open transaction.
        let _ = Progress::new(Position::new(3, 4), 3, 0);
    }

    #[test]
    fn snapshot_partitions_from_the_books_state() {
        let at = |n, total| Position::new(n, total);
        // Nothing open, nothing discarded: everything completed is durable.
        assert_eq!(TxnBook::new().snapshot(at(3, 3), false).committed(), 2);
        // A fresh book with the engine reporting an open transaction — a
        // `.begin` the run never saw, never in a reporting batch — has no
        // recorded origin, so the open slice swallows everything not
        // discarded and `committed` stays 0 rather than guess.
        assert_eq!(TxnBook::new().snapshot(at(3, 4), true).committed(), 0);
        // A transaction open where the run saw it begin: the slice from
        // its `.begin` to just before the failure is not durable.
        let mut open = TxnBook::new();
        open.begin(Some(at(2, 5)));
        let p = open.snapshot(at(4, 5), true);
        assert_eq!(p.committed(), 1);
        assert_eq!(
            p.line(),
            "statement 4 of 5 failed; 3 completed (1 committed, 2 in the \
             open transaction, not committed); 1 not run"
        );
        // The engine's word wins over a stale book: no transaction open
        // means everything outside the discarded slices is durable.
        assert_eq!(open.snapshot(at(4, 5), false).committed(), 3);
    }

    #[test]
    fn the_verbs_drive_the_book_through_the_reporters_repro() {
        let at = |n, total| Position::new(n, total);
        // The reporter's repro: a rolled-back block, then a second,
        // still-open transaction whose run fails — the discarded slice
        // sits beside the open one.
        let mut book = TxnBook::new();
        book.begin(Some(at(1, 7))); // .begin; CREATE; .rollback
        book.discard_through(Some(at(3, 7)));
        book.begin(Some(at(4, 7))); // .begin; CREATE; RETRN fails
        let p = book.snapshot(at(6, 7), true);
        assert_eq!(p.committed(), 0);
        assert_eq!(
            p.line(),
            "statement 6 of 7 failed; 5 completed (0 committed, 2 in the \
             open transaction, not committed, 3 rolled back); 1 not run"
        );
        // A shell `.begin` records no origin, and the book closes clean:
        // both stay observable only through the engine's word.
        let mut shell = TxnBook::new();
        shell.begin(None);
        assert_eq!(shell.snapshot(at(3, 4), true).committed(), 0);
        shell.close();
        assert_eq!(shell.snapshot(at(3, 4), false).committed(), 2);
    }

    #[test]
    #[should_panic(expected = "statement 0 of 3")]
    fn a_position_before_the_first_statement_is_rejected() {
        let _ = Position::new(0, 3);
    }

    #[test]
    #[should_panic(expected = "statement 4 of 3")]
    fn a_position_past_the_last_statement_is_rejected() {
        let _ = Position::new(4, 3);
    }
}
