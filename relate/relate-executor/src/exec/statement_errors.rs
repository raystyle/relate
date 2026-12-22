//! The executor's error-scope policy: which errors belong to the whole
//! statement ([`is_statement_fatal`], [`ends_the_statement`]) and which a
//! predicate's evaluation over one candidate raises
//! ([`predicate_error_defers`]) — the one classification ([`classify`])
//! the completion policy, the `CALL … IN TRANSACTIONS` error policy, the
//! far-node probe and the rung ladder's walker decline all read.

use relate_core::Error;

/// How far an error reaches: the one disposition every scope predicate
/// below reads.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ErrorDisposition {
    /// A predicate's evaluation over one candidate's values raised it: a
    /// re-evaluation on the same inputs raises it again, so it may defer.
    Value,
    /// A failure of the store, the engine or the statement's shape that
    /// neither defers nor ends the statement for a nested policy.
    Standing,
    /// An expression or processing budget refusal: it ends the statement
    /// but stays a batch's failure to an `ON ERROR` policy.
    Budget,
    /// A cancellation (a statement deadline included) or the
    /// nested-evaluation budget refusal: no `ON ERROR` policy absorbs it.
    Fatal,
}

/// The disposition of `error`, through its span. Exhaustive over the
/// taxonomy: a new variant decides its disposition here, at compile time.
///
/// The value classes defer, `Syntax` and `Semantic` among them: the
/// planner rejects a malformed statement before any walk runs, so at a
/// predicate pass these are evaluation-time rejections of one value
/// (`point()` over a non-map, a `normalize()` without an argument). An
/// `Execution` payload is a value error unless the one canonical typed
/// scan of its class says it ends the statement.
fn classify(error: &Error) -> ErrorDisposition {
    match error {
        Error::Located { error, .. } => classify(error),
        Error::Syntax(_)
        | Error::Semantic(_)
        | Error::ArgumentError(_)
        | Error::ArgumentValue { .. }
        | Error::ProcedureCall(_)
        | Error::InvalidArgumentType(_)
        | Error::TypeError(_)
        | Error::TruncationUnit { .. }
        | Error::Type(_)
        | Error::VectorDimensionMismatch { .. }
        | Error::Arithmetic(_) => ErrorDisposition::Value,
        Error::Execution(payload) => {
            if relate_error::nested_error_class(payload)
                .is_some_and(|class| class.ends_the_statement())
            {
                ErrorDisposition::Fatal
            } else {
                ErrorDisposition::Value
            }
        }
        Error::Cancelled => ErrorDisposition::Fatal,
        Error::Capacity { .. } | Error::ResourceLimit { .. } => ErrorDisposition::Budget,
        Error::UniquenessViolation { .. }
        | Error::ConstraintCreationFailed { .. }
        | Error::ProcedureNotFound { .. }
        | Error::ParameterMissing(_)
        | Error::DatabaseNotFound { .. }
        | Error::WrongIndexType { .. }
        | Error::TimedOut { .. }
        | Error::Conflict
        | Error::Storage(_)
        | Error::DestinationExists { .. }
        | Error::StoreNotFound { .. }
        | Error::CodecRefused { .. }
        | Error::CodecUnresolved(_)
        | Error::Locked(_)
        | Error::Io(_)
        | Error::Internal(_) => ErrorDisposition::Standing,
    }
}

/// Whether `error` belongs to the statement rather than one batch, so no
/// `ON ERROR` policy absorbs it: a cancellation, or the nested-evaluation
/// budget refusal ([`ErrorDisposition::Fatal`]).
pub(crate) fn is_statement_fatal(error: &Error) -> bool {
    classify(error) == ErrorDisposition::Fatal
}

/// Whether `error` fails the whole statement rather than judging one
/// candidate: what already ends a statement for every nested policy
/// ([`is_statement_fatal`]), plus the expression and processing budget
/// refusals. No later pass judges such an error differently, so it is
/// never deferred, never handed back to the walker, and never read as one
/// property map's shape (the far-node probe).
pub(crate) fn ends_the_statement(error: &Error) -> bool {
    matches!(
        classify(error),
        ErrorDisposition::Fatal | ErrorDisposition::Budget
    )
}

/// Whether `error` is one a predicate's evaluation raises over the values
/// one candidate binds — so a pass that re-evaluates the predicate on the
/// same inputs raises it again — rather than a failure of the statement,
/// the store, or the engine. Only such an error may defer to a later
/// pass (the completion policy) or go back to the per-row walker (the
/// rung ladder's decline).
pub(crate) fn predicate_error_defers(error: &Error) -> bool {
    classify(error) == ErrorDisposition::Value
}
