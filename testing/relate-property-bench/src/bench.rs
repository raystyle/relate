//! The measurements: allocator-adjusted bytes per node, owned point-read
//! latency by node width, and the 1024-node gather-and-compare.

use std::hint::black_box;
use std::time::Instant;

use relate::Value;
use relate_test_support::counting_alloc;

use crate::codec::Codec;

/// The morsel size ADR-0909's batch read is measured over.
const MORSEL: usize = 1024;
/// Point reads timed per width bucket, and passes taken (the median wins).
const READS: usize = 2_000;
const PASSES: usize = 5;

type Bucket = fn(usize) -> bool;

/// The width buckets ADR-0909 names, as `(label, predicate)`.
pub const BUCKETS: [(&str, Bucket); 3] =
    [("0-2", |n| n <= 2), ("9", |n| n == 9), ("50+", |n| n >= 50)];

pub struct Measured {
    /// Live heap bytes of the encoded sample (every allocation the layout
    /// makes, as the counting allocator saw it) plus the record handles,
    /// per node.
    pub allocator_bytes_per_node: f64,
    /// Median ns per owned point read, per bucket; `None` when the sample
    /// holds no node of that width.
    pub point_read_ns: Vec<(&'static str, Option<f64>)>,
    /// Median ns per 1024-node morsel to gather one integer key and count
    /// values above its mean; `None` when no integer key is present.
    pub gather_compare_ns: Option<f64>,
}

pub fn measure<C: Codec>(sample: &[Vec<(u32, Value)>]) -> Measured {
    let mut recs: Vec<C::Rec> = Vec::with_capacity(sample.len());
    let base = counting_alloc::live();
    recs.extend(sample.iter().map(|p| C::encode(p)));
    let delta = counting_alloc::live() - base;
    let handles = (sample.len() * std::mem::size_of::<C::Rec>()) as f64;
    let allocator_bytes_per_node = (delta as f64 + handles) / sample.len().max(1) as f64;

    let point_read_ns = BUCKETS
        .iter()
        .map(|(label, in_bucket)| (*label, point_read::<C>(sample, &recs, *in_bucket)))
        .collect();
    Measured {
        allocator_bytes_per_node,
        point_read_ns,
        gather_compare_ns: gather_compare::<C>(sample, &recs),
    }
}

/// The median over [`PASSES`] of `pass()`'s elapsed ns divided by `units`.
fn median_ns(units: usize, mut pass: impl FnMut()) -> f64 {
    let mut runs: Vec<f64> = (0..PASSES)
        .map(|_| {
            let t = Instant::now();
            pass();
            t.elapsed().as_nanos() as f64 / units as f64
        })
        .collect();
    runs.sort_by(f64::total_cmp);
    runs[PASSES / 2]
}

/// Reads one key per node: a present key (varying by node) when it has
/// any, else key 0, which the empty node answers with a miss.
fn point_read<C: Codec>(
    sample: &[Vec<(u32, Value)>],
    recs: &[C::Rec],
    in_bucket: Bucket,
) -> Option<f64> {
    let picks: Vec<(usize, u32)> = sample
        .iter()
        .enumerate()
        .filter(|(_, p)| in_bucket(p.len()))
        .take(READS)
        .map(|(i, p)| (i, if p.is_empty() { 0 } else { p[i % p.len()].0 }))
        .collect();
    if picks.is_empty() {
        return None;
    }
    Some(median_ns(picks.len(), || {
        for (i, key) in &picks {
            black_box(C::get(&recs[*i], black_box(*key)));
        }
    }))
}

/// Branch-free per row: the validity and the comparison fold into one add.
fn gather_compare<C: Codec>(sample: &[Vec<(u32, Value)>], recs: &[C::Rec]) -> Option<f64> {
    let key = most_common_int_key(sample)?;
    let morsel: Vec<&C::Rec> = recs.iter().take(MORSEL).collect();
    let threshold = {
        let ints: Vec<i64> = morsel.iter().filter_map(|r| C::get_int(r, key)).collect();
        ints.iter().sum::<i64>() / ints.len().max(1) as i64
    };
    Some(median_ns(1, || {
        let mut hits = 0usize;
        for rec in &morsel {
            let v = C::get_int(rec, key);
            hits += usize::from(v.is_some_and(|v| v > threshold));
        }
        black_box(hits);
    }))
}

fn most_common_int_key(sample: &[Vec<(u32, Value)>]) -> Option<u32> {
    let mut counts = std::collections::HashMap::new();
    for (k, v) in sample.iter().flatten() {
        if matches!(v, Value::Int(_)) {
            *counts.entry(*k).or_insert(0usize) += 1;
        }
    }
    counts
        .into_iter()
        .max_by_key(|(k, n)| (*n, std::cmp::Reverse(*k)))
        .map(|(k, _)| k)
}
