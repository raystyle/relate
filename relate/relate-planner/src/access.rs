//! The one read/write/schema fold over a statement's clauses, shared by
//! the ADR-0116 §4 namespace write gate ([`crate::namespaces::is_write`])
//! and the Neo4j Query API v2 `queryType` classifier
//! ([`crate::query_type::query_type`]): both are projections of
//! [`plan_access_for`], so their traversal coverage and clause classification
//! cannot drift apart.
//!
//! Coverage: each part's TOP-LEVEL clauses (UNION arms are parts; NEXT
//! stages recurse via [`crate::walk_plan_parts`] on plans and
//! [`crate::walk_query_parts`] on nested branch queries), with
//! `WHEN`/`ELSE` branch bodies and `CALL { … }` bodies recursed into via
//! [`query_access`] (ADR-0820) — deliberately NOT expression subqueries,
//! because a read-only `CALL { … }` nested in an `EXISTS`/`COUNT`/`COLLECT`
//! expression must not reclassify the statement as a write.
//!
//! Distinct from the plan-time `clause_is_write` in `validate.rs`, which
//! rejects writes inside subquery EXPRESSIONS and so inspects `CALL { … }`
//! bodies instead of classifying them outright.
//!
//! The schema-vs-write clause split lives in
//! [`crate::clause_kind::clause_class`]; this module only folds its
//! classes into [`Access`] flags.

use relate_ir::{Clause, Query};

use relate_ir::conditional_arm_queries;

use crate::clause_kind::{
    clause_class, clause_is_in_transactions, procedure_call_writes, ClauseClass,
};
use crate::dead_write::DeadWrites;
use crate::LogicalPlan;

/// The read/write/schema flags the statement fold accumulates.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Access {
    /// Any read clause (MATCH / OPTIONAL MATCH, RETURN, WITH, UNWIND, SHOW,
    /// a `CALL` of a procedure not flagged writes, USE, FINISH, …).
    pub read: bool,
    /// Any write clause (CREATE / MERGE / DELETE / SET / REMOVE / FOREACH /
    /// LOAD CSV, database / graph-type DDL, `CALL { … } IN TRANSACTIONS`, a
    /// `CALL` of a writes-flagged procedure, …).
    pub write: bool,
    /// Any schema clause (CREATE/DROP INDEX, CREATE/DROP CONSTRAINT, in
    /// either IR or `Catalog` form).
    pub schema: bool,
}

impl Access {
    const READ: Access = Access {
        read: true,
        write: false,
        schema: false,
    };
    const WRITE: Access = Access {
        read: false,
        write: true,
        schema: false,
    };
    const SCHEMA: Access = Access {
        read: false,
        write: false,
        schema: true,
    };

    fn absorb(&mut self, other: Access) {
        self.read |= other.read;
        self.write |= other.write;
        self.schema |= other.schema;
    }

    /// The write projection the ADR-0116 §4 namespace gates use: schema
    /// (index/constraint DDL) mutates the catalog, so it counts as a
    /// write there.
    pub(crate) fn is_write(self) -> bool {
        self.write || self.schema
    }
}

/// Which view of the fold is being taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AccessView {
    /// The conservative write gate ([`crate::namespaces::is_write`]): every
    /// write clause counts, a `LOAD CSV` included.
    Gate,
    /// The `queryType` report ([`crate::query_type::query_type`]): a
    /// `LOAD CSV` is a read, and a data write on a provably empty row
    /// stream ([`crate::dead_write`]) is a read too (ADR-0937).
    QueryType,
}

impl AccessView {
    /// The dead-write tracker of this view: only the `queryType` view
    /// drops dead writes.
    fn dead_writes(self) -> DeadWrites {
        match self {
            AccessView::Gate => DeadWrites::disabled(),
            AccessView::QueryType => DeadWrites::enabled(),
        }
    }
}

/// Fold a whole plan under `view`: each part's top-level clauses, recursing
/// into NEXT stages.
pub(crate) fn plan_access_for(
    plan: &LogicalPlan,
    view: AccessView,
    is_write_procedure: &mut impl FnMut(&str) -> bool,
) -> Access {
    let mut acc = Access::default();
    crate::walk_plan_parts(plan, &mut |part| {
        acc.absorb(part_access(part, view, is_write_procedure));
    });
    acc
}

/// Fold a nested `WHEN`/`ELSE` branch query: its parts and its own NEXT
/// tail, via the shared [`crate::walk_query_parts`].
fn query_access(
    query: &Query,
    view: AccessView,
    is_write_procedure: &mut impl FnMut(&str) -> bool,
) -> Access {
    let mut acc = Access::default();
    crate::walk_query_parts(query, &mut |part| {
        acc.absorb(part_access(part, view, is_write_procedure));
    });
    acc
}

/// Fold one part's top-level clauses. The dead-write state is per part: a
/// `NEXT` stage or `UNION` arm starts a live stream.
fn part_access(
    part: &[Clause],
    view: AccessView,
    is_write_procedure: &mut impl FnMut(&str) -> bool,
) -> Access {
    let mut acc = Access::default();
    let mut dead = view.dead_writes();
    for clause in part {
        acc.absorb(if dead.step(clause) {
            Access::READ
        } else {
            clause_access(clause, view, is_write_procedure)
        });
    }
    acc
}

/// Classify one top-level clause into the fold. A `CALL` yields both bits
/// from one predicate call; [`crate::query_type::query_type`] still ORs in
/// [`crate::namespaces::plan_calls_write_procedure`]'s full-tree sweep for
/// the nested positions this fold skips (expression subqueries).
fn clause_access(
    clause: &Clause,
    view: AccessView,
    is_write_procedure: &mut impl FnMut(&str) -> bool,
) -> Access {
    match clause {
        Clause::Call { name, .. } => {
            let write = procedure_call_writes(name, is_write_procedure);
            Access {
                read: !write,
                write,
                ..Access::default()
            }
        }
        // `CALL { … } IN TRANSACTIONS` batches commit as they run, so it
        // stays a write whatever its body does (ADR-0820).
        Clause::CallSubquery { .. } if clause_is_in_transactions(clause) => Access::WRITE,
        // Any other `CALL { … }` is classified by its body: a write in any
        // branch (UNION arm, NEXT stage, nested `CALL { … }`) makes it a
        // write, a body that only reads leaves it a read (ADR-0820,
        // superseding the outright rule of ADR-0402).
        Clause::CallSubquery { query, .. } => query_access(query, view, is_write_procedure),
        // A `LOAD CSV` only reads its file; the write gate keeps the clause
        // table's conservative `Write` (ADR-0937).
        Clause::LoadCsv { .. } if matches!(view, AccessView::QueryType) => Access::READ,
        Clause::Conditional {
            branches,
            else_query,
        } => {
            let mut acc = Access::default();
            for query in conditional_arm_queries(branches, else_query.as_deref()) {
                acc.absorb(query_access(query, view, is_write_procedure));
            }
            acc
        }
        other => match clause_class(other) {
            ClauseClass::Read => Access::READ,
            ClauseClass::Write => Access::WRITE,
            ClauseClass::Schema => Access::SCHEMA,
        },
    }
}
