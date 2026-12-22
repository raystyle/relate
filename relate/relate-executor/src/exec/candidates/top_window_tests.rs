//! The bounded top-k window's full-sort oracle, beside the collector it
//! checks (`exec::candidates::TopWindow`, ADR-0256).

use relate_test_support::rng::Rng;

use super::{ranked_better_cmp, TopWindow};

/// Brute-force reference for the CIP-225 window: full sort by
/// `ranked_better_cmp`, drop `offset`, keep `limit` — the collector's own
/// algebra spelled once.
fn reference_window(rows: &[(i64, f64)], offset: usize, limit: usize) -> Vec<(i64, f64)> {
    let mut sorted = rows.to_vec();
    sorted.sort_by(|(left_id, left_score), (right_id, right_score)| {
        ranked_better_cmp(*right_score, *right_id, *left_score, *left_id)
    });
    sorted.into_iter().skip(offset).take(limit).collect()
}

/// ADR-0256: the bounded `TopWindow` collector produces exactly the rows
/// the full-collect `reference_window` oracle produces — score descending,
/// element id ascending on ties — across window sizes, offsets, ties, and
/// NaN-carrying windows.
///
/// `ranked_better_cmp` orders scores with `f64::total_cmp`, a total order in
/// which a NaN sorts above every finite score; a mixed finite/NaN corpus is
/// therefore well-ordered, so the oracle covers it alongside the all-finite
/// and all-NaN corpora.
#[test]
fn top_window_matches_full_sort_reference() {
    // One window-sweep spelling for every corpus below: push all rows, then
    // assert the bounded collector equals the full-sort oracle across the
    // six window shapes. NaN != NaN under `==`, so the assertion compares
    // score bit patterns — identical to `==` for the finite corpora.
    let sweep = |rows: &[(i64, f64)], label: &str| {
        let as_bits = |window: Vec<(i64, f64)>| -> Vec<(i64, u64)> {
            window
                .into_iter()
                .map(|(id, score)| (id, score.to_bits()))
                .collect()
        };
        for &(offset, limit) in &[(0usize, 10usize), (0, 1), (5, 7), (3, 0), (0, 500), (17, 3)] {
            let mut top = TopWindow::new(offset, limit);
            for &(id, score) in rows {
                top.push(score, id);
            }
            assert_eq!(
                as_bits(top.into_sorted_rows()),
                as_bits(reference_window(rows, offset, limit)),
                "{label} n={} offset={offset} limit={limit}",
                rows.len()
            );
        }
    };
    let mut rng = Rng(0x5eed_cafe_f00d_bee5);
    for trial in 0..50 {
        let n = 1 + rng.below(200) as usize;
        // Repeated scores force the element-id tiebreak. NaN is reachable in
        // a real scan: a nonzero query whose coordinate squares underflow
        // (e.g. `[1e-320, 0.0]`) hoists a zero norm and the cosine divides
        // by it to NaN — the all-zero guard up front does not cover it.
        let rows: Vec<(i64, f64)> = (0..n as i64)
            .map(|id| {
                let score = match rng.below(10) {
                    1 => 0.5,
                    2 => 1.0,
                    _ => rng.below(1000) as f64 / 997.0,
                };
                (id, score)
            })
            .collect();
        sweep(&rows, &format!("trial={trial}"));
        // The all-NaN corpus: the total order's NaN band, where the element
        // id is the whole tiebreak.
        let nan_rows: Vec<(i64, f64)> = (0..n as i64).map(|id| (id, f64::NAN)).collect();
        sweep(&nan_rows, "all-NaN");
        // The mixed corpus: finite and NaN rows interleaved, which
        // `total_cmp` orders consistently (every NaN above every finite).
        let mixed: Vec<(i64, f64)> = rows
            .iter()
            .enumerate()
            .map(|(rank, &(id, score))| {
                let score = if rank % 3 == 0 { f64::NAN } else { score };
                (id, score)
            })
            .collect();
        sweep(&mixed, "mixed-NaN");
    }
}
