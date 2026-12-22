//! The implementation shapes a builtin row carries — how the dispatcher
//! evaluates a call's arguments before the row runs — and the value-taking
//! shapes' one call site. The registry's table names a shape per row; the
//! parent module's dispatch reads it.

use std::collections::BTreeMap;

use relate_core::temporal::{BetweenUnit, ClockKind, ClockMode};
use relate_core::{Result, Value};
use relate_ir::Expr;

use crate::eval::case_fold::CaseFold;
use crate::overlay::ExecGraph;
use crate::row::Row;

use super::temporal;

/// A builtin implementation.
pub(super) type Builtin = fn(&ExecGraph<'_>, &str, Vec<Value>) -> Result<Value>;

/// A form-row implementation: like [`Builtin`], but the call's arguments
/// arrive **unevaluated** — a form's trailing argument is syntax the form
/// lowers itself (a property-name identifier, a distance-metric literal),
/// never a value, so the dispatcher hands it the argument expressions.
pub(super) type Form = fn(&ExecGraph<'_>, &Row, &BTreeMap<String, Value>, &[Expr]) -> Result<Value>;

/// The implementation shape a builtin row carries, split on how the
/// dispatcher evaluates the call's arguments: a form row takes them
/// unevaluated, the [`FirstNonNull`](Self::FirstNonNull) row evaluates
/// them in order only up to the first non-null one, and every
/// value-taking shape wraps an [`Applied`] row — the dispatcher evaluates
/// all of them exactly once, in order, before the implementation runs.
#[derive(Clone, Copy)]
pub(super) enum BuiltinImplementation {
    /// A form row: the implementation receives the call's unevaluated
    /// argument expressions ([`Form`]).
    Form(Form),
    /// A value-taking row: the arguments are evaluated before the
    /// implementation runs (the dispatcher's one evaluation site).
    Applied(Applied),
    /// `coalesce`: the dispatcher evaluates the arguments left to right and
    /// stops at the first non-null one, so a later argument (`1 / 0`) never
    /// runs once an earlier one answers — Neo4j's behavior.
    FirstNonNull,
}

/// The value-taking implementation shapes whose type is part of the
/// registration: the plain form for every name, and the row shapes that
/// carry their own data — the clock-access spelling names its kind and
/// mode, the truncate spelling its kind, the `duration.between`/
/// `duration.in*` family its [`BetweenUnit`], and the case-fold family
/// (`toLower`/`lower`/`toUpper`/`upper`) its [`CaseFold`] direction — so no
/// implementation re-derives it from the call name.
#[derive(Clone, Copy)]
pub(super) enum Applied {
    Plain(Builtin),
    Clock(ClockKind, ClockMode),
    Truncate(ClockKind),
    /// A `duration.between`/`duration.in*` row: the unit is part of the
    /// registration, so the implementation never re-derives it from the
    /// call name.
    Between(BetweenUnit),
    /// A `toLower`/`lower`/`toUpper`/`upper` row: the [`CaseFold`] direction
    /// is part of the registration so both dispatch and expression recognizers
    /// consult one table.
    CaseFold(CaseFold),
}

impl Applied {
    /// Run the row over its already-evaluated arguments `vals`; `name` is
    /// the call's lower-cased spelling, which only the plain shape reads.
    pub(super) fn call(self, graph: &ExecGraph<'_>, name: &str, vals: Vec<Value>) -> Result<Value> {
        match self {
            Applied::Plain(implementation) => implementation(graph, name, vals),
            Applied::CaseFold(fold) => {
                let arg = vals
                    .into_iter()
                    .next()
                    .expect("case-fold arity is enforced by resolve_call");
                fold.eval_value(graph, arg)
            }
            // The clock-access spelling's kind and mode come from the row,
            // so the implementation never re-parses the call name; its
            // argument is a timezone (never a value), and the row's
            // one-argument contract was enforced before evaluation.
            Applied::Clock(kind, mode) => {
                relate_core::temporal::construct_clock(kind, mode, vals.first())
            }
            Applied::Truncate(kind) => temporal::truncate_call(kind, vals),
            // The between family's unit comes from the row and its two
            // operands are the row's arity contract; the message names the
            // signature, never the called spelling (every spelling prints
            // `Between`, probed live).
            Applied::Between(unit) => temporal::between_call(
                unit,
                <[Value; 2]>::try_from(vals).expect("the between row's arity is exactly two"),
            ),
        }
    }
}

impl BuiltinImplementation {
    /// Whether the implementation reads the clock on every call: the clock
    /// accessors do by definition, and the one-argument truncate truncates
    /// the current value. Derived from the shape, so a row cannot mislabel
    /// its own sampling.
    pub(super) fn samples_clock(self) -> bool {
        matches!(
            self,
            BuiltinImplementation::Applied(Applied::Clock(..) | Applied::Truncate(_))
        )
    }
}
