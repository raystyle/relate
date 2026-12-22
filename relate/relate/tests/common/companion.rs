//! The binary companion's test switch (ADR-0424). The engine switch is
//! process-wide and the integration binary runs its tests in parallel, so the
//! one allow-list below names every label a companion test indexes and is set
//! once; a test enables the companion for its own label by being listed here.

use std::sync::Once;

/// The labels whose vector indexes may be served by the companion.
pub const LABELS: &[&str] = &[
    "CompanionWalkDoc",
    "CompanionRecallDoc",
    "CompanionRecallDefaultDoc",
    "CompanionClusterDoc",
    "CompanionPendingDoc",
    "CompanionRedimDoc",
    "PathCompanionDoc",
    "PathCompanionPerturbDoc",
    "PathCompanionShapeDoc",
    "FfCompClusterDoc",
    "FfCompUniformDoc",
    "FfCompPerturbDoc",
    "FfCompProfileDoc",
    "FfCompDeclineDoc",
    "FfCompRecallClusterDoc",
    "FfCompRecallUniformDoc",
    "FfCompMeasureDoc",
    "CombObsCompDoc",
];

/// Enable the companion for [`LABELS`] (idempotent).
pub fn enable() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| relate_executor::set_vector_companion_labels_for_tests(LABELS));
}
