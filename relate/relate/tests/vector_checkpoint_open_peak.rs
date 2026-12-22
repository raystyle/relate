//! Counting-allocator disk-size and open-peak measurement & gate for
//! promoted Parquet vector columns (REL8-2655).
//!
//! One test binary: the global counting allocator measures the whole process.
#![cfg(feature = "parquet")]

use std::path::Path;
use std::time::Instant;

use relate::test_opts::writable;
use relate::{Database, OpenOptions, Value};
use relate_model::{VectorCoordKind, VectorCoords};
use relate_test_support::counting_alloc::{self, Counting};
use relate_test_support::{uri, walk_tree};

#[global_allocator]
static ALLOC: Counting = Counting;

fn parquet_bytes(dir: &Path) -> u64 {
    let mut sum = 0u64;
    walk_tree(dir, |path, _| {
        if path.extension().and_then(|e| e.to_str()) == Some("parquet") {
            sum += std::fs::metadata(path).unwrap().len();
        }
    });
    sum
}

#[derive(Clone, Copy, Debug)]
enum BenchKind {
    Float32,
    Float16,
}

/// Pseudo-random float coordinates that are incompressible (high-entropy
/// mantissa) for FLOAT32 and exact binary16 values for FLOAT16, matching
/// real embedding entropy.
fn build_vectors(count: usize, dim: usize, kind: BenchKind) -> Vec<Value> {
    let mut rng = relate_test_support::rng::Rng(0x9e37_79b9_7f4a_7c15);
    (0..count)
        .map(|_| match kind {
            BenchKind::Float32 => {
                let xs: Vec<f32> = (0..dim).map(|_| (rng.unit() * 2.0 - 1.0) as f32).collect();
                Value::vector(VectorCoordKind::Float32, VectorCoords::from_f32(xs))
            }
            BenchKind::Float16 => {
                let bits: Vec<u16> = (0..dim)
                    .map(|_| {
                        let r = rng.next_u64() as u32;
                        let sign = ((r >> 31) as u16) << 15;
                        let exp = (10 + ((r >> 20) % 6) as u16) << 10;
                        let man = (r as u16) & 0x03ff;
                        sign | exp | man
                    })
                    .collect();
                Value::vector(VectorCoordKind::Float16, VectorCoords::from_f16_bits(bits))
            }
        })
        .collect()
}

struct Metrics {
    parquet_bytes: u64,
    bytes_per_coord: f64,
    checkpoint_ms: f64,
    open_ms: f64,
    open_peak_heap_bytes: usize,
    open_live_heap_bytes: usize,
    open_transient_bytes: u64,
}

const MIB: f64 = 1024.0 * 1024.0;

impl Metrics {
    fn report(&self, label: &str) -> String {
        format!(
            "{label}: disk={:.2} MB ({:.3} B/coord), \
             ckpt={:.1} ms, open={:.1} ms, open_peak={:.2} MiB, open_live={:.2} MiB, transient={:.2} MiB",
            self.parquet_bytes as f64 / 1e6,
            self.bytes_per_coord,
            self.checkpoint_ms,
            self.open_ms,
            self.open_peak_heap_bytes as f64 / MIB,
            self.open_live_heap_bytes as f64 / MIB,
            self.open_transient_bytes as f64 / MIB,
        )
    }
}

static MEASURE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn measure(count: usize, dim: usize, kind: BenchKind, load_threads: usize) -> Metrics {
    let _guard = MEASURE_LOCK.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store");
    let vecs = build_vectors(count, dim, kind);
    let checkpoint_ms;
    {
        let db = Database::open_with(uri(&path), writable()).unwrap();
        let mut conn = db.connect().unwrap();
        for chunk in vecs.chunks(2_000) {
            let mut params = std::collections::BTreeMap::new();
            params.insert(
                "vs".to_string(),
                Value::List(std::sync::Arc::new(chunk.to_vec())),
            );
            conn.query_with_params("UNWIND $vs AS v CREATE (:Doc {emb: v})", params)
                .unwrap();
        }
        let t0 = Instant::now();
        db.checkpoint().unwrap();
        checkpoint_ms = t0.elapsed().as_secs_f64() * 1000.0;
    }
    drop(vecs);

    let disk = parquet_bytes(&path);
    let coords = (count * dim) as f64;
    let bytes_per_coord = disk as f64 / coords;

    let before = counting_alloc::live();
    counting_alloc::reset_peak();
    let t0 = Instant::now();
    let db = Database::open_with(
        uri(&path),
        OpenOptions {
            load_threads: Some(load_threads),
            ..writable()
        },
    )
    .unwrap();
    let open_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let peak = (counting_alloc::peak_live() - before).max(0) as usize;
    let live = (counting_alloc::live() - before).max(0) as usize;
    let transient = db.open_peak_transient_bytes();

    // Sanity check count survived.
    let rows = db
        .connect()
        .unwrap()
        .query("MATCH (n:Doc) RETURN count(n)")
        .unwrap()
        .rows;
    assert_eq!(rows[0][0], Value::Int(count as i64));

    Metrics {
        parquet_bytes: disk,
        bytes_per_coord,
        checkpoint_ms,
        open_ms,
        open_peak_heap_bytes: peak,
        open_live_heap_bytes: live,
        open_transient_bytes: transient,
    }
}

#[test]
fn vector_checkpoint_size_and_open_peak() {
    for (name, kind, width, max_open_peak_mib) in [
        ("FLOAT32", BenchKind::Float32, 4.0, 40.9),
        ("FLOAT16", BenchKind::Float16, 2.0, 25.0),
    ] {
        let m = measure(10_000, 384, kind, 1);
        let peak_mib = m.open_peak_heap_bytes as f64 / MIB;
        eprintln!("{}", m.report(&format!("{name} 10k x 384")));
        // Promoted FixedSizeList column stays within 5% of the packed
        // coordinate width (4 B for f32, 2 B for f16).
        assert!(
            m.bytes_per_coord <= width * 1.05,
            "{name}: {:.3} B/coord exceeds 1.05 * {width}",
            m.bytes_per_coord
        );
        // Counting-allocator open peak stays below half the pre-promotion
        // 81.8 MiB Parquet open peak (and proportional for f16).
        assert!(
            peak_mib <= max_open_peak_mib,
            "{name}: open peak {peak_mib:.2} MiB exceeds {max_open_peak_mib} MiB"
        );
    }
}

#[test]
#[ignore]
fn measure_100k_x_1024_float32() {
    let m = measure(100_000, 1024, BenchKind::Float32, 4);
    eprintln!("{}", m.report("FLOAT32 100k x 1024"));
}
