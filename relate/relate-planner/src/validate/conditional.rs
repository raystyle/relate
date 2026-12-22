//! The 42N3A conditional-arm compatibility rule (REL8-2518): the arm
//! classes, the classification fold over the shared body-descent
//! skeleton, and the homogeneity refusal — the whole rule in its
//! validation-local home, read first by the conditional clause checks
//! (`clause.rs`'s `check_conditional_clause` dispatches here) and by
//! nothing else. The clause tables the classification derives from stay
//! in `clause_kind` ([`clause_projects_rows`], the
//! [`procedure_call_writes`] bridge); the arm enumeration it walks is
//! the IR kit's ([`relate_ir::conditional_arm_bodies`]).

use relate_core::{Error, Result};
use relate_ir::{conditional_arm_queries, Clause, Expr, Query};

use super::refuse_empty_arm_body;
use crate::clause_kind::{clause_projects_rows, procedure_call_writes};

/// The 42N3A compatibility class of one conditional arm (REL8-2518) —
/// what the arm does to the outer query. Live Neo4j 2026.10.1 (probed
/// over Bolt, 2026-12-01) refuses a conditional whose arms disagree, and
/// the classes are exactly three:
///
/// - [`ConditionalArmClass::Returning`] — the arm's final stage
///   concludes with `RETURN`, the one shape that answers rows to the
///   outer query (`CREATE (:C) RETURN 1 AS x` returns rows even though
///   it also writes, and is refused beside a bare `CREATE (:D)` arm);
/// - [`ConditionalArmClass::Unit`] — the arm concludes with an update,
///   `FINISH`, a void or writes-flagged procedure call, or a subquery
///   call whose body is itself unit: everything Neo4j accepts beside a
///   write arm ("updates the graph", with `FINISH` and void calls
///   counted in — `CREATE (:C)` beside `FINISH` runs, beside
///   `CALL db.awaitIndexes()` runs, beside `CALL () { CREATE (:C) }`
///   runs);
/// - [`ConditionalArmClass::ReadOnly`] — the arm only reads without
///   returning: a reading `CALL … YIELD` (`db.labels()` beside a write
///   arm is the refused shape), a subquery call whose body returns rows
///   or only reads, or a clause list that simply stops (`MATCH (n)`,
///   `WITH 1 AS a`).
///
/// A lone arm of any class is legal — the rule is homogeneity, not
/// admission — and two read-only arms agree; the compatibility check
/// itself is [`refuse_mixed_arm_classes`], which reads this
/// classification through [`conditional_arm_class`].
///
/// The variants are declared in join precedence order — `Ord::max` is
/// the arm-class join (a returning member makes a whole arm or union
/// returning, a read-only member read-only, else unit), with `Unit` the
/// identity both folds seed from; the declaration order IS the
/// precedence, by this doc's statement, never silently.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum ConditionalArmClass {
    /// Concludes with an update, `FINISH`, a void or writing call, or a
    /// unit subquery call: compatible with every write arm. The join's
    /// identity.
    Unit,
    /// Reads without returning: compatible only with its own class.
    ReadOnly,
    /// Concludes with `RETURN`: answers rows to the outer query. Wins
    /// every join it takes part in.
    Returning,
}

impl ConditionalArmClass {
    /// Every variant, in declaration (join precedence) order — the one
    /// vocabulary listing, beside the declaration it mirrors (the
    /// `ErrorKind::ALL` idiom), for the tests that iterate the classes.
    #[cfg(test)]
    const ALL: [ConditionalArmClass; 3] = [
        ConditionalArmClass::Unit,
        ConditionalArmClass::ReadOnly,
        ConditionalArmClass::Returning,
    ];

    /// The arm-class join over a class iterator — `Ord::max` seeded with
    /// [`ConditionalArmClass::Unit`], the identity the declaration
    /// order carries. The one spelling of the fold both classification
    /// folds read: the concluding-clause fold over a stage's `UNION`
    /// parts ([`conditional_arm_class`]) and the nested-conditional fold
    /// over an inner conditional's own arms
    /// ([`nested_conditional_arm_class`]).
    fn joined(
        classes: impl Iterator<Item = Result<ConditionalArmClass>>,
    ) -> Result<ConditionalArmClass> {
        let mut joined = ConditionalArmClass::Unit;
        for class in classes {
            joined = joined.max(class?);
        }
        Ok(joined)
    }
}

/// Classify one conditional arm's [`ConditionalArmClass`] — the arm's
/// FINAL stage's concluding clauses, folded over its `UNION` parts (a
/// `CREATE (:C) UNION FINISH` arm is unit; a union carrying any
/// read-only part reads). The structure walk is the one shared
/// body-descent skeleton's (ADR-0740): the FINAL-stage cursor and the
/// all-form concluding-clause enumeration, both through
/// [`Query::final_stage_concluding_clauses`] (with the non-empty-stage
/// and non-empty-part invariants surfaced in the kit, once) — the
/// query-level twin of the entries the executor's all-form fold
/// (`parts_have_unit_output`) reads; this fold only supplies the
/// arm-class verdict ([`concluding_arm_class`]) and the `Ord::max` join
/// the enum's declaration order carries.
///
/// The empty shapes are refused at entry — a bodyless `THEN` lowers to
/// a part with no clauses, and the per-arm validation that owns the
/// empty-part rule runs only after the compatibility pass — so every
/// body this descent visits (the arm's own, a nested subquery call's, a
/// nested conditional's arms) is refused through
/// [`refuse_empty_arm_body`] before any body-descent entry expects a
/// clause.
///
/// The class is the FINAL stage's concluding clause's alone: a write
/// earlier in the arm does not make a feed-tailed arm unit — probed
/// live, `CREATE (:C) MATCH (n)` beside `CREATE (:D)`, beside `FINISH`,
/// and the `WITH`-tail and `NEXT`-chain variants are all 42N3A on live
/// Neo4j (the arm reads even though it also writes; only a terminal
/// `RETURN` makes it returning, and only a terminal update, `FINISH` or
/// call makes it unit).
pub(crate) fn conditional_arm_class(
    query: &Query,
    is_write_procedure: &mut impl FnMut(&str) -> bool,
) -> Result<ConditionalArmClass> {
    refuse_empty_arm_body(query)?;
    ConditionalArmClass::joined(
        query
            .final_stage_concluding_clauses()
            .map(|concluding| concluding_arm_class(concluding, is_write_procedure)),
    )
}

/// The per-clause verdict [`conditional_arm_class`] folds — the clause
/// concluding an arm (or one of a final stage's `UNION` parts), answered
/// with its [`ConditionalArmClass`]. The four clauses the tables cannot
/// answer alone get their own arms, each with its own rule; the terminal
/// family then derives from the one-home row-projection table
/// ([`clause_projects_rows`]), never a re-listed member:
///
/// - `RETURN` returns rows — the only concluding clause that does;
/// - `CALL` is two facts: no `YIELD` is the void-call arm
///   (`db.awaitIndexes()`), and a writes-flagged procedure concludes a
///   unit arm regardless of its `YIELD` (the registry's flag, through
///   [`procedure_call_writes`] — a non-void call without `YIELD` is the
///   in-query call the call-site rules refuse, so its class never
///   decides a mix); a reading `YIELD` call reads;
/// - a subquery call is its body: unit when the body is unit (a "unit
///   subquery call"), read-only when the body returns rows or only
///   reads (it is not a unit subquery call, and the arm reads);
/// - a nested conditional is its own arms, joined by the same
///   `Ord::max` the enclosing fold joins a stage's `UNION` parts
///   ([`relate_ir::conditional_arm_queries`], the one arm enumeration);
/// - everything else rides [`clause_projects_rows`]: the clauses it
///   answers `false` (the data writes, the schema DDL — compact and
///   catalog — `FOREACH`, `FINISH`) conclude unit arms, the clauses it
///   answers `true` (the feeding/read family — `MATCH`/`WITH`/`UNWIND`/
///   `USE` tails, `LOAD CSV`, the SHOW family, the catalog reads) read.
///   A new IR variant is compile-forced through that table's no-`_`
///   match before this derivation answers, and its answer derives from
///   the classification it forced. (A catalog write concluding an arm —
///   the one corner where this differs from `clause_class`'s Read line
///   — is a legal standalone part, so the derived unit answer is
///   reachable and decides the mix, the shape the DDL-arm test pins.)
fn concluding_arm_class(
    clause: &Clause,
    is_write_procedure: &mut impl FnMut(&str) -> bool,
) -> Result<ConditionalArmClass> {
    use relate_ir::Clause as Ir;
    Ok(match clause {
        Ir::Return { .. } => ConditionalArmClass::Returning,
        Ir::Call { name, .. } => call_arm_class(name, clause.is_void_call(), is_write_procedure),
        Ir::CallSubquery { query, .. } => subquery_call_arm_class(query, is_write_procedure)?,
        Ir::Conditional {
            branches,
            else_query,
        } => nested_conditional_arm_class(branches, else_query.as_deref(), is_write_procedure)?,
        // The terminal families, derived from the one-home
        // row-projection table — never a re-listed member: the clauses
        // it answers `false` (the data writes, the schema DDL — compact
        // and catalog — `FOREACH`, `FINISH`) conclude unit arms, the
        // clauses it answers `true` (the feeding/read family —
        // `MATCH`/`WITH`/`UNWIND`/`USE` tails, `LOAD CSV`, the SHOW
        // family, the catalog reads) read.
        other => {
            if clause_projects_rows(other) {
                ConditionalArmClass::ReadOnly
            } else {
                ConditionalArmClass::Unit
            }
        }
    })
}

/// The `CALL` arm's class: the void tail ([`Clause::is_void_call`], the
/// one spelling of the fact) is the void-call arm (`db.awaitIndexes()`),
/// and a writes-flagged procedure concludes a
/// unit arm regardless of its `YIELD`; a reading `YIELD` call reads.
///
/// The registry's flag rides the [`procedure_call_writes`] bridge, and
/// the threaded predicate is the facade's access-gate spelling —
/// conservative: a *registered* procedure of unknown writes-ness counts
/// as writing, so an arm calling a store-registered read procedure
/// classifies unit beside write arms (the built-ins carry exact flags;
/// the approximation is the registration-counting one, pinned by the
/// registered-read test).
fn call_arm_class(
    name: &relate_names::SmallName,
    void_call: bool,
    is_write_procedure: &mut impl FnMut(&str) -> bool,
) -> ConditionalArmClass {
    if void_call || procedure_call_writes(name, is_write_procedure) {
        ConditionalArmClass::Unit
    } else {
        ConditionalArmClass::ReadOnly
    }
}

/// The subquery-call arm's class: a unit subquery call concludes a unit
/// arm; a body that returns rows or only reads is not "a unit subquery
/// call", and the arm reads — whatever the body does beside its return:
/// an exporting subquery call is the reading class even when its body
/// also writes (probed live: `CALL () { CREATE (:C) RETURN 1 AS x }`
/// beside `CREATE`, beside `RETURN` and beside `FINISH` are all 42N3A —
/// the wrapped write does not make the arm unit — and beside a reading
/// call it passes 42N3A and dies on the conclude and column rules
/// instead).
///
/// The batched spelling (`… IN TRANSACTIONS`) classifies by its body the
/// same way — a batched unit body beside a returning arm and a batched
/// reading body beside `FINISH` are both 42N3A; a batched unit body
/// beside `FINISH` is one live Neo4j refuses earlier with its own
/// not-supported error, while the engine runs it (the batched arm
/// support its executor pins).
fn subquery_call_arm_class(
    query: &Query,
    is_write_procedure: &mut impl FnMut(&str) -> bool,
) -> Result<ConditionalArmClass> {
    Ok(match conditional_arm_class(query, is_write_procedure)? {
        ConditionalArmClass::Unit => ConditionalArmClass::Unit,
        ConditionalArmClass::ReadOnly | ConditionalArmClass::Returning => {
            ConditionalArmClass::ReadOnly
        }
    })
}

/// The nested-conditional arm's class: the inner conditional's own arms,
/// joined by the same [`ConditionalArmClass::joined`] the enclosing fold
/// joins a stage's `UNION` parts, over the one arm enumeration.
fn nested_conditional_arm_class(
    branches: &[(Expr, Query)],
    else_query: Option<&Query>,
    is_write_procedure: &mut impl FnMut(&str) -> bool,
) -> Result<ConditionalArmClass> {
    ConditionalArmClass::joined(
        conditional_arm_queries(branches, else_query)
            .map(|body| conditional_arm_class(body, is_write_procedure)),
    )
}

/// The 42N3A arm-class compatibility rule, the conditional validation's
/// first pass: every arm must share one [`ConditionalArmClass`] — all
/// returning rows, all unit (updating / `FINISH` / void or writing call
/// / unit subquery call), or all read-only. Live Neo4j reports the
/// class mix before any per-arm refusal (a returning arm beside
/// `FINISH` says 42N3A, not a column disagreement), so
/// `check_conditional_clause` runs this before its per-arm loop; an arm
/// body that lowered to an empty part is refused inside the
/// classification (its own entry guard), keeping that precedence for
/// every non-empty arm.
pub(super) fn refuse_mixed_arm_classes(
    branches: &[(Expr, Query)],
    else_query: Option<&Query>,
    is_write_procedure: &mut impl FnMut(&str) -> bool,
) -> Result<()> {
    // The fallible twin of the arm enumeration: the branchless
    // conditional is answered with the empty-part error here, before the
    // kit's branch-count expect is ever reached.
    let bodies = relate_ir::try_conditional_arm_bodies(branches, else_query)?;
    let mut arm_class = None;
    for (_, query) in bodies {
        let class = conditional_arm_class(query, is_write_procedure)?;
        if arm_class.is_some_and(|first| first != class) {
            return Err(Error::syntax(
                "IncompatibleConditionalQuery: conditional arms must either all return rows \
                 or all update the graph",
            ));
        }
        arm_class = Some(class);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The declaration order IS the join precedence (the enum's doc
    /// states it; `Ord::max` is the join). The vocabulary is carried
    /// once, compile-forced: the rank match below must name every
    /// variant, so an inserted or reordered variant fails compilation
    /// here — stating its rank — before any silent refusal change; the
    /// loops iterate the enum's own [`ConditionalArmClass::ALL`]
    /// listing.
    #[test]
    fn declaration_order_is_the_join_precedence() {
        use ConditionalArmClass::{ReadOnly, Returning, Unit};
        fn rank(class: ConditionalArmClass) -> u8 {
            match class {
                Unit => 0,
                ReadOnly => 1,
                Returning => 2,
            }
        }
        // The join is the rank maximum over every pair, with Unit the
        // identity — iterated over the enum's own ALL listing.
        for a in ConditionalArmClass::ALL {
            for b in ConditionalArmClass::ALL {
                assert_eq!(rank(a.max(b)), rank(a).max(rank(b)));
            }
            assert_eq!(rank(a.max(Unit)), rank(a), "Unit is the identity");
        }
    }
}
