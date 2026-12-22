//! CIP-231 local callables: the front-end resolver that rewrites `DEFINE`
//! blocks and their call sites away before lowering (ADR-0382).
//!
//! The parser attaches every `DEFINE PROCEDURE`/`DEFINE FUNCTION` block to
//! the [`Statement`] whose block heads it ([`Statement::definitions`]).
//! This module walks the whole statement tree once, in scope order, and
//! eliminates local callables: each definition is validated, its body
//! rewritten (so nested definitions and nested invocations resolve
//! first), and each visible call site rewritten into plain pre-existing
//! Cypher (see [`rewrite`]). The planner and executor never see a local
//! callable.
//!
//! Scoping (the CIP's visibility rules, made structural):
//!
//! - A definition is visible only inside the statement block that contains
//!   it and the blocks nested within it (a fresh frame per block: UNION
//!   arms, NEXT stages, `CALL`/expression-subquery bodies, and WHEN/ELSE
//!   arms are each their own block, so a definition never escapes its
//!   block -- "Local callable not visible because: defined in another
//!   (sub)query").
//! - Within its block, a definition is visible only from its own position
//!   onward (registration order -- "no calls before definition").
//! - A call site inside a callable's own body, or inside the body of a
//!   callable defined within it, cannot name it (the `bodies` stack --
//!   "recursive calls are not supported", "call of parent definition").
//! - Compilation-unit-wide name uniqueness per kind (procedures and
//!   functions are independent namespaces, CIP-230): a repeated name is
//!   the 42I77 error.
//!
//! Gating: the engine's statement admission calls
//! [`crate::parse_and_lower_statement_with_preview`], which fails closed
//! on any `DEFINE` with the ADR-0371 authored error unless
//! `RELATE_PREVIEW` enables `local-callables` (the same admission path
//! as the CIP-278 `hybrid-search` gate).

mod callable;
mod inline;
mod rewrite;
mod validate;
mod visit;

/// The parsed body's emitted yield-column names, as the resolver's YIELD
/// mapping reads them — the one derivation, re-exported for the
/// compat-callables table's health test (ADR-0699), which pins each
/// table row's `returns` to what its body actually emits.
#[cfg(test)]
pub(crate) use validate::body_export_names;

use crate::ident_hash::IdentHashSet;
use relate_names::SmallName;

use relate_core::{Error, Result};
#[cfg(test)]
use relate_error::EngineError;

use self::callable::{AuthoredBody, Callable, CallableBody};
#[cfg(test)]
use crate::ast::tree::walk_statement_tree;
use crate::validate::CallSite;
use relate_parser::{
    Expr, LocalCallableKind, LocalDefinition, LocalDefinitionBody, LocalParam, Statement,
};

/// Rewrites every local callable definition and call site in `stmt` away.
/// Called by the front-end parse entries before lowering; after it, no
/// `DEFINE` block and no local invocation remains anywhere in the tree.
/// All the CIP-231 authored errors (name conflicts, recursion, USE and
/// `IN TRANSACTIONS` combinations, non-scalar function bodies, procedure
/// output-signature mismatches) are raised here, before lowering.
pub(crate) fn resolve(stmt: &mut Statement) -> Result<()> {
    let mut resolver = Resolver::default();
    resolver.resolve_statement(stmt, CallSite::of_statement(stmt))?;
    if resolver.has_definitions && resolver.has_in_transactions {
        return Err(Error::syntax(
            "'CALL { ... } IN TRANSACTIONS' is not supported in combination with 'DEFINE'.",
        ));
    }
    Ok(())
}

/// Whether the statement's AST carries a CIP-231 `DEFINE` block anywhere
/// (a local callable definition at any subquery depth) -- the predicate
/// the ADR-0371 `local-callables` preview gate checks before the resolver
/// rewrites anything. A walk error propagates: the gate never answers
/// "no" over a tree it could not walk.
#[cfg(test)]
pub fn statement_uses_local_callables(stmt: &Statement) -> std::result::Result<bool, EngineError> {
    let mut uses = false;
    walk_statement_tree(
        stmt,
        &mut |stmt| {
            if !stmt.definitions().is_empty() {
                uses = true;
            }
            Ok(())
        },
        &mut |_| Ok(()),
        &mut |_| Ok(()),
    )?;
    Ok(uses)
}

/// The resolver state: the scope frames (one per statement block, the
/// innermost last), the body stack (recursion guard), the
/// compilation-unit-wide name registries, and the whole-unit flags.
#[derive(Default)]
pub(super) struct Resolver {
    frames: Vec<Vec<Callable>>,
    bodies: Vec<(LocalCallableKind, SmallName)>,
    /// The compilation-unit-wide name registry, keyed on the (kind,
    /// name) pair -- procedures and functions are independent namespaces
    /// (CIP-230), so the pair is one vocabulary, not two parallel sets.
    names: IdentHashSet<(LocalCallableKind, SmallName)>,
    has_definitions: bool,
    has_in_transactions: bool,
    /// While an [`AuthoredBody`] is being resolved at a call site: the
    /// per-frame counts of callables it may see ([`AuthoredBody::visible`]).
    /// `None` outside it, when every registered callable is visible.
    visible: Option<Vec<usize>>,
    /// The fresh-internal-name counter of this resolve pass (see
    /// `rewrite.rs`'s `next_internal_name`).
    internal_counter: usize,
    /// The call-site expansion budget (security): each rewritten call
    /// site deep-clones its definition's body, so chained definitions
    /// compound exponentially. One budget for the whole compilation
    /// unit bounds the total expansion before the clone storm can
    /// hang or OOM the process (a preview-gated store still serves
    /// untrusted queries).
    expansions: u32,
}

impl Resolver {
    /// Resolves one statement block at call site `site`: registers its
    /// definitions (rewriting each body first, in order), rewrites its
    /// clauses, then recurses into its UNION arms and NEXT stages, each a
    /// fresh frame. This block's clauses and UNION arms sit at
    /// `site.of_stage(stmt)`; the NEXT-stage recursion takes `site`
    /// because the callee derives its own stage site, so a stage feeding a
    /// NEXT can never inherit a body site's leniency. The stage rule
    /// matters here, on the written statement, so a local call gets the
    /// registered verdict at every position: once the rewrite replaces the
    /// call with a subquery ending in a `RETURN`, the downstream
    /// call-site validator can no longer see the shape to reject it.
    pub(super) fn resolve_statement(&mut self, stmt: &mut Statement, site: CallSite) -> Result<()> {
        self.frames.push(Vec::new());
        // The head phase runs inside the frame; every exit path below
        // pops it — an error mid-head leaves no stale frame behind (the
        // whole resolve aborts on one, but the invariant holds by
        // construction, not by the abort masking it).
        let head = self.resolve_framed_block(stmt, site);
        // The frame's extent is the parser-provenance flag, one branch:
        // a brace-wrapped statement's definitions do not escape its
        // braces — the UNION arms and NEXT stages chained *after* a
        // `{ DEFINE … }` body are sibling blocks, not nested ones, so
        // the frame dies with the braces — while an unbraced block's
        // definitions, per the grammar, head its whole `<statement
        // block>`, so they DO reach its stages and the frame dies after
        // the chain.
        if stmt.brace_wrapped {
            self.frames.pop();
            let head_site = head?;
            self.resolve_chain(stmt, site, head_site)
        } else {
            let result = head.and_then(|head_site| self.resolve_chain(stmt, site, head_site));
            self.frames.pop();
            result
        }
    }

    /// The block's head phase, inside the pushed frame: register the
    /// definitions (rewriting each body first, in order), rewrite the
    /// statement-level VALUE definitions' expressions, then the clauses
    /// at the head stage site — the site value the chain phase reads.
    fn resolve_framed_block(&mut self, stmt: &mut Statement, site: CallSite) -> Result<CallSite> {
        let definitions = std::mem::take(&mut stmt.definitions);
        for definition in definitions {
            self.register_definition(definition)?;
        }
        for value_clause in stmt.all_value_defs_mut() {
            for binding in &mut value_clause.bindings {
                self.visit_expr(&mut binding.expr)?;
            }
        }
        let head_site = site.of_stage(stmt);
        self.visit_clauses(&mut stmt.clauses, head_site)?;
        Ok(head_site)
    }

    /// The block's chain, below its head clauses: each UNION arm at the
    /// head's stage site, each NEXT stage as its own block at the
    /// block's site (the callee derives its own stage site).
    fn resolve_chain(
        &mut self,
        stmt: &mut Statement,
        site: CallSite,
        head_site: CallSite,
    ) -> Result<()> {
        if let Some(union) = &mut stmt.union {
            self.resolve_statement(&mut union.statement, head_site)?;
        }
        if let Some(next) = &mut stmt.next {
            self.resolve_statement(next, site)?;
        }
        Ok(())
    }

    /// Validates one definition, rewrites its body (with the recursion
    /// guard raised), and registers it in the current frame.
    fn register_definition(&mut self, definition: LocalDefinition) -> Result<()> {
        self.has_definitions = true;
        validate::validate_definition(&definition)?;
        if !self
            .names
            .insert((definition.kind, definition.name.clone()))
        {
            return Err(Error::syntax(format!(
                "Local callable {}() is already defined.",
                definition.name
            )));
        }
        let body = self.resolve_body(
            definition.kind,
            &definition.name,
            &definition.params,
            definition.body,
        )?;
        self.frames
            .last_mut()
            .expect("resolve_statement pushed a frame")
            .push(Callable {
                kind: definition.kind,
                name: definition.name,
                params: definition.params,
                body,
            });
        Ok(())
    }

    /// A definition's body, resolved: normalised to its expression form when
    /// it has one, its own local calls rewritten under the recursion guard,
    /// and classified for the call sites. The written expression and the
    /// definitions visible here are captured before resolution rewrites the
    /// body, for the case where resolution leaves a subquery in a body that
    /// was inlinable as written.
    fn resolve_body(
        &mut self,
        kind: LocalCallableKind,
        name: &SmallName,
        params: &[LocalParam],
        body: LocalDefinitionBody,
    ) -> Result<CallableBody> {
        let mut body = inline::as_expression_body(kind, body);
        let visible: Vec<usize> = self.frames.iter().map(Vec::len).collect();
        let written = match &body {
            LocalDefinitionBody::Expression(expr) if inline::inlinable(expr, params) => {
                Some(expr.clone())
            }
            _ => None,
        };
        self.bodies.push((kind, name.clone()));
        let result = match &mut body {
            LocalDefinitionBody::Expression(expr) => self.visit_expr(expr),
            LocalDefinitionBody::Query(query) => self.resolve_statement(query, CallSite::Body),
        };
        self.bodies.pop();
        result?;
        Ok(match body {
            LocalDefinitionBody::Expression(expr) if inline::inlinable(&expr, params) => {
                CallableBody::Inline(expr)
            }
            resolved => match written {
                Some(expr) => CallableBody::Authored {
                    written: AuthoredBody { expr, visible },
                    resolved,
                },
                None => CallableBody::Subquery(resolved),
            },
        })
    }

    /// Resolves `expr`'s local calls with only `visible` in sight (an
    /// [`AuthoredBody::visible`] snapshot), restoring the unrestricted view
    /// on every exit.
    pub(in crate::local_callables) fn resolve_within(
        &mut self,
        visible: &[usize],
        expr: &mut Expr,
    ) -> Result<()> {
        let outer = self.visible.replace(visible.to_vec());
        let resolved = self.visit_expr(expr);
        self.visible = outer;
        resolved
    }

    /// The visible local callable of `kind` named `name`, innermost frame
    /// first: the one frame search the call-site validation's predicate and
    /// [`Resolver::lookup`] both read. Matches verbatim authored spelling
    /// (`&str`) — local callables are spelling-keyed for both kinds.
    fn frame_callable(&self, kind: LocalCallableKind, name: &str) -> Option<&Callable> {
        self.frames
            .iter()
            .enumerate()
            .rev()
            .find_map(|(depth, frame)| {
                // Resolving a definition's own body: a frame the definition
                // did not see holds nothing for it, and a frame it saw holds
                // only what it held then.
                let seen = self.visible.as_ref().map_or(frame.len(), |limits| {
                    limits.get(depth).copied().unwrap_or(0).min(frame.len())
                });
                frame[..seen]
                    .iter()
                    .find(|callable| callable.kind == kind && callable.name == *name)
            })
    }

    /// The visible callable of `kind` named `name` (verbatim authored
    /// spelling), innermost frame first, or `None` when the name is not a
    /// visible local callable (the call site then falls through to the
    /// engine's own named-callable handling). A name on the body stack is the
    /// recursion error.
    fn lookup(&mut self, kind: LocalCallableKind, name: &str) -> Result<Option<Callable>> {
        if self
            .bodies
            .iter()
            .any(|(body_kind, body_name)| *body_kind == kind && *body_name == *name)
        {
            return Err(Error::syntax(format!(
                "Local callable {name}() is not visible from this call site: recursive \
                 calls and calls of parent definitions are not supported"
            )));
        }
        if let Some(callable) = self.frame_callable(kind, name).cloned() {
            // The budget is charged at the clone's birth (the only
            // place every lookup consumer -- the rewrites, any future
            // call-site kind -- pays by construction, not by remembered
            // convention).
            let weight = match &callable.body {
                CallableBody::Inline(expr) => inline::node_count(expr).saturating_add(1),
                CallableBody::Authored { resolved, .. } | CallableBody::Subquery(resolved) => {
                    rewrite::body_weight(resolved)?
                }
            };
            self.charge_weight(weight)?;
            return Ok(Some(callable));
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests;
