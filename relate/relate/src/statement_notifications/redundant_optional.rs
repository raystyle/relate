//! The redundant-`OPTIONAL` notifications (ADR-0363): the one home of the
//! family. `03N61` fires for `OPTIONAL CALL` over a void procedure and
//! `03N62` for `OPTIONAL CALL { … }` over a unit subquery — in both the
//! `OPTIONAL` adds nothing because the call yields the same single row
//! either way. Callers have already established that the clause is
//! `OPTIONAL`; each entry decides only whether the call projects columns.
//! A local procedure call reaches the subquery entry as the shell it was
//! rewritten into; its typed [`CallOrigin`] says it is a procedure call (and
//! whether the procedure is void), so it raises `03N61`, never `03N62`.

use relate_executor::{is_void_procedure, Procedure};
use relate_ir::{CallOrigin, ProcedureOutput, Query};
use relate_model::wire::{Notification, NotificationKind};
use relate_names::SmallName;

/// `OPTIONAL CALL <void procedure>` (`03N61`). Voidness is the shared
/// [`is_void_procedure`] predicate the `CALL` contract already reads, not a
/// second spelling of it.
pub(super) fn observe_call(
    notifications: &mut Vec<Notification>,
    registered: Option<&Procedure>,
    name: &SmallName,
) {
    if name.with_str(|text| is_void_procedure(registered, text)) {
        void_procedure_notification(notifications, name);
    }
}

/// The one `03N61` spelling: the registered-procedure entry and the
/// local-procedure shell entry both raise it from here.
fn void_procedure_notification(notifications: &mut Vec<Notification>, name: &SmallName) {
    notifications.push(Notification::new(
        NotificationKind::RedundantOptionalProcedure,
        format!("The use of `OPTIONAL` is redundant as `CALL {name}()` is a void procedure."),
    ));
}

/// `OPTIONAL CALL { … }` (`03N62`) whose body projects no columns, or the
/// shell of an `OPTIONAL CALL` of a void local procedure (`03N61`, named
/// by the origin the rewrite stamped — never inferred from the shell's
/// shape).
pub(super) fn observe_subquery(
    notifications: &mut Vec<Notification>,
    query: &Query,
    origin: &CallOrigin,
) {
    match origin {
        CallOrigin::Written => {
            if !query.projects_columns() {
                notifications.push(Notification::new(
                    NotificationKind::RedundantOptionalSubquery,
                    "The use of `OPTIONAL` is redundant as `CALL` is a unit subquery.",
                ));
            }
        }
        // A synthesized shell is never user-authored and never `OPTIONAL`:
        // the caller only reaches this entry for an `OPTIONAL` clause — the
        // parameter-import shell (ADR-0917) is the same fact.
        CallOrigin::BracedBlock
        | CallOrigin::Synthesized
        | CallOrigin::LocalCallableImport { .. } => {
            debug_assert!(false, "a synthesized call shell is never OPTIONAL");
        }
        CallOrigin::LocalProcedure {
            name,
            output: ProcedureOutput::Void,
        } => void_procedure_notification(notifications, name),
        CallOrigin::LocalProcedure {
            output: ProcedureOutput::Yields,
            ..
        } => {}
    }
}
