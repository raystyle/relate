//! The filter-first deny-list test hook, scoped (REL8-3639). The engine
//! list is process-wide and the setter replaces it, so the guard below is
//! the one way a test touches it.

use relate_executor::set_vector_filter_first_denied_labels_for_tests;

/// The process-wide deny-list is one shared list that the setter replaces,
/// so two tests setting it at once clear each other's denial mid-run. One
/// per-binary lock, held for the guard's lifetime, serializes every denied
/// section; the drop restores the default (empty) list, also on a panic.
static DENY_LIST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// A scoped, exclusive denial of filter-first for `label`s: the score-first
/// arm is forced while the guard lives, and no other denied section runs
/// concurrently. Every test that touches the hook goes through it.
/// Any per-label counter read that is a post-condition of the denied run
/// (an oracle's `take_*` assertion) must happen before the guard drops, so
/// it is checked inside the exclusive window.
pub struct DeniedLabels {
    _exclusive: std::sync::MutexGuard<'static, ()>,
}

impl DeniedLabels {
    pub fn new(labels: &[&str]) -> Self {
        // A poisoned lock only means a denied section panicked; its guard's
        // drop already restored the list, so the lock itself is still sound.
        let exclusive = DENY_LIST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        set_vector_filter_first_denied_labels_for_tests(labels);
        Self {
            _exclusive: exclusive,
        }
    }
}

impl Drop for DeniedLabels {
    fn drop(&mut self) {
        set_vector_filter_first_denied_labels_for_tests(&[]);
    }
}
