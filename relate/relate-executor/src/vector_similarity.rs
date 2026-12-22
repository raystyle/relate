//! CIP-121/CIP-214 vector similarity, matching Neo4j float32 rounding.
//! The stored vector-index option schema (the metric narrowing, the key
//! table, the one parse) lives in [`crate::vector_config`]; this module
//! owns the scoring kernels and the one candidate-coordinate reader
//! ([`CandidateCoords`], ADR-0706) every ranked scan scores through.

use relate_core::{Error, ErrorKind, Result, Value};
use relate_model::{bf16_bits_to_f32, f16_bits_to_f32, VectorCoordKind, VectorCoords};

use crate::vector_config::StorableMetric;

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
mod scan;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
mod widen;

fn round_f32(x: f64) -> f64 {
    x as f32 as f64
}
/// Eight independent dot-product accumulators. The split into lanes is the
/// only reordering versus a single-accumulator loop; it breaks the
/// serial dependency chain so the compiler can vectorize the loop. The
/// `round_f32` results are contract-identical to the sequential loop
/// (see the equivalence tests below, ADR-0256).
fn dot_unrolled(a: &[f64], b: &[f64]) -> f64 {
    let mut lanes = [0.0f64; 8];
    let mut i = 0;
    while i + 8 <= a.len() {
        lanes[0] += a[i] * b[i];
        lanes[1] += a[i + 1] * b[i + 1];
        lanes[2] += a[i + 2] * b[i + 2];
        lanes[3] += a[i + 3] * b[i + 3];
        lanes[4] += a[i + 4] * b[i + 4];
        lanes[5] += a[i + 5] * b[i + 5];
        lanes[6] += a[i + 6] * b[i + 6];
        lanes[7] += a[i + 7] * b[i + 7];
        i += 8;
    }
    let mut dot = lanes.iter().sum();
    while i < a.len() {
        dot += a[i] * b[i];
        i += 1;
    }
    dot
}

/// The scan score for the stored metric — the `Value`-coordinate entry
/// point of [`similarity`], the one kernel below both scan paths.
pub(crate) fn similarity_values(
    metric: StorableMetric,
    query: &PreparedQuery<'_>,
    candidate: &[Value],
) -> Option<f64> {
    similarity(metric, query, candidate.len(), |i| {
        value_coord(&candidate[i])
    })
}

/// One candidate coordinate source both the reader and the packed scorers
/// share: its dimension and its two raw metric kernels (the cosine,
/// pre-rounding, and the squared euclidean distance) over the query. The
/// dimension rides the same value as the kernels, so the length guard can
/// never validate a length the lane loop does not also zip. `None` keeps each
/// source's own skip (an all-zero candidate for cosine, a non-finite reader
/// coordinate for either).
trait PackedLanes {
    fn len(&self) -> usize;
    fn cosine_raw(&self, query: &PreparedQuery<'_>) -> Option<f64>;
    fn euclidean_raw(&self, query: &PreparedQuery<'_>) -> Option<f64>;
}

/// A packed coordinate row scored through the family's fused per-element
/// widen — the scalar kernel.
struct FusedRow<'a, T: Copy, W: Fn(T) -> f32> {
    row: &'a [T],
    widen: W,
}

impl<T: Copy, W: Fn(T) -> f32> PackedLanes for FusedRow<'_, T, W> {
    fn len(&self) -> usize {
        self.row.len()
    }

    fn cosine_raw(&self, query: &PreparedQuery<'_>) -> Option<f64> {
        let (dot, norm_sq) = cosine_lanes_packed(query.coords, self.row, &self.widen);
        // A squared `f32`-exact coordinate cannot underflow in `f64`, so
        // `norm_sq == 0.0` holds exactly when every coordinate is zero — the
        // all-zero cosine candidate's skip.
        cosine_from_parts(dot, norm_sq, query.norm)
    }

    fn euclidean_raw(&self, query: &PreparedQuery<'_>) -> Option<f64> {
        Some(euclidean_squared_lanes_packed(
            query.coords,
            self.row,
            &self.widen,
        ))
    }
}

/// A reader-parameterized coordinate source — the generic path the `Value`
/// list and the wide `f64`/integer families take. Each kernel keeps the
/// reader's own skip (`None` for a non-finite coordinate and the all-zero
/// cosine candidate).
struct ReaderRow<F> {
    len: usize,
    reader: F,
}

impl<F: Fn(usize) -> Option<f64>> PackedLanes for ReaderRow<F> {
    fn len(&self) -> usize {
        self.len
    }

    fn cosine_raw(&self, query: &PreparedQuery<'_>) -> Option<f64> {
        cosine_lanes(query.coords, query.norm, self.len, &self.reader)
    }

    fn euclidean_raw(&self, query: &PreparedQuery<'_>) -> Option<f64> {
        euclidean_squared_lanes(query.coords, self.len, &self.reader)
    }
}

/// The one scoring shell every entry point shares (ADR-0705; the reader path
/// and the packed kernels alike): the query's length and zero guards, the
/// exhaustive metric dispatch, and the CIP-121/CIP-214 rounding chains. Each
/// coordinate source supplies its own raw kernels through [`PackedLanes`] and
/// its own skips; the query-level skips are [`query_fits`] (empty or
/// length-mismatched query) and a zero query's cosine.
fn score_packed(
    metric: StorableMetric,
    query: &PreparedQuery<'_>,
    lanes: &impl PackedLanes,
) -> Option<f64> {
    if !query_fits(query, lanes.len()) {
        return None;
    }
    match metric {
        StorableMetric::Cosine if query.zero => None,
        StorableMetric::Cosine => Some(cosine_score(lanes.cosine_raw(query)?)),
        StorableMetric::Euclidean => Some(euclidean_score(lanes.euclidean_raw(query)?)),
    }
}

/// The scan score of one packed row — the slice kernel of ADR-0706:
/// [`similarity_values`](self::similarity_values)' twin over a packed
/// coordinate buffer, one kernel that keeps the eight-lane accumulation order
/// of the reader kernels, so the score is bit-identical. `widen` maps each
/// element to the `f32` its family holds — the identity for an `f32` row, the
/// model's decode for a two-byte family — and is monomorphized, so each family
/// keeps its own codegen, not a hand-kept twin.
fn similarity_packed<T: Copy>(
    metric: StorableMetric,
    query: &PreparedQuery<'_>,
    row: &[T],
    widen: impl Fn(T) -> f32,
) -> Option<f64> {
    score_packed(metric, query, &FusedRow { row, widen })
}

/// The scan score of one packed `f32` row (an `f32`-family `VECTOR` value):
/// [`similarity_packed`] with the identity widen. The skip contracts are the
/// query's guards and the all-zero cosine candidate.
pub(crate) fn similarity_row(
    metric: StorableMetric,
    query: &PreparedQuery<'_>,
    row: &[f32],
) -> Option<f64> {
    similarity_packed(metric, query, row, |c: f32| c)
}

/// The bulk scan score (ADR-0842): the packed FLOAT32 and FLOAT16 families
/// accumulate in f32 (the aarch64+FHM FLOAT16 cosine path uses FMLAL with an
/// f16 query); every other family, and a query or candidate the narrowed form
/// cannot represent, falls through to [`similarity_coords_exact`].
pub(crate) fn similarity_coords(
    metric: StorableMetric,
    query: &PreparedQuery<'_>,
    coords: &VectorCoords,
) -> Option<f64> {
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    if query.scan().is_some() {
        if let Some(bulk) = scan::bulk(coords) {
            return scan::score(metric, query, bulk);
        }
    }
    similarity_coords_exact(metric, query, coords)
}

/// The exact f64 packed score (ADR-0706) — the companion's rerank entry
/// (ADR-0801, ADR-0842), bit-identical to the `Value` walk: an `f32` buffer
/// and the bfloat16 family run the per-element packed kernel, a FLOAT16
/// buffer takes the hardware block kernel when the host has the conversion
/// (the exact model decode otherwise), and the `f64`/integer families widen
/// each coordinate.
fn similarity_coords_exact(
    metric: StorableMetric,
    query: &PreparedQuery<'_>,
    coords: &VectorCoords,
) -> Option<f64> {
    match coords {
        VectorCoords::F32(row) => similarity_row(metric, query, row),
        VectorCoords::Bf16(bits) => similarity_packed(metric, query, bits, bf16_bits_to_f32),
        VectorCoords::F16(bits) => {
            // The tier decision lives in one place: `widen::similarity_f16`
            // (hardware block kernel when the host has the conversion, the
            // exact model decode otherwise). Where the conversion is not
            // compiled in, the scalar decode is the only path.
            #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
            {
                widen::similarity_f16(metric, query, bits)
            }
            #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
            {
                similarity_packed(metric, query, bits, f16_bits_to_f32)
            }
        }
        VectorCoords::F64(_) | VectorCoords::Int(_) => {
            similarity(metric, query, coords.len(), |i| Some(coords.coord_f64(i)))
        }
    }
}

/// The query-side skip guard both score entry points share: a scan scores a
/// candidate only against a non-empty query of the candidate's length.
fn query_fits(query: &PreparedQuery<'_>, len: usize) -> bool {
    !query.coords.is_empty() && query.coords.len() == len
}

/// The scan score over a reader-parameterized coordinate source — the `Value`
/// walk's fallible [`value_coord`] or the wide families' packed walk. It runs
/// the one [`score_packed`] shell through a [`ReaderRow`], so the reader path
/// and the packed kernels share the guard, dispatch, and rounding chain. The
/// skip contracts are [`query_fits`], a non-finite coordinate (the reader's
/// `None`), and the all-zero cosine candidate; a zero query skips cosine only.
fn similarity(
    metric: StorableMetric,
    query: &PreparedQuery<'_>,
    len: usize,
    reader: impl Fn(usize) -> Option<f64>,
) -> Option<f64> {
    score_packed(metric, query, &ReaderRow { len, reader })
}

/// The one eight-lane cosine pass (ADR-0705): dot lanes and
/// candidate-norm lanes over `len` coordinates, with `reader(i)` reading
/// the coordinate at `i` — the `Value` walk's fallible [`value_coord`]
/// or the packed row's infallible widen. Monomorphized per caller, so
/// each twin keeps its own codegen and the two spellings stay
/// bit-identical by construction, not by maintenance. The caller
/// guarantees `len == query.len()` ([`similarity`]'s length guard).
fn cosine_lanes(
    query: &[f64],
    query_norm: f64,
    len: usize,
    reader: impl Fn(usize) -> Option<f64>,
) -> Option<f64> {
    let mut dot = [0.0f64; 8];
    let mut norm = [0.0f64; 8];
    let mut any_nonzero = false;
    let mut i = 0;
    while i + 8 <= len {
        for lane in 0..8 {
            let c = reader(i + lane)?;
            dot[lane] += query[i + lane] * c;
            norm[lane] += c * c;
            any_nonzero |= c != 0.0;
        }
        i += 8;
    }
    let mut dot_sum: f64 = dot.iter().sum();
    let mut norm_sum: f64 = norm.iter().sum();
    while i < len {
        let c = reader(i)?;
        dot_sum += query[i] * c;
        norm_sum += c * c;
        any_nonzero |= c != 0.0;
        i += 1;
    }
    // The reader path's coordinates are `f64` (a `Value` list or a wide
    // family): a subnormal square can underflow to zero, so a zero norm is
    // not the all-zero fact here — the explicit flag is. The finish keeps
    // this path's exact arithmetic (a zero norm is the non-finite ratio the
    // `Value` walk always produced). The packed families' f32-exact
    // coordinates cannot underflow when squared, so their skip lives in
    // `cosine_from_parts`.
    if !any_nonzero {
        return None;
    }
    Some(dot_sum / (query_norm * norm_sum.sqrt()))
}

/// The raw cosine from a candidate's dot product and squared norm — the one
/// finish the packed kernels share. Their coordinates are f32-exact, so the
/// squared norm underflows to zero exactly when every coordinate is zero; a
/// zero norm therefore is the all-zero candidate's skip (`None`). The f64
/// reader path keeps its own explicit non-zero check (a subnormal `f64`
/// square can underflow), so this skip is the packed families' alone.
fn cosine_from_parts(dot: f64, norm_sq: f64, query_norm: f64) -> Option<f64> {
    (norm_sq != 0.0).then(|| dot / (query_norm * norm_sq.sqrt()))
}

/// A packed row's dot and squared norm in one fused pass, in the reader
/// kernel's eight-lane accumulation order, so the pair equals the reader
/// kernel's bit for bit. `widen` maps each element to the `f32` its family
/// holds — the identity for an `f32` row, the model's decode for a two-byte
/// family — and is fused into the accumulation (monomorphized per caller). The
/// caller guarantees `query.len() == row.len()`.
fn cosine_lanes_packed<T: Copy>(query: &[f64], row: &[T], widen: &impl Fn(T) -> f32) -> (f64, f64) {
    let mut dot = [0.0f64; 8];
    let mut norm = [0.0f64; 8];
    let (q_blocks, q_tail) = query.as_chunks::<8>();
    let (r_blocks, r_tail) = row.as_chunks::<8>();
    for (qc, rc) in q_blocks.iter().zip(r_blocks) {
        for lane in 0..8 {
            let c = f64::from(widen(rc[lane]));
            dot[lane] += qc[lane] * c;
            norm[lane] += c * c;
        }
    }
    let mut dot_sum: f64 = dot.iter().sum();
    let mut norm_sum: f64 = norm.iter().sum();
    for (&qv, &c) in q_tail.iter().zip(r_tail) {
        let c = f64::from(widen(c));
        dot_sum += qv * c;
        norm_sum += c * c;
    }
    (dot_sum, norm_sum)
}

/// [`cosine_lanes_packed`]'s squared-euclidean twin (the same lanes, order,
/// and fused element widen).
fn euclidean_squared_lanes_packed<T: Copy>(
    query: &[f64],
    row: &[T],
    widen: &impl Fn(T) -> f32,
) -> f64 {
    let mut dist = [0.0f64; 8];
    let (q_blocks, q_tail) = query.as_chunks::<8>();
    let (r_blocks, r_tail) = row.as_chunks::<8>();
    for (qc, rc) in q_blocks.iter().zip(r_blocks) {
        for lane in 0..8 {
            let d = qc[lane] - f64::from(widen(rc[lane]));
            dist[lane] += d * d;
        }
    }
    let mut sum: f64 = dist.iter().sum();
    for (&qv, &c) in q_tail.iter().zip(r_tail) {
        let d = qv - f64::from(widen(c));
        sum += d * d;
    }
    sum
}

/// The one eight-lane squared-euclidean pass (ADR-0705), with the same
/// reader parameterization as [`cosine_lanes`].
fn euclidean_squared_lanes(
    query: &[f64],
    len: usize,
    reader: impl Fn(usize) -> Option<f64>,
) -> Option<f64> {
    let mut dist = [0.0f64; 8];
    let mut i = 0;
    while i + 8 <= len {
        for lane in 0..8 {
            let c = reader(i + lane)?;
            let d = query[i + lane] - c;
            dist[lane] += d * d;
        }
        i += 8;
    }
    let mut dist_sum: f64 = dist.iter().sum();
    while i < len {
        let c = reader(i)?;
        let d = query[i] - c;
        dist_sum += d * d;
        i += 1;
    }
    Some(dist_sum)
}

/// The CIP-121 cosine score chain (ADR-0256): the kernel's raw cosine,
/// rounded to the float32 contract, mapped to `[0, 1]`, rounded again —
/// one spelling shared by the `Value` and packed-row dispatches, so the
/// user-visible score contract cannot drift between them (ADR-0705).
pub(crate) fn cosine_score(raw: f64) -> f64 {
    round_f32((round_f32(raw) + 1.0) / 2.0)
}

/// The CIP-214 euclidean score chain (ADR-0256): `1 / (1 + d²)` at the
/// same float32 rounding contract, one spelling for both dispatches.
fn euclidean_score(squared_distance: f64) -> f64 {
    round_f32(1.0 / (1.0 + squared_distance))
}

/// One candidate `Value` list coordinate. `None` when the entry is not a
/// finite number — the candidate-side skip contract (ADR-0256: scan
/// candidates are never converted to a fresh `Vec<f64>`). Query operands
/// convert via `Value::as_number` in `exec::vector::vector_operand` and
/// classify non-finite coordinates in [`PreparedQuery::prepare_for_metric`].
pub(crate) fn value_coord(value: &Value) -> Option<f64> {
    match value {
        Value::Int(x) => Some(*x as f64),
        Value::Float(x) if x.is_finite() => Some(*x),
        _ => None,
    }
}

/// A candidate property's coordinates: a packed `VECTOR` (ADR-0706) or a
/// plain list. `None` skips a non-vector candidate property; the one reader
/// both scan shapes score through.
pub(crate) enum CandidateCoords<'a> {
    Vector(&'a VectorCoords),
    List(&'a [Value]),
}

pub(crate) fn value_coords(value: &Value) -> Option<CandidateCoords<'_>> {
    match value {
        Value::Vector { coords, .. } => Some(CandidateCoords::Vector(coords)),
        Value::List(values) => Some(CandidateCoords::List(values)),
        _ => None,
    }
}

impl CandidateCoords<'_> {
    pub(crate) fn len(&self) -> usize {
        match self {
            CandidateCoords::Vector(coords) => coords.len(),
            CandidateCoords::List(values) => values.len(),
        }
    }

    /// The `i`th coordinate as `f64` — the one uniform fallible read over
    /// both sources: a packed `VECTOR`'s coordinates are finite numbers by
    /// construction (infallible), a plain list's entries take the scan's
    /// own `value_coord` skip contract.
    pub(crate) fn coord_f64(&self, i: usize) -> Option<f64> {
        match self {
            // Bounds-checked: the `Option` signature is honest, never a
            // panic behind it.
            CandidateCoords::Vector(coords) => (i < coords.len()).then(|| coords.coord_f64(i)),
            CandidateCoords::List(values) => values.get(i).and_then(value_coord),
        }
    }

    /// The bulk scan score over either source (ADR-0842).
    pub(crate) fn score(&self, metric: StorableMetric, query: &PreparedQuery<'_>) -> Option<f64> {
        match self {
            CandidateCoords::Vector(coords) => similarity_coords(metric, query, coords),
            CandidateCoords::List(values) => similarity_values(metric, query, values),
        }
    }

    /// The exact rerank score over either source: the f64 packed kernel for a
    /// packed vector, the reader path for a list (ADR-0801, ADR-0842).
    pub(crate) fn score_exact(
        &self,
        metric: StorableMetric,
        query: &PreparedQuery<'_>,
    ) -> Option<f64> {
        match self {
            CandidateCoords::Vector(coords) => similarity_coords_exact(metric, query, coords),
            CandidateCoords::List(values) => similarity_values(metric, query, values),
        }
    }
}

/// The query's L2 norm — a per-search constant hoisted out of the scan
/// (ADR-0256). Computed by the same unrolled kernel the per-candidate
/// cosine uses, so the norm is bit-consistent within one search.
fn query_norm(query: &[f64]) -> f64 {
    dot_unrolled(query, query).sqrt()
}

/// The per-search query facts, built once (stellar round 2, std-3): the
/// coordinates, their norm, and the all-zero guard travel together as one type,
/// so no caller can pass a bool that contradicts the slice.
/// (The zero guard is the exact `all(|v| *v == 0.0)` — denormal underflow can
/// zero the norm of a nonzero query, so the norm must not derive the guard.)
#[cfg_attr(
    not(any(target_arch = "x86_64", target_arch = "aarch64")),
    allow(dead_code)
)]
pub(crate) struct PreparedQuery<'a> {
    coords: &'a [f64],
    norm: f64,
    zero: bool,
    /// The bulk scan's narrowed query representations, built once per search
    /// (ADR-0842). `None` when the query cannot narrow, which declines the
    /// bulk path to the exact kernel.
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    scan: Option<scan::ScanQuery>,
}

#[cfg_attr(
    not(any(target_arch = "x86_64", target_arch = "aarch64")),
    allow(dead_code)
)]
impl<'a> PreparedQuery<'a> {
    fn from_parts(query: &'a [f64], norm: f64) -> Self {
        let zero = query.iter().all(|value| *value == 0.0);
        PreparedQuery {
            coords: query,
            norm,
            zero,
            #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
            scan: scan::ScanQuery::new(&scan::QueryFacts {
                coords: query,
                zero,
            }),
        }
    }

    #[cfg(test)]
    fn prepare(query: &'a [f64]) -> Self {
        Self::from_parts(query, query_norm(query))
    }

    /// Validate a search query vector for `metric` and hoist its per-search
    /// facts once per search.
    ///
    /// Every coordinate must be finite in the index's FLOAT32 search
    /// representation, so a finite `f64` beyond the `f32` range is
    /// non-finite here. Cosine additionally requires a positive, finite L2
    /// norm (an all-zero vector, or one whose squared coordinates underflow
    /// to zero or overflow to infinity, has no defined direction); Euclidean
    /// accepts a zero query vector.
    pub(crate) fn prepare_for_metric(metric: StorableMetric, query: &'a [f64]) -> Result<Self> {
        let all_representable = query
            .iter()
            .all(|&c| VectorCoordKind::Float32.narrow_float(c).is_some());
        let norm = query_norm(query);
        match metric {
            StorableMetric::Cosine => {
                if !all_representable || !norm.is_finite() || norm <= 0.0 {
                    return Err(Error::argument_value_kind(
                        ErrorKind::InvalidArgumentValue,
                        "vector must have a positive, finite L2 norm and finite coordinates",
                    ));
                }
            }
            StorableMetric::Euclidean => {
                if !all_representable {
                    return Err(Error::argument_value_kind(
                        ErrorKind::InvalidArgumentValue,
                        "vector coordinates must be finite numbers",
                    ));
                }
            }
        }
        Ok(Self::from_parts(query, norm))
    }

    /// The bulk scan's narrowed query (ADR-0842); private to the scan module.
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    fn scan(&self) -> Option<&scan::ScanQuery> {
        self.scan.as_ref()
    }

    /// The narrowed query, with the bulk gate's invariant in one place: only
    /// a scan entered through `similarity_coords` (which checked `scan()`) can
    /// read this.
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    fn narrowed(&self) -> &scan::ScanQuery {
        self.scan
            .as_ref()
            .expect("bulk gate holds a narrowed query")
    }

    /// The query's coordinates.
    pub(crate) fn coords(&self) -> &[f64] {
        self.coords
    }

    /// The query's dimension: the one spelling of the length every scan's
    /// length guard and the packed rows' dimension derive from (ADR-0705).
    pub(crate) fn dimension(&self) -> usize {
        self.coords.len()
    }
}

#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests;
