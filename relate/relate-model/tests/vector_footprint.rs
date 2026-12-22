//! The live-heap shape of a stored vector (ADR-0736): a FLOAT16 / BFLOAT16
//! property holds two bytes per coordinate, half a FLOAT32 one — measured
//! with a counting allocator, not computed from a width table, so a
//! representation that quietly kept a four-byte copy fails here.
//!
//! One test per binary: the allocator counts the whole process.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use relate_model::{Coord, VectorCoordKind, VectorCoords};

struct Counting;
static LIVE: AtomicUsize = AtomicUsize::new(0);

// SAFETY: every method forwards to `System` unchanged and only tallies sizes.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: forwarded unchanged under this method's own `GlobalAlloc` contract.
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            LIVE.fetch_add(layout.size(), Relaxed);
        }
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Relaxed);
        // SAFETY: forwarded unchanged under this method's own `GlobalAlloc` contract.
        unsafe { System.dealloc(p, layout) }
    }
    unsafe fn realloc(&self, p: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: forwarded unchanged under this method's own `GlobalAlloc` contract.
        let q = unsafe { System.realloc(p, layout, new_size) };
        if !q.is_null() {
            if new_size >= layout.size() {
                LIVE.fetch_add(new_size - layout.size(), Relaxed);
            } else {
                LIVE.fetch_sub(layout.size() - new_size, Relaxed);
            }
        }
        q
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

const VECTORS: usize = 10_000;
const DIM: usize = 384;

/// The live bytes of `VECTORS` held vectors of `kind`, coordinates that every
/// half-width kind holds exactly (multiples of 1/16 in a small range).
fn live_bytes(kind: VectorCoordKind) -> usize {
    let before = LIVE.load(Relaxed);
    let held: Vec<VectorCoords> = (0..VECTORS)
        .map(|i| {
            let tokens = (0..DIM).map(|d| Coord::F(((i + d) % 32) as f64 / 16.0 - 1.0));
            VectorCoords::from_coords(kind, tokens).expect("exact in every float kind")
        })
        .collect();
    let live = LIVE.load(Relaxed) - before;
    assert_eq!(held.len(), VECTORS);
    live
}

#[test]
fn half_width_kinds_hold_two_bytes_per_coordinate_live() {
    let f16 = live_bytes(VectorCoordKind::Float16);
    let bf16 = live_bytes(VectorCoordKind::BFloat16);
    let f32 = live_bytes(VectorCoordKind::Float32);
    let coords = VECTORS * DIM;
    let per_coord = |bytes: usize| bytes as f64 / coords as f64;

    // The Arc header, the slice and the held `Vec` slot add a fixed few tens
    // of bytes per vector: under 1.1x the coordinate bytes at 384 dims.
    for (name, bytes, width) in [
        ("FLOAT16", f16, 2.0),
        ("BFLOAT16", bf16, 2.0),
        ("FLOAT32", f32, 4.0),
    ] {
        let b = per_coord(bytes);
        assert!(
            (width..width * 1.1).contains(&b),
            "{name} holds {b:.3} B/coord live, expected ~{width}"
        );
    }
    // And the point of the family: half the footprint of FLOAT32.
    let ratio = f32 as f64 / f16 as f64;
    assert!(
        (1.85..2.0).contains(&ratio),
        "FLOAT32/FLOAT16 live ratio {ratio:.3}"
    );
}
