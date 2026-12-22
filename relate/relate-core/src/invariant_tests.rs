//! Default-mode behaviour of the invariant macros: each is exactly the
//! assertion it replaces, with the same message and the caller's location.

use std::cell::Cell;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex};

/// Runs `f`, returning the panic message and the `file:line` it reported.
fn panic_of(f: impl FnOnce()) -> (String, String) {
    static HOOK: Mutex<()> = Mutex::new(());
    let _serial = HOOK.lock().unwrap_or_else(|e| e.into_inner());
    let seen = Arc::new(Mutex::new(None));
    let slot = Arc::clone(&seen);
    let previous = std::panic::take_hook();
    let this_thread = std::thread::current().id();
    std::panic::set_hook(Box::new(move |info| {
        if std::thread::current().id() != this_thread {
            return;
        }
        let at = info.location().expect("panics carry a location");
        let message = info
            .payload()
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| info.payload().downcast_ref::<&str>().map(|s| s.to_string()))
            .expect("string panic payload");
        *slot.lock().unwrap() = Some((message, format!("{}:{}", at.file(), at.line())));
    }));
    let outcome = catch_unwind(AssertUnwindSafe(f));
    std::panic::set_hook(previous);
    assert!(outcome.is_err(), "the check was expected to panic");
    let taken = seen.lock().unwrap().take();
    taken.expect("the panic hook ran")
}

#[test]
fn a_failing_invariant_panics_like_assert_at_the_callers_line() {
    let i = 7;
    let (message, at) = panic_of(|| invariant!(i < 3, "slot {i} outside 0..3"));
    let line = line!() - 1;
    let (expected, _) = panic_of(|| assert!(i < 3, "slot {i} outside 0..3"));
    assert_eq!(message, expected);
    assert_eq!(message, "slot 7 outside 0..3");
    assert_eq!(at, format!("{}:{line}", file!()));
}

#[test]
fn invariant_eq_reports_assert_eq_left_and_right() {
    let (message, at) = panic_of(|| invariant_eq!(1 + 1, 3, "sum of {}", "ones"));
    let line = line!() - 1;
    let (expected, _) = panic_of(|| assert_eq!(1 + 1, 3, "sum of {}", "ones"));
    assert_eq!(message, expected);
    assert!(message.contains("left: 2") && message.contains("sum of ones"));
    assert_eq!(at, format!("{}:{line}", file!()));
}

#[test]
fn debug_forms_panic_in_a_test_build_like_the_debug_assertions() {
    const { assert!(cfg!(debug_assertions), "tests keep debug assertions") };
    let (message, _) = panic_of(|| debug_invariant!(false, "debug site"));
    assert_eq!(message, "debug site");
    let (message, _) = panic_of(|| debug_invariant_eq!(1, 2, "debug eq"));
    assert!(message.contains("debug eq") && message.contains("left: 1"));
}

fn tick(runs: &Cell<u32>) -> u32 {
    runs.set(runs.get() + 1);
    5
}

#[test]
fn a_passing_condition_is_evaluated_exactly_once() {
    let runs = Cell::new(0);
    invariant!(tick(&runs) == 5, "never fires");
    assert_eq!(runs.get(), 1);
    invariant_eq!(tick(&runs), 5, "never fires");
    assert_eq!(runs.get(), 2);
    debug_invariant!(tick(&runs) == 5, "never fires");
    assert_eq!(runs.get(), 3);
}

#[test]
fn checks_are_on_in_a_default_build() {
    const { assert!(crate::invariant::CHECKS) };
}
