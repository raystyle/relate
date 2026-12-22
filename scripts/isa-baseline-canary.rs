//! A canary for `scripts/check-x86-baseline-exec.sh`: its one job is to
//! execute `POPCNT`, so the gate proves the CPU model it trusts actually
//! traps an above-baseline instruction instead of trusting the model name.
//!
//! The gate compiles it with a plain `rustc -O` (never part of the
//! workspace) and runs it under that model; it must end in SIGILL (exit 132)
//! or the gate reports itself blind.

/// `POPCNT`, kept in its own function so the instruction is emitted under
/// `target_feature` whatever the crate's own target features are, and never
/// inlined into a caller that lacks them.
#[target_feature(enable = "popcnt")]
#[inline(never)]
unsafe fn popcnt(x: u64) -> u32 {
    x.count_ones()
}

fn main() {
    // `black_box` keeps the count from constant-folding away the instruction.
    let v = std::hint::black_box(u64::MAX / 3);
    // SAFETY: this binary's contract is to execute POPCNT unconditionally; the
    // gate runs it under a model without the feature and requires the SIGILL.
    let n = unsafe { popcnt(v) };
    println!("{n}");
}
