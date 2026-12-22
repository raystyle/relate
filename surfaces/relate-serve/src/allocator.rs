//! The served process's allocator policy: large transient buffers go back to
//! the OS when they are freed.
//!
//! glibc's malloc raises its mmap threshold dynamically, up to 32 MiB, after
//! the first large frees. From then on the big buffers a query builds (result
//! batches, sort and expansion buffers) come from the heap and stay resident
//! after `free`: only the top of the heap is trimmed. Under concurrent clients
//! a served store then keeps memory it no longer uses (measured: 734 MB idle,
//! 1360 MB after eight clients, unchanged 180 s later; capping the arena
//! count did not help). Pinning the threshold at 128 KiB makes those buffers
//! `mmap` allocations that are unmapped on free.

use std::fmt;

/// Why the pin was not applied. The caller reports it; the process keeps
/// glibc's default policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MmapPinError {
    /// `MALLOC_MMAP_THRESHOLD_` is set to something that is not an integer.
    /// glibc ignores such a value, so neither the operator's setting nor the
    /// pin is in force.
    UnparseableEnv(String),
    /// glibc refused the setting.
    Refused,
}

impl fmt::Display for MmapPinError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnparseableEnv(value) => write!(
                f,
                "MALLOC_MMAP_THRESHOLD_={value:?} is not an integer; the mmap-threshold \
                 policy is not applied and large buffers may stay resident after load"
            ),
            Self::Refused => f.write_str(
                "glibc refused the mmap-threshold policy; large buffers may stay resident \
                 after load",
            ),
        }
    }
}

/// Pin glibc's mmap threshold at 128 KiB; call once, before the store opens.
/// A non-blank `MALLOC_MMAP_THRESHOLD_` is the operator's own setting: glibc
/// applied it at start-up, so it stands and nothing is pinned (judged by
/// glibc's own integer grammar). Targets other
/// than glibc have no such knob: nothing to do.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub fn pin_mmap_threshold() -> Result<(), MmapPinError> {
    /// Allocations at least this large are served by `mmap` and returned to
    /// the OS on free; smaller ones stay on the heap. `mallopt`'s own type.
    const THRESHOLD: libc::c_int = 128 * 1024;

    let operators_setting = std::env::var_os("MALLOC_MMAP_THRESHOLD_")
        .filter(|value| !value.to_string_lossy().trim().is_empty());
    if let Some(value) = operators_setting {
        return if glibc_reads_as_integer(&value) {
            Ok(())
        } else {
            Err(MmapPinError::UnparseableEnv(
                value.to_string_lossy().into_owned(),
            ))
        };
    }
    // SAFETY: `mallopt` only reads its two integer arguments and updates
    // glibc's global malloc parameters under glibc's own lock.
    let accepted = unsafe { libc::mallopt(libc::M_MMAP_THRESHOLD, THRESHOLD) };
    if accepted == 1 {
        Ok(())
    } else {
        Err(MmapPinError::Refused)
    }
}

/// Whether glibc's own parser reads the whole of `value` as an integer: its
/// malloc tunables take `strtoull`'s grammar with base 0 (decimal, `0x` hex,
/// leading `0` octal), so the answer comes from `strtoull` itself.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn glibc_reads_as_integer(value: &std::ffi::OsStr) -> bool {
    use std::os::unix::ffi::OsStrExt;

    let Ok(text) = std::ffi::CString::new(value.as_bytes()) else {
        return false;
    };
    let mut end: *mut libc::c_char = std::ptr::null_mut();
    // SAFETY: `text` is a NUL-terminated string that outlives the call, and
    // `end` is a valid out-pointer; `strtoull` writes only through it.
    unsafe { libc::strtoull(text.as_ptr(), &mut end, 0) };
    // `end` is left inside `text` (at its start when nothing was read): the
    // address arithmetic below never dereferences it.
    let consumed = (end as usize).wrapping_sub(text.as_ptr() as usize);
    consumed > 0 && consumed == text.as_bytes().len()
}

/// Not a glibc target: nothing to pin. See the glibc variant for the policy.
#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
pub fn pin_mmap_threshold() -> Result<(), MmapPinError> {
    Ok(())
}

#[cfg(all(test, target_os = "linux", target_env = "gnu"))]
mod tests {
    use super::*;
    use relate_test_support::EnvRestore;

    /// One test owns the variable: the process environment is shared across
    /// parallel tests, so the cases run in sequence under one guard.
    #[test]
    fn the_operators_threshold_variable_is_read_once_and_reported_when_unusable() {
        let _restore = EnvRestore::new("MALLOC_MMAP_THRESHOLD_");

        std::env::set_var("MALLOC_MMAP_THRESHOLD_", "not-a-number");
        assert_eq!(
            pin_mmap_threshold(),
            Err(MmapPinError::UnparseableEnv("not-a-number".to_owned()))
        );

        for readable in ["262144", "0x40000", "  262144"] {
            std::env::set_var("MALLOC_MMAP_THRESHOLD_", readable);
            assert_eq!(pin_mmap_threshold(), Ok(()), "{readable:?} stands");
        }
        std::env::set_var("MALLOC_MMAP_THRESHOLD_", "256k");
        assert_eq!(
            pin_mmap_threshold(),
            Err(MmapPinError::UnparseableEnv("256k".to_owned())),
            "glibc's parser stops at the suffix"
        );

        std::env::set_var("MALLOC_MMAP_THRESHOLD_", "  ");
        assert_eq!(pin_mmap_threshold(), Ok(()), "blank counts as omitted");

        let shown = MmapPinError::UnparseableEnv("x".to_owned()).to_string();
        assert!(shown.contains("MALLOC_MMAP_THRESHOLD_"), "{shown}");
    }
}
