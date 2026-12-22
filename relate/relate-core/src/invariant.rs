//! Internal invariant checks that a test build can switch off (ADR-0983).
//!
//! Internal and unsupported: nothing here is part of the public API, and
//! the use rules, the two cfgs and how to add a site are documented only in
//! `docs/testing/invariant-checks.md`. This file reads no other crate and
//! stays dependency-free: the xtask compiles it directly with `rustc` in
//! its tests.

/// Whether invariant checks are compiled in. The one place the
/// `relate_unchecked_invariants` cfg is read, so no build is mixed.
pub const CHECKS: bool = !cfg!(relate_unchecked_invariants);

#[cfg(all(
    relate_unchecked_invariants,
    not(relate_unchecked_invariants_acknowledged)
))]
compile_error!(
    "`relate_unchecked_invariants` switches internal invariant checks off: it is unsupported and \
     test-only (ADR-0983, docs/testing/invariant-checks.md). Set \
     `relate_unchecked_invariants_acknowledged` as well only in the research test lane"
);

/// Type-checks a condition without running it. The closure is never
/// called; taking it as `Fn() -> bool` makes a condition that needs `&mut`
/// capture or consumes a value a compile error, in both modes.
#[doc(hidden)]
#[inline(always)]
pub fn pure<F: Fn() -> bool>(_condition: F) {}

/// The release witness (ADR-0983): a fixed 32-byte marker present in an
/// artifact if and only if the switch cfg was on when it was built. The
/// bytes are the one spelling `cargo xtask check-invariants --artifact` and
/// `check-package` search for; the xtask holds the same constant and a
/// test compiles this file and scans the result for it.
#[cfg(relate_unchecked_invariants)]
#[used]
static WITNESS: [u8; 32] = *b"RELATE-UNCHECKED-INVARIANTS-v1\0\0";

/// The off branch of every switched site. Empty in a default build; under
/// the switch it reads the marker through `black_box`, which `#[used]`
/// alone does not guarantee: the linker would drop an unreferenced static
/// from a binary.
#[doc(hidden)]
#[inline(always)]
pub fn witness() {
    #[cfg(relate_unchecked_invariants)]
    {
        core::hint::black_box(&WITNESS);
    }
}

/// `assert!` that a test build can switch off. A message is mandatory.
#[doc(hidden)]
#[macro_export]
macro_rules! invariant {
    ($cond:expr, $($message:tt)+) => {{
        $crate::invariant::pure(|| $cond);
        if $crate::invariant::CHECKS {
            ::core::assert!($cond, $($message)+)
        } else {
            $crate::invariant::witness()
        }
    }};
}

/// `assert_eq!` that a test build can switch off. A message is mandatory.
#[doc(hidden)]
#[macro_export]
macro_rules! invariant_eq {
    ($left:expr, $right:expr, $($message:tt)+) => {{
        $crate::invariant::pure(|| &$left == &$right);
        if $crate::invariant::CHECKS {
            ::core::assert_eq!($left, $right, $($message)+)
        } else {
            $crate::invariant::witness()
        }
    }};
}

/// `debug_assert!` that a test build can switch off. A message is
/// mandatory; a debug-only site never enters a release build.
#[doc(hidden)]
#[macro_export]
macro_rules! debug_invariant {
    ($cond:expr, $($message:tt)+) => {{
        $crate::invariant::pure(|| $cond);
        if $crate::invariant::CHECKS {
            ::core::debug_assert!($cond, $($message)+)
        } else {
            $crate::invariant::witness()
        }
    }};
}

/// `debug_assert_eq!` that a test build can switch off. A message is
/// mandatory; a debug-only site never enters a release build.
#[doc(hidden)]
#[macro_export]
macro_rules! debug_invariant_eq {
    ($left:expr, $right:expr, $($message:tt)+) => {{
        $crate::invariant::pure(|| &$left == &$right);
        if $crate::invariant::CHECKS {
            ::core::debug_assert_eq!($left, $right, $($message)+)
        } else {
            $crate::invariant::witness()
        }
    }};
}

#[cfg(all(test, not(relate_unchecked_invariants)))]
#[path = "invariant_tests.rs"]
mod tests;
