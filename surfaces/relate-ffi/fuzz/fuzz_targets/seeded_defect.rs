//! The seeded defect: a crash the nightly lane's fuzzer must find within its
//! budget, proving the cargo-fuzz install, the nightly toolchain and the
//! time-boxed run can catch a crash at all. Behind the `seeded-defect`
//! feature of this detached, unpublished crate; no product code carries it.
//! The crash needs three specific leading bytes, a chain of branches that
//! coverage-guided fuzzing walks one byte at a time.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let [b'R', b'L', b'F', ..] = data {
        panic!("seeded defect reached: the fuzzer found the crash");
    }
});
