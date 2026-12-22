//! The exhaustive classification of plan operators.
//!
//! The planner's operator vocabulary is [`relate_ir::Clause`]: a plan is a
//! pipeline of clauses (plus `UNION` arms and `NEXT` stages) that the
//! executor interprets, so this is the enum the oracle walks. [`kind_of`] is
//! an exhaustive `match` over it with no wildcard arm, so a new `Clause`
//! variant fails to compile here until it is given a [`ClauseKind`], and
//! [`classify`] is an exhaustive `match` over that kind, so the new kind
//! fails to compile until it is mapped to corpus cases, `NotRetaining` or
//! `NoCase`.

use relate_ir::{Clause, Query};

use crate::corpus::{Case, CaseId, Owner};
use crate::vocabulary::{ClauseKind, Role};

/// Exhaustive over [`Clause`]: no `_ =>` arm.
pub fn kind_of(clause: &Clause) -> ClauseKind {
    match clause {
        Clause::Catalog(_) => ClauseKind::Catalog,
        Clause::Match { .. } => ClauseKind::Match,
        Clause::Create { .. } => ClauseKind::Create,
        Clause::Merge { .. } => ClauseKind::Merge,
        Clause::Call { .. } => ClauseKind::Call,
        Clause::Delete { .. } => ClauseKind::Delete,
        Clause::Set { .. } => ClauseKind::Set,
        Clause::Remove { .. } => ClauseKind::Remove,
        Clause::With { .. } => ClauseKind::With,
        Clause::Unwind { .. } => ClauseKind::Unwind,
        Clause::Return { .. } => ClauseKind::Return,
        Clause::CreateIndex { .. } => ClauseKind::CreateIndex,
        Clause::DropIndex { .. } => ClauseKind::DropIndex,
        Clause::ShowIndexes => ClauseKind::ShowIndexes,
        Clause::Finish => ClauseKind::Finish,
        Clause::LoadCsv { .. } => ClauseKind::LoadCsv,
        Clause::CallSubquery { .. } => ClauseKind::CallSubquery,
        Clause::Conditional { .. } => ClauseKind::Conditional,
        Clause::Foreach { .. } => ClauseKind::Foreach,
        Clause::Use { .. } => ClauseKind::Use,
    }
}

/// What the oracle does with one kind of clause.
#[derive(Debug, Clone, Copy)]
pub enum Classification {
    /// The clause is the operator of these corpus cases, each with its
    /// role: the one place a case's role is stated.
    Cases(&'static [(CaseId, Role)]),
    /// The clause holds no state that grows with the input.
    NotRetaining(&'static str),
    /// The clause may retain, but no hermetic case exercises it yet.
    NoCase(&'static str),
}

use CaseId as C;
use Role::{Breaker as B, NonBreaker as N};

const PROJECTION: Classification = Classification::Cases(&[
    (C::GroupByInt, B),
    (C::GroupByString, B),
    (C::Distinct, B),
    (C::CountDistinct, B),
    (C::Collect, B),
    (C::CollectNodes, B),
    (C::Percentile, B),
    (C::SortFull, B),
    (C::TopKLarge, B),
    (C::TopKSmall, N),
    (C::LimitWindow, N),
]);

/// Exhaustive over [`ClauseKind`]: no `_ =>` arm.
pub fn classify(kind: ClauseKind) -> Classification {
    use Classification::{Cases, NoCase, NotRetaining};
    match kind {
        ClauseKind::Catalog => {
            NotRetaining("admin and catalog statements return small closed listings (ADR-0555)")
        }
        ClauseKind::Match => Cases(&[
            (C::HashJoin, B),
            (C::ShortestPath, B),
            (C::PathCollect, B),
            (C::ScanFilter, N),
            (C::ExpandCount, N),
            (C::OptionalMatch, N),
            (C::VarLengthExpand, N),
        ]),
        // A write's transaction delta is retained until commit by design.
        ClauseKind::Create => Cases(&[(C::CreateBulk, B), (C::CreateRel, B)]),
        ClauseKind::Merge => Cases(&[(C::MergeBulk, B)]),
        ClauseKind::Call => NoCase(
            "every shipped procedure returns a small closed listing; no hermetic \
             procedure retains in proportion to the graph",
        ),
        ClauseKind::Delete => Cases(&[(C::DeleteDetach, B)]),
        ClauseKind::Set => Cases(&[(C::SetProperty, B)]),
        ClauseKind::Remove => Cases(&[(C::RemoveProperty, B)]),
        ClauseKind::With | ClauseKind::Return => PROJECTION,
        ClauseKind::Unwind => Cases(&[(C::UnwindMaterialized, B), (C::UnwindStream, N)]),
        ClauseKind::CreateIndex => Cases(&[(C::IndexBuild, B)]),
        ClauseKind::DropIndex => NotRetaining("drops structure; allocates nothing that grows"),
        ClauseKind::ShowIndexes => NotRetaining("a small closed catalog listing (ADR-0555)"),
        ClauseKind::Finish => NotRetaining("the terminal empty projection holds no rows"),
        ClauseKind::LoadCsv => Cases(&[(C::LoadCsv, N)]),
        ClauseKind::CallSubquery => Cases(&[
            (C::SubqueryCollect, B),
            (C::InTransactions, B),
            (C::SubqueryScalar, N),
        ]),
        ClauseKind::Conditional => {
            NotRetaining("selects one branch; each branch body's own clauses are the retainers")
        }
        ClauseKind::Foreach => Cases(&[(C::ForeachCreate, B)]),
        ClauseKind::Use => NotRetaining("routes the statement to a namespace and is a no-op"),
    }
}

/// The role of a case: its owner's classification, or the role the case
/// itself states for a plan-level or expression owner.
pub fn role_of(case: &Case) -> Role {
    match case.owner {
        Owner::UnionArms => Role::Breaker,
        Owner::Expression(role) => role,
        Owner::Clause(kind) => match classify(kind) {
            Classification::Cases(cases) => {
                cases
                    .iter()
                    .find(|(id, _)| *id == case.id)
                    .unwrap_or_else(|| panic!("{:?} is not classified under {kind:?}", case.id))
                    .1
            }
            Classification::NotRetaining(_) | Classification::NoCase(_) => {
                panic!("{:?} sits under {kind:?}, which has no cases", case.id)
            }
        },
    }
}

/// One witness statement per kind: the oracle parses it and requires a
/// clause of that kind, so the table cannot name a kind no statement parses
/// to. `None` for a kind the lowering never produces.
pub fn witness(kind: ClauseKind) -> Option<&'static str> {
    Some(match kind {
        ClauseKind::Catalog => "SHOW DATABASES",
        ClauseKind::Match => "MATCH (n) RETURN n",
        ClauseKind::Create => "CREATE (:W)",
        ClauseKind::Merge => "MERGE (:W {k: 1})",
        ClauseKind::Call => "CALL db.labels() YIELD label RETURN label",
        ClauseKind::Delete => "MATCH (n) DELETE n",
        ClauseKind::Set => "MATCH (n) SET n.k = 1",
        ClauseKind::Remove => "MATCH (n) REMOVE n.k",
        ClauseKind::With => "WITH 1 AS x RETURN x",
        ClauseKind::Unwind => "UNWIND [1] AS x RETURN x",
        ClauseKind::Return => "RETURN 1",
        ClauseKind::CreateIndex => "CREATE INDEX w_i FOR (n:W) ON (n.i)",
        ClauseKind::DropIndex => "DROP INDEX w_i",
        // `SHOW INDEXES` lowers to `Catalog`; no statement lowers to this kind.
        ClauseKind::ShowIndexes => return None,
        ClauseKind::Finish => "MATCH (n) FINISH",
        ClauseKind::LoadCsv => "LOAD CSV FROM 'f.csv' AS row RETURN row",
        ClauseKind::CallSubquery => "CALL { RETURN 1 AS x } RETURN x",
        ClauseKind::Conditional => "WHEN true THEN RETURN 1 AS x ELSE RETURN 2 AS x",
        ClauseKind::Foreach => "FOREACH (i IN [1] | CREATE (:W))",
        ClauseKind::Use => "USE neo4j RETURN 1",
    })
}

/// Call `f` on `query`, on every nested body, and on every `NEXT` stage: the
/// one traversal the kind listing and the `UNION` check both fold over.
pub fn for_each_query(query: &Query, f: &mut impl FnMut(&Query)) {
    f(query);
    for part in &query.parts {
        nested_queries(&part.clauses, &mut |inner| for_each_query(inner, &mut *f));
    }
    if let Some(next) = query.next.as_deref() {
        for_each_query(next, f);
    }
}

/// Every clause kind in `query` and its nested bodies. A `FOREACH` body's
/// own clauses are updating clauses of the loop, not separate operators, and
/// are not listed.
pub fn kinds_in(query: &Query, out: &mut Vec<ClauseKind>) {
    for_each_query(query, &mut |q| {
        q.parts
            .iter()
            .for_each(|part| out.extend(part.clauses.iter().map(kind_of)));
    });
}

/// Whether `query`, or any nested body, has `UNION` arms: the plan-level
/// retainer (the arms' distinct set) that is not a clause of its own.
pub fn has_union_arms(query: &Query) -> bool {
    let mut found = false;
    for_each_query(query, &mut |q| found |= q.parts.len() > 1);
    found
}

fn nested_queries(clauses: &[Clause], visit: &mut impl FnMut(&Query)) {
    for clause in clauses {
        match clause {
            Clause::CallSubquery { query, .. } => visit(query),
            Clause::Conditional {
                branches,
                else_query,
            } => {
                branches.iter().for_each(|(_, branch)| visit(branch));
                else_query.as_deref().into_iter().for_each(&mut *visit);
            }
            Clause::Foreach { clauses, .. } => nested_queries(clauses, visit),
            Clause::Catalog(_)
            | Clause::Match { .. }
            | Clause::Create { .. }
            | Clause::Merge { .. }
            | Clause::Call { .. }
            | Clause::Delete { .. }
            | Clause::Set { .. }
            | Clause::Remove { .. }
            | Clause::With { .. }
            | Clause::Unwind { .. }
            | Clause::Return { .. }
            | Clause::CreateIndex { .. }
            | Clause::DropIndex { .. }
            | Clause::ShowIndexes
            | Clause::Finish
            | Clause::LoadCsv { .. }
            | Clause::Use { .. } => {}
        }
    }
}
