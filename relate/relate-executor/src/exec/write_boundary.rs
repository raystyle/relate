//! The write boundary's one ordered home (ADR-0764, ADR-0765): the
//! ordered steps a batch of writes closes with — every statement, every
//! `CALL { … } IN TRANSACTIONS` batch, the batched bulk-write chunk
//! (ADR-0209) — one step table, each step declaring the scopes it runs
//! at, every scope a selection from that table. The step order lives
//! here once; a scope is a selection, never a restatement.

use relate_core::Result;

use crate::overlay::ExecGraph;

use super::constraint_validation::validate_constraints;
use super::index_key_validation::validate_index_key_sizes;
use super::property_defaults;
use super::redo_slice::ValidationSlice;

/// The write-boundary scopes a batch of writes can close at.
#[derive(Clone, Copy)]
pub(super) enum Boundary {
    /// The full boundary: the statement's (or `CALL { … } IN
    /// TRANSACTIONS` batch's) own closure — every step.
    Statement,
    /// The `execute_unvalidated` test seam's scope: the statement boundary
    /// with the constraint-validation step off, so the writes stay in the
    /// redo slice the next `validate_constraints` checks. The defaults and
    /// the key-size step still land — they are the boundary's own writes
    /// and checks, not the constraint validation the seam defers.
    #[cfg(test)]
    Unvalidated,
    /// The batched bulk-write chunk's closure (ADR-0209): a chunk commits
    /// on its own and runs no clause loop, so it takes the chunk-scoped
    /// steps only. Three steps stay off it, mirroring the bulk path's own
    /// rules: the write-time uniqueness check and the property defaults
    /// are the statement boundary's facts (the chunk takes no statement
    /// boundary), and the constraint validation is the bulk path's own
    /// gate — it refuses a constraint created during the run instead.
    Chunk,
}

/// One write-boundary step, in the one order every scope keeps its
/// selected steps in — generated, with its [`Step::ALL`] table, from the
/// one variant list below (the `tck_error_classes!` precedent): a new
/// step and its table entry land together or not at all, and
/// `close_boundary`'s exhaustive match is the compile-time signal that
/// forces the new step's fold arm.
macro_rules! boundary_steps {
    ($(($doc:expr, $variant:ident)),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq)]
        enum Step {
            $(
                #[doc = $doc]
                $variant,
            )+
        }

        impl Step {
            /// Every step, in the boundary's one order — the table
            /// [`Boundary::steps`] selects from, generated from the same
            /// variant list as the enum.
            const ALL: [Step; [$(Step::$variant,)+].len()] = [$(Step::$variant,)+];
        }
    };
}

boundary_steps! {
    ("The uniqueness violation a write recorded when it landed \
      (ADR-0765 — the write-time check, so it outranks every \
      commit-time check).", UniqueWrites),
    ("The `DeleteConnectedNode` check of each node deleted while still \
      related (ADR-0760).", ConnectedDeletes),
    ("The graph type's property default values — a write, so it lands \
      before the slice below is classified and the validators see the \
      defaulted properties like any other write.", PropertyDefaults),
    ("The range-index key-size limit (ADR-0764).", IndexKeySizes),
    ("The post-statement constraint validation (ADR-0172).", Constraints),
}

impl Step {
    /// The scopes this step runs at, answered scope-major: the full
    /// statement boundary keeps every step, the write-time uniqueness
    /// check first (ADR-0765 — it outranks every commit-time check); the
    /// bulk chunk keeps the two checks (its own gate owns its constraint
    /// rule, and defaults are the statement boundary's fact); the
    /// unvalidated test seam keeps the statement steps minus the two
    /// validation-shaped checks it defers — the write-time uniqueness
    /// check and the constraint validation — so a future step inherits
    /// the seam by default.
    fn runs_at(self, scope: Boundary) -> bool {
        match scope {
            Boundary::Statement => true,
            Boundary::Chunk => matches!(self, Step::ConnectedDeletes | Step::IndexKeySizes),
            #[cfg(test)]
            Boundary::Unvalidated => !matches!(self, Step::UniqueWrites | Step::Constraints),
        }
    }
}

impl Boundary {
    /// The ordered steps this scope closes with: the one step table,
    /// filtered by each step's scopes.
    fn steps(self) -> impl Iterator<Item = Step> {
        Step::ALL
            .iter()
            .copied()
            .filter(move |step| step.runs_at(self))
    }
}

/// Close the write boundary at `scope`: the scope's ordered steps, folded
/// in the table's order. The two validators share the boundary's one
/// classification of the unvalidated redo slice (ADR-0172 §1), computed
/// at the first validator step. A step that cannot trip at a scope
/// self-cheapens there: a delete chunk classifies no entity for the
/// key-size walk, and a row-space chunk records no connected delete. A
/// relationship a concurrent writer added after the bulk preflight fails
/// the chunk mid-run, as ADR-0209 documents.
pub(super) fn close_boundary(graph: &ExecGraph<'_>, scope: Boundary) -> Result<()> {
    let mut classified: Option<(ValidationSlice, usize)> = None;
    for step in scope.steps() {
        match step {
            Step::UniqueWrites => graph.check_unique_writes()?,
            Step::ConnectedDeletes => graph.check_connected_deletes()?,
            Step::PropertyDefaults => property_defaults::apply_property_defaults(graph)?,
            Step::IndexKeySizes => {
                let (slice, _) = classify_once(graph, &mut classified);
                validate_index_key_sizes(graph, slice)?;
            }
            Step::Constraints => {
                let (slice, end) = classify_once(graph, &mut classified);
                validate_constraints(graph, slice, end)?;
            }
        }
    }
    Ok(())
}

/// The boundary's one slice classification, computed at the first
/// validator step and reused by both validators — the shared walk of the
/// redo ops not yet validated (ADR-0172 §1). The slice is borrowed from
/// the memo; the end position is copied.
fn classify_once<'a>(
    graph: &ExecGraph<'_>,
    classified: &'a mut Option<(ValidationSlice, usize)>,
) -> (&'a ValidationSlice, usize) {
    let (slice, end) =
        classified.get_or_insert_with(|| graph.unvalidated_redo(ValidationSlice::classify));
    (slice, *end)
}
