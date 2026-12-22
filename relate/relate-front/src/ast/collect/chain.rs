//! The statement-chain family of the generic AST collectors: the
//! UNION/NEXT chain cursors and their position kinds, and the
//! payload-generic statement-body ladder over them — split from the
//! collect root (the LABS-311 size gate) as one self-contained family;
//! `super` re-exports the items. This is the module that owns statement
//! *shape*: which statements are arms or stages of one chain, and how a
//! statement body's definitions and clauses sequence into one walk.

use relate_error::EngineError;
use relate_parser::{Clause, Statement, UnionPart, ValueClause};

/// How a UNION link attached its arm — the typed fact of
/// [`union_arms`]'s second component (the head statement itself is never
/// an arm): `All` keeps every row, `Distinct` (plain `UNION`)
/// deduplicates. Named, so a chain cursor's consumer cannot mistake it
/// for the stage cursor's head fact ([`StagePos`]) — the two cursors
/// share no vocabulary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UnionKind {
    All,
    Distinct,
}

/// A stage cursor's position fact ([`stage_chain`]'s second component):
/// the head of its chain, or a `NEXT` stage reached through it. The head
/// stage's statement-level `VALUE` definitions belong to the chain's
/// block head; a non-head's are its own — the walkers that bind those
/// per arm read this fact to avoid the double bind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StagePos {
    Head,
    Next,
}

/// Every arm of a statement's UNION chain, with the [`UnionKind`] of the
/// link that attached it (`UNION ALL` vs plain `UNION`), in source order —
/// the head statement itself is not an arm. `link` is the head statement's
/// own `union` edge ([`crate::ast::StmtRef::union`] for a walked statement,
/// `Statement::union` for one in hand); `None` yields no arms. The one
/// canonical enumeration of a UNION chain for the validate battery, the
/// lowering's parts fold and [`crate::call_scope`].
pub(crate) fn union_arms<'a>(
    link: Option<&'a UnionPart>,
) -> impl Iterator<Item = (&'a Statement, UnionKind)> + 'a {
    union_links(link).map(|part| {
        let kind = if part.all {
            UnionKind::All
        } else {
            UnionKind::Distinct
        };
        (&part.statement, kind)
    })
}

/// Every link of a `UNION` chain, in order: the cursor [`union_arms`]
/// reads, for the callers that also need a link's own span.
pub(crate) fn union_links<'a>(
    link: Option<&'a UnionPart>,
) -> impl Iterator<Item = &'a UnionPart> + 'a {
    std::iter::successors(link, |part| part.statement.union.as_deref())
}

/// One statement plus every statement of its `UNION` chain, in order: the
/// chain cursor spelled once for the walkers that must visit a whole
/// chain (`once(stmt)` then [`union_arms`]' own traversal).
pub(crate) fn union_chain(stmt: &Statement) -> impl Iterator<Item = &Statement> {
    std::iter::once(stmt).chain(union_arms(stmt.union.as_deref()).map(|(arm, _)| arm))
}

/// One statement's `NEXT` chain, head first, as `(stage, StagePos)`
/// pairs — the shared stage cursor the stage-chain walkers iterate, so
/// the head peel and the tail rebind are never re-spelled per walker.
pub(crate) fn stage_chain(stmt: &Statement) -> impl Iterator<Item = (&Statement, StagePos)> {
    std::iter::successors(Some((stmt, StagePos::Head)), |(stage, _)| {
        stage.next.as_deref().map(|next| (next, StagePos::Next))
    })
}

/// The payload's VALUE-definition bind for [`walk_statement_scoped`]:
/// folds one definition list into the working payload.
pub(crate) type ScopedBindDefs<'a, T> =
    dyn Fn(&[ValueClause], &mut T) -> Result<(), EngineError> + 'a;

/// The payload's clause walk for [`walk_statement_scoped`]: walks one
/// clause list over the working payload.
pub(crate) type ScopedWalkClauses<'a, T> =
    dyn Fn(&[Clause], &mut T) -> Result<(), EngineError> + 'a;

/// The one statement-body ladder, payload-generic: the statement-level
/// and arm-level VALUE definitions and the clauses walk over a working
/// copy of the incoming seed (never the seed itself — a `?` return
/// leaves the caller's bindings untouched), each UNION arm seeding from
/// beneath the arm's definitions when the arm is brace-isolated (the
/// named fact `Statement::is_value_isolated_arm`) or from the working
/// copy otherwise, each NEXT stage from the working copy. The ladder
/// the payload-carrying scope walks ride —
/// [`crate::validate::scope::walk_scope_ordered`] and the
/// dynamic-operand pass (`crate::validate::dynamic`) — so the two
/// cannot drift on statement shape. Returns the working copy (the
/// statement's own resulting bindings).
pub(crate) fn walk_statement_scoped<T: Clone>(
    stmt: &Statement,
    seed: &T,
    bind_defs: &ScopedBindDefs<'_, T>,
    walk_clauses: &ScopedWalkClauses<'_, T>,
) -> Result<T, EngineError> {
    // The statement-level definitions join the seed first — a sibling
    // UNION arm beneath a brace-isolated arm seeds from this state
    // (beneath the arm's own definitions, never from them).
    let mut stmt_scoped = seed.clone();
    bind_defs(&stmt.value_defs, &mut stmt_scoped)?;
    let mut arm = stmt_scoped.clone();
    bind_defs(&stmt.arm_value_defs, &mut arm)?;
    walk_clauses(&stmt.clauses, &mut arm)?;
    if let Some(union) = stmt.union.as_deref() {
        // The union-arm isolation rule, stated as the named fact it is: a
        // brace-isolated VALUE arm's constants scope over that arm's own
        // clauses only, so a sibling arm seeds from the statement scope
        // beneath them — never from the arm-local bindings they joined.
        let arm_seed = if stmt.is_value_isolated_arm() {
            &stmt_scoped
        } else {
            &arm
        };
        walk_statement_scoped(&union.statement, arm_seed, bind_defs, walk_clauses)?;
    }
    // A NEXT stage sees the previous stage's bindings.
    if let Some(next) = &stmt.next {
        walk_statement_scoped(next, &arm, bind_defs, walk_clauses)?;
    }
    Ok(arm)
}
