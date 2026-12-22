//! The oracle's shared vocabulary: the clause kinds the planner can emit and
//! the role a retaining case plays. Both `classify` and `corpus` name these,
//! so they live below both.

/// Declares [`ClauseKind`] and its `ALL` from one list, so a kind cannot be
/// missing from `ALL`: the enum and the list are the same tokens.
macro_rules! clause_kinds {
    ($($kind:ident),+ $(,)?) => {
        /// One variant of [`Clause`], without its fields.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum ClauseKind {
            $($kind),+
        }

        impl ClauseKind {
            /// Every kind, for the witness check and the report.
            pub const ALL: &'static [ClauseKind] = &[$(ClauseKind::$kind),+];
        }
    };
}

clause_kinds!(
    Catalog,
    Match,
    Create,
    Merge,
    Call,
    Delete,
    Set,
    Remove,
    With,
    Unwind,
    Return,
    CreateIndex,
    DropIndex,
    ShowIndexes,
    Finish,
    LoadCsv,
    CallSubquery,
    Conditional,
    Foreach,
    Use,
);

/// Whether a retaining case is a declared breaker (ADR-0555: sort, collect,
/// distinct, join build side, aggregate, the write set, ...) or must stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// May retain state proportional to its input; each charges it.
    Breaker,
    /// Must not retain in proportion to input rows: its peak is flat in the
    /// row count.
    NonBreaker,
}
