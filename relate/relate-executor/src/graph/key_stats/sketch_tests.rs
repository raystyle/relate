//! The distinct sketch under hashes the tests choose. Production hashes
//! under a random per-process seed, so a figure read through it is only
//! bounded; here the hash is injected ([`super::sketch::IdentityHash`]) and
//! seeded by the test, so every estimate below is exactly reproducible and
//! the error bound is checked over many fixed seeds.

use std::hash::{BuildHasher, Hasher};

use relate_core::Value;
use relate_names::PropKeyId;

use super::build::LabelScan;
use super::heavy_count_with;
use super::sketch::{identity_hash_with, Hll};

/// The relative error every estimate stays within: 4.5 standard errors of a
/// 1024-register sketch (ADR-0696: about 3% error, 1.04 / sqrt(1024) = 3.25%).
pub(super) const RELATIVE_BOUND: f64 = 0.15;

/// The estimate of a fresh sketch fed `hashes`.
pub(super) fn estimate(hashes: impl IntoIterator<Item = u64>) -> u64 {
    let mut hll = Hll::new();
    for hash in hashes {
        hll.insert(hash);
    }
    hll.estimate()
}

/// Assert `est` is within `bound` (relative) of the true count `n`.
pub(super) fn assert_within(est: u64, n: u64, bound: f64, context: &str) {
    let err = (est as f64 - n as f64).abs() / n as f64;
    assert!(err < bound, "{context}: n={n} estimate={est} err={err}");
}

/// A fixed bijective mixer (splitmix64 finalizer), so a sketch is fed the
/// same hashes in every process: the one mixer of these tests.
pub(super) fn fixed_hash(i: u64) -> u64 {
    let mut z = i.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// A keyed hasher whose output is specified here, not by the toolchain:
/// FNV-1a over the written bytes, started from `seed`, finished with the
/// splitmix64 mixer (so the sketch's top bits are well spread).
#[derive(Clone, Copy)]
struct FixedState(u64);

struct FixedHasher(u64);

impl BuildHasher for FixedState {
    type Hasher = FixedHasher;

    fn build_hasher(&self) -> FixedHasher {
        FixedHasher(0xcbf2_9ce4_8422_2325 ^ self.0)
    }
}

impl Hasher for FixedHasher {
    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.0 = (self.0 ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
        }
    }

    fn finish(&self) -> u64 {
        fixed_hash(self.0)
    }
}

/// The index identity hash of `value` under `seed`.
fn hash_under(seed: u64, value: &Value) -> Option<u64> {
    identity_hash_with(&FixedState(seed), value)
}

/// The hash the scan tests inject: seed zero.
fn seed_zero(value: &Value) -> Option<u64> {
    hash_under(0, value)
}

/// 200 distinct integers and four strings, each string a quarter of the
/// rows, through a whole label scan under seed zero: the published
/// `distinct` figures are exact for that seed.
#[test]
fn a_label_scan_under_seed_zero_publishes_exact_distinct_figures() {
    let mut scan = LabelScan::with_hash(8, seed_zero);
    for i in 0..200i64 {
        scan.observe(PropKeyId::from_raw(1), &Value::Int(i));
        scan.observe(
            PropKeyId::from_raw(2),
            &Value::String(format!("C{}", i % 4).into()),
        );
    }
    let finished = scan.finish();
    let distinct = |raw: u32| {
        finished
            .iter()
            .find(|(key, _, _)| key.raw() == raw)
            .map(|(_, _, stats)| stats.distinct)
            .expect("the key is published")
    };
    assert_eq!(distinct(1), 200, "200 unique integers, estimated as 200");
    assert_eq!(distinct(2), 4, "four strings, estimated as 4");
}

/// The documented bound over 256 fixed seeds: 200 and 2,000 distinct
/// values stay within [`RELATIVE_BOUND`], and four values read between one
/// (a register is set) and four (linear counting over at most four of 1,024
/// registers), whatever the seed.
#[test]
fn the_estimate_stays_within_the_bound_for_every_seed() {
    for seed in 0..256u64 {
        for n in [200u64, 2_000] {
            let est = estimate((0..n).map(|i| hash_under(seed, &Value::Int(i as i64)).unwrap()));
            assert_within(est, n, RELATIVE_BOUND, &format!("seed={seed}"));
        }
        let few = estimate(
            (0..4).map(|i| hash_under(seed, &Value::String(format!("C{i}").into())).unwrap()),
        );
        assert!((1..=4).contains(&few), "seed={seed}");
    }
}

/// Build and lookup agree: a heavy value the scan published is found by the
/// lookup under the scan's own hash, and an absent value is not.
#[test]
fn the_heavy_lookup_under_the_scans_hash_finds_what_the_scan_published() {
    let mut scan = LabelScan::with_hash(8, seed_zero);
    for i in 0..100i64 {
        scan.observe(PropKeyId::from_raw(1), &Value::Int(i % 2));
    }
    let (_, _, stats) = scan.finish().remove(0);
    assert_eq!(
        heavy_count_with(&stats, &Value::Int(0), seed_zero),
        Some(50)
    );
    assert_eq!(heavy_count_with(&stats, &Value::Int(7), seed_zero), None);
}
