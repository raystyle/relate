//! The binary companion of a node vector index (ADR-0424): per
//! `(label, property)` pair, the RaBitQ sign bits and scalars of every
//! carrier's vector ([`crate::vector_rabitq`]), a derived cache and never
//! serialized (ADR-0735):
//!
//! - **Built by the first companion search** over the pair, at the reader's
//!   snapshot. The centroid is the mean of a strided sample of the carriers
//!   (at most [`CENTROID_SAMPLE`] rows), so the build is one pass over the
//!   carriers; the rows are then quantized in chunks on scoped worker
//!   threads. The seed is derived from the label, property and dimension, so
//!   two opens of a store quantize identically.
//! - **Kept current incrementally.** The node write hooks dirty-mark a
//!   written carrier with its commit timestamp ([`DirtyWrites`]); a reader
//!   refreshes only the dirty rows its snapshot can see. A write quantizes
//!   against the fixed centroid.
//! - **Rebuilt on drift.** The companion is marked stale, and rebuilt by the
//!   next reader at the store's head, when the row count has doubled since the
//!   build or the mean correction factor of rows quantized since the build
//!   falls [`DRIFT_FACTOR_MARGIN`] below the build's mean.
//! - **Replaced on a dimension change.** A slot built for another dimension
//!   belongs to a previous index on the pair (a drop and re-create); the
//!   reader rebuilds it at its own snapshot rather than declining forever.
//! - **Cancelled before any work and at each chunk boundary.** A build polls
//!   the statement's cancellation token (`ADR-0111`) before it enumerates the
//!   label or samples the centroid, and again between chunks; a cancelled
//!   statement returns the typed cancellation error, leaving the slot as it
//!   was. A worker panic aborts the build without touching the lock's
//!   contents, so the search takes the exact path and the next reader
//!   rebuilds.
//! - **Served only when exact for the reader**: its snapshot is at or after
//!   the build's, every pending write is newer than it, and the
//!   query dimension matches. A carrier that cannot be coded (the zero
//!   vector, a vector equal to the centroid, a non-finite norm) is kept in
//!   an `exact` set the scan scores with the exact kernel; a carrier the
//!   `Value` scan would skip (a non-number, a wrong length) is not a row.
//!
//! Lock order: the companion lock, then (briefly) the dirty lock.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, RwLock};

use relate_core::{check_cancelled, CancelToken, NodeId, Result, Value};
use relate_names::{LabelId, PropKeyId};

use super::access::visible_version;
#[cfg(any(test, feature = "test-hooks"))]
use super::build_counter::SharedCounter;
use super::vector_dirty::DirtyWrites;
use super::Graph;
use crate::vector_rabitq::{padded_dim, quantize_row, Rotation, RowScalars, Scratch};
use crate::vector_similarity::value_coords;

/// The most carriers the centroid is averaged over.
const CENTROID_SAMPLE: usize = 65_536;
/// Rows gathered and quantized per chunk during a build.
const BUILD_CHUNK: usize = 4096;
/// The mean correction factor of rows quantized since the build may fall this
/// far below the build's mean before the companion rebuilds (a starting value).
const DRIFT_FACTOR_MARGIN: f64 = 0.05;
/// Rows quantized since the build needed before the factor drift is judged.
const DRIFT_MIN_SAMPLES: usize = 256;

/// The sign-bit words a `dim`-length row occupies: the padded dimension in
/// 64-bit words — the one derivation [`Companion::new`] and the chunk
/// quantizer both read, so no caller hands the pair a disagreeing copy.
fn words_for(dim: usize) -> usize {
    padded_dim(dim) / 64
}

#[cfg(any(test, feature = "test-hooks"))]
static SERVED: SharedCounter = SharedCounter::new();

/// Take the number of vector searches over `label` the companion served, in
/// this process, resetting it: the test seam behind the off-by-default
/// `test-hooks` feature.
#[cfg(any(test, feature = "test-hooks"))]
#[doc(hidden)]
pub fn take_vector_companion_serves(label: &str) -> u64 {
    SERVED.take(label)
}

#[cfg(any(test, feature = "test-hooks"))]
fn note_served(label: &str) {
    SERVED.bump(label);
}

#[cfg(not(any(test, feature = "test-hooks")))]
fn note_served(_label: &str) {}

/// Count a search the companion served — only when the scan actually answered
/// it. A closure that declines the companion (a query it cannot code) leaves
/// the count untouched, so the test seam counts answers, not cache hits.
fn served<R>(label: &str, out: Option<R>) -> Option<R> {
    if out.is_some() {
        note_served(label);
    }
    out
}

/// What a reader at snapshot `ts` with a `dim`-length query must do with a
/// companion built at another snapshot or dimension.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SlotAccess {
    /// The companion was built past the reader's snapshot. Never rewind a
    /// valid cache for an older pinned reader; it takes the `Value` scan.
    Refuse,
    /// The companion is another index's (a drop and re-create on the pair
    /// changed the dimension) or has drifted: rebuild it for this reader.
    Rebuild,
    /// Bring the companion current at the reader's snapshot and serve it.
    Refresh,
}

/// The decision for a companion built at `built_ts` for `built_dim`, read by
/// a `dim`-length query at snapshot `ts`; `stale` is its own drift mark.
fn slot_access(built_dim: usize, built_ts: u64, dim: usize, ts: u64, stale: bool) -> SlotAccess {
    if built_dim != dim {
        SlotAccess::Rebuild
    } else if built_ts > ts {
        SlotAccess::Refuse
    } else if stale {
        SlotAccess::Rebuild
    } else {
        SlotAccess::Refresh
    }
}

/// One `(label, property)` pair's companion and the writes it has not seen.
#[derive(Debug, Default)]
pub(super) struct VectorCompanionSlot {
    dirty: DirtyWrites,
    companion: RwLock<Option<Companion>>,
}

impl VectorCompanionSlot {
    /// Whether no companion is cached yet — the lifecycle tests' observation,
    /// without exposing the lock.
    #[cfg(test)]
    pub(super) fn holds_none(&self) -> bool {
        self.companion
            .read()
            .expect("vector companion lock poisoned")
            .is_none()
    }

    /// Whether a reader at `ts` may use `c` for a `dim`-length query: the
    /// companion's own serve policy and no write the reader can see still
    /// unapplied. The one spelling of this cache's serve gate, consulted by
    /// the read-lock fast path and the post-refresh re-check.
    fn serves_reader(&self, c: &Companion, dim: usize, ts: u64) -> bool {
        c.serves(dim, ts) && !self.dirty.has_pending_at(ts)
    }
}

impl Graph {
    /// Record a node write for the cached vector companion keyed on one of
    /// `labels`. Free when `labels` is empty or no companion slot exists.
    pub(super) fn vector_companion_note_write(&self, labels: &[LabelId], id: NodeId, ts: u64) {
        for entry in self.indexes.caches.vector_companions.iter() {
            if labels.contains(&entry.key().0) {
                entry.value().dirty.note_write(id, ts);
            }
        }
    }
}

/// What one carrier contributes to the companion.
enum CarrierRow {
    /// The carrier's coordinates narrowed to `f32`.
    Row(Vec<f32>),
    /// Not a candidate: not visible, no label, no property, the wrong length,
    /// or a coordinate the `Value` scan skips on (a non-number or non-finite
    /// number).
    Skip,
}

/// One quantized row: its sign bits and scalars, or `None` when it cannot be
/// coded (the scan scores it exactly).
type CodedRow = Option<(Vec<u64>, RowScalars)>;

/// The coded rows of one `(label, property)` pair at `built_ts`.
#[derive(Debug)]
pub(crate) struct Companion {
    dim: usize,
    words: usize,
    built_ts: u64,
    seed: u64,
    rot: Rotation,
    centroid: Vec<f32>,
    ids: Vec<NodeId>,
    bits: Vec<u64>,
    scalars: Vec<RowScalars>,
    pos: HashMap<NodeId, usize>,
    /// Carriers that cannot be coded: the scan scores them exactly.
    exact: HashSet<NodeId>,
    build_rows: usize,
    build_factor_mean: f64,
    quantized: usize,
    quantized_factor_sum: f64,
    stale: bool,
}

impl Companion {
    fn new(dim: usize, built_ts: u64, seed: u64, centroid: Vec<f32>) -> Self {
        Self {
            dim,
            words: words_for(dim),
            built_ts,
            seed,
            rot: Rotation::new(dim, seed),
            centroid,
            ids: Vec::new(),
            bits: Vec::new(),
            scalars: Vec::new(),
            pos: HashMap::new(),
            exact: HashSet::new(),
            build_rows: 0,
            build_factor_mean: 0.0,
            quantized: 0,
            quantized_factor_sum: 0.0,
            stale: false,
        }
    }

    pub(crate) fn rotation(&self) -> &Rotation {
        &self.rot
    }

    pub(crate) fn centroid(&self) -> &[f32] {
        &self.centroid
    }

    pub(crate) fn seed(&self) -> u64 {
        self.seed
    }

    /// Every coded row with its node id, in storage order (the scan's ranking
    /// does not depend on it: ties order by id).
    pub(crate) fn rows(&self) -> impl Iterator<Item = (NodeId, &[u64], &RowScalars)> + '_ {
        self.ids
            .iter()
            .copied()
            .zip(self.bits.chunks_exact(self.words))
            .zip(&self.scalars)
            .map(|((id, bits), scalars)| (id, bits, scalars))
    }

    /// The carriers the scan scores exactly because they cannot be coded.
    pub(crate) fn exact_ids(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.exact.iter().copied()
    }

    /// The number of coded rows — the upper bound on the stage-1 rerank width.
    pub(crate) fn len(&self) -> usize {
        self.ids.len()
    }

    /// Whether this companion serves a `dim`-length query read at snapshot
    /// `ts`: the shared slot policy says refresh (same dimension, built at or
    /// before the snapshot, not stale).
    fn serves(&self, dim: usize, ts: u64) -> bool {
        slot_access(self.dim, self.built_ts, dim, ts, self.stale) == SlotAccess::Refresh
    }

    /// Append one coded row: the four parallel vectors grow in lockstep —
    /// the one spelling the build loop and [`Self::apply`]'s new-row arm
    /// share, so the row layout changes in one place.
    fn push_coded(&mut self, id: NodeId, bits: &[u64], scalars: RowScalars) {
        self.pos.insert(id, self.ids.len());
        self.ids.push(id);
        self.bits.extend_from_slice(bits);
        self.scalars.push(scalars);
    }

    /// Fold one quantized row's correction factor into the drift statistics.
    fn observe(&mut self, factor: f32) {
        self.quantized += 1;
        self.quantized_factor_sum += f64::from(factor);
        let doubled = self.ids.len() >= self.build_rows.saturating_mul(2).max(DRIFT_MIN_SAMPLES);
        let drifted = self.quantized >= DRIFT_MIN_SAMPLES
            && self.quantized_factor_sum / (self.quantized as f64)
                < self.build_factor_mean - DRIFT_FACTOR_MARGIN;
        if doubled || drifted {
            self.stale = true;
        }
    }

    fn apply(&mut self, id: NodeId, row: CarrierRow, scratch: &mut Scratch) {
        self.exact.remove(&id);
        match row {
            CarrierRow::Skip => self.remove(id),
            CarrierRow::Row(x) => {
                let mut bits = vec![0u64; self.words];
                match quantize_row(&self.rot, &self.centroid, &x, &mut bits, scratch) {
                    Some(scalars) => {
                        self.observe(scalars.factor);
                        match self.pos.get(&id) {
                            Some(&at) => {
                                self.bits[at * self.words..(at + 1) * self.words]
                                    .copy_from_slice(&bits);
                                self.scalars[at] = scalars;
                            }
                            None => self.push_coded(id, &bits, scalars),
                        }
                    }
                    None => {
                        self.remove(id);
                        self.exact.insert(id);
                    }
                }
            }
        }
    }

    /// Swap-remove `id`'s row, keeping the rows dense.
    fn remove(&mut self, id: NodeId) {
        let Some(at) = self.pos.remove(&id) else {
            return;
        };
        let last = self.ids.len() - 1;
        if at != last {
            let moved = self.ids[last];
            self.ids[at] = moved;
            self.bits
                .copy_within(last * self.words..(last + 1) * self.words, at * self.words);
            self.scalars[at] = self.scalars[last];
            self.pos.insert(moved, at);
        }
        self.ids.pop();
        self.scalars.pop();
        self.bits.truncate(last * self.words);
    }
}

/// The seed of a pair's rotation: a hash of the label, the property and the
/// dimension, so it is the same in every process.
fn pair_seed(label: &str, key: &str, dim: usize) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for byte in label
        .bytes()
        .chain([0])
        .chain(key.bytes())
        .chain([0])
        .chain(dim.to_le_bytes())
    {
        h ^= u64::from(byte);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// One carrier's coordinates as the companion reads them.
fn carrier_row(value: &Value, dim: usize) -> CarrierRow {
    let Some(coords) = value_coords(value) else {
        return CarrierRow::Skip;
    };
    if coords.len() != dim {
        return CarrierRow::Skip;
    }
    let mut row = Vec::with_capacity(dim);
    for i in 0..dim {
        // The scan's own coordinate read: a non-number or non-finite entry
        // skips the whole candidate there, so here.
        let Some(c) = coords.coord_f64(i) else {
            return CarrierRow::Skip;
        };
        row.push(c as f32);
    }
    CarrierRow::Row(row)
}

/// Quantize one chunk's gathered rows against the build's rotation and
/// centroid — on scoped worker threads when the chunk is large enough.
/// `None` when a worker panicked: the build aborts and the slot stays as it
/// was. Every handle is joined, a panicked one included, so the panic never
/// reaches `scope`'s own re-panic on the statement thread (which would fire
/// while it holds the slot's write guard and poison the lock).
fn quantize_chunk(
    rows: &[(NodeId, Vec<f32>)],
    rot: &Rotation,
    centroid: &[f32],
    dim: usize,
    threads: usize,
) -> Option<Vec<(NodeId, CodedRow)>> {
    let words = words_for(dim);
    // One row-mapping spelling both arms share; each supplies its own
    // scratch because the quantizer's buffer is this helper's detail, not
    // part of its contract.
    let code_rows = |rows: &[(NodeId, Vec<f32>)], scratch: &mut Scratch| {
        rows.iter()
            .map(|(id, x)| {
                let mut bits = vec![0u64; words];
                (
                    *id,
                    quantize_row(rot, centroid, x, &mut bits, scratch).map(|s| (bits, s)),
                )
            })
            .collect::<Vec<_>>()
    };
    if threads <= 1 || rows.len() < 256 {
        return Some(code_rows(rows, &mut Scratch::new(padded_dim(dim))));
    }
    let per = rows.len().div_ceil(threads);
    let mut parts: Vec<Vec<(NodeId, CodedRow)>> = Vec::new();
    let mut panicked = false;
    std::thread::scope(|scope| {
        let handles: Vec<_> = rows
            .chunks(per)
            .map(|part| scope.spawn(move || code_rows(part, &mut Scratch::new(padded_dim(dim)))))
            .collect();
        for handle in handles {
            match handle.join() {
                Ok(part) => parts.push(part),
                Err(_) => panicked = true,
            }
        }
    });
    if panicked {
        return None;
    }
    Some(parts.into_iter().flatten().collect())
}

impl Graph {
    /// The build's centroid: the mean of a strided sample of the carriers'
    /// rows (at most [`CENTROID_SAMPLE`]), all-zero when no row samples.
    fn companion_centroid(
        &self,
        ids: &[NodeId],
        lid: LabelId,
        kid: PropKeyId,
        ts: u64,
        dim: usize,
    ) -> Vec<f32> {
        let stride = ids.len().div_ceil(CENTROID_SAMPLE).max(1);
        let mut sum = vec![0.0f64; dim];
        let mut sampled = 0usize;
        for &id in ids.iter().step_by(stride) {
            if let CarrierRow::Row(x) = self.companion_carrier(id, lid, kid, ts, dim) {
                if x.iter().all(|v| v.is_finite()) {
                    for (s, &v) in sum.iter_mut().zip(&x) {
                        *s += f64::from(v);
                    }
                    sampled += 1;
                }
            }
        }
        if sampled == 0 {
            vec![0.0; dim]
        } else {
            sum.iter().map(|s| (s / sampled as f64) as f32).collect()
        }
    }

    /// The carrier's contribution at snapshot `ts`.
    fn companion_carrier(
        &self,
        id: NodeId,
        lid: LabelId,
        kid: PropKeyId,
        ts: u64,
        dim: usize,
    ) -> CarrierRow {
        let Some(versions) = self.nodes.get(&id) else {
            return CarrierRow::Skip;
        };
        let Some(version) = visible_version(&versions, ts) else {
            return CarrierRow::Skip;
        };
        let live = &version.live;
        if !live.has_label(&self.interner, lid) {
            return CarrierRow::Skip;
        }
        match live.props.view().get(kid) {
            Some(value) => carrier_row(&value.to_owned(), dim),
            None => CarrierRow::Skip,
        }
    }

    /// Build the companion of `(label, key)` at `ts`: the centroid from a
    /// strided sample, then every carrier quantized in chunks on scoped
    /// worker threads. Deterministic: the result is independent of the
    /// thread count.
    ///
    /// Cancellation (ADR-0111) is polled before any work — the label
    /// enumeration and the centroid sample included — and again at each
    /// chunk boundary: a cancelled statement aborts with the typed error and
    /// nothing is published, so the slot stays exactly as it was and the
    /// next reader rebuilds.
    /// `Ok(None)` is a build that could not complete because a scoped worker
    /// panicked — a cache miss, never a wrong answer: the caller takes the
    /// exact path and the slot stays rebuildable (a panic while publishing
    /// would poison the slot's lock and panic every later search on the
    /// pair).
    // The build request is the pair's two names and two ids plus the
    // snapshot, dimension and cancellation handle — each read by the body,
    // so a bundle struct would only rename them.
    #[allow(clippy::too_many_arguments)]
    fn build_companion(
        &self,
        label: &str,
        key: &str,
        lid: LabelId,
        kid: PropKeyId,
        ts: u64,
        dim: usize,
        cancel: Option<&CancelToken>,
    ) -> Result<Option<Companion>> {
        check_cancelled(cancel)?;
        let ids = self.node_ids_with_label_at(label, ts);
        let seed = pair_seed(label, key, dim);
        let centroid = self.companion_centroid(&ids, lid, kid, ts, dim);
        let mut companion = Companion::new(dim, ts, seed, centroid);
        let threads = std::thread::available_parallelism()
            .map_or(1, std::num::NonZero::get)
            .min(8);
        let mut factor_sum = 0.0f64;
        for chunk in ids.chunks(BUILD_CHUNK) {
            // The chunk boundary is the build's cancellation point: the
            // gathered rows, the quantization and the publish are all
            // bounded by one chunk's work.
            check_cancelled(cancel)?;
            // Gather the chunk's rows sequentially (graph reads), then
            // quantize them in parallel.
            let mut rows: Vec<(NodeId, Vec<f32>)> = Vec::with_capacity(chunk.len());
            for &id in chunk {
                match self.companion_carrier(id, lid, kid, ts, dim) {
                    CarrierRow::Row(x) => rows.push((id, x)),
                    CarrierRow::Skip => {}
                }
            }
            let Some(coded) =
                quantize_chunk(&rows, &companion.rot, &companion.centroid, dim, threads)
            else {
                // A worker panicked: abort the build, publishing nothing.
                return Ok(None);
            };
            for (id, code) in coded {
                match code {
                    Some((bits, scalars)) => {
                        factor_sum += f64::from(scalars.factor);
                        companion.push_coded(id, &bits, scalars);
                    }
                    None => {
                        companion.exact.insert(id);
                    }
                }
            }
        }
        companion.build_rows = companion.ids.len();
        companion.build_factor_mean = if companion.ids.is_empty() {
            0.0
        } else {
            factor_sum / companion.ids.len() as f64
        };
        Ok(Some(companion))
    }

    /// Run `scan` over the companion of `(label, key)` as a reader at
    /// snapshot `ts` with a `dim`-length query sees it, building or
    /// refreshing it first when needed. `Ok(None)` when it cannot serve this
    /// reader exactly (the caller then takes the exact `Value` scan),
    /// including a scan that declines the companion (a query it cannot code).
    /// `Err` only for a cancellation: the statement stops and the slot is
    /// left as it was. The caller guarantees `ts` is a committed snapshot
    /// with no uncommitted writes of its own. The build or refresh holds the
    /// write lock for the mutation only; the scan runs under the read lock,
    /// re-checked.
    pub(crate) fn with_vector_companion<R>(
        &self,
        label: &str,
        key: &str,
        ts: u64,
        dim: usize,
        cancel: Option<&CancelToken>,
        scan: impl FnOnce(&Companion) -> Option<R>,
    ) -> Result<Option<R>> {
        let (Some(lid), Some(kid)) = (self.label_id(label), self.prop_key_id(key)) else {
            return Ok(None);
        };
        // Register the slot before any build reads the graph, so a write that
        // lands during the build is recorded as dirty.
        let slot: Arc<VectorCompanionSlot> = Arc::clone(
            &self
                .indexes
                .caches
                .vector_companions
                .entry((lid, kid))
                .or_default(),
        );
        {
            let guard = slot
                .companion
                .read()
                .expect("vector companion lock poisoned");
            if let Some(c) = guard.as_ref() {
                if slot.serves_reader(c, dim, ts) {
                    return Ok(served(label, scan(c)));
                }
            }
        }
        {
            let mut guard = slot
                .companion
                .write()
                .expect("vector companion lock poisoned");
            match guard
                .as_ref()
                .map(|c| slot_access(c.dim, c.built_ts, dim, ts, c.stale))
            {
                // Another dimension is another index's slot (a drop and
                // re-create on the pair), a drifted one, or no slot yet:
                // build.
                None | Some(SlotAccess::Rebuild) => {
                    // A build at `ts` is only exact when `ts` covers every
                    // write whose hook could have run (the first-build
                    // decline).
                    if self.read_ts() > ts {
                        return Ok(None);
                    }
                    match self.build_companion(label, key, lid, kid, ts, dim, cancel)? {
                        Some(built) => {
                            slot.dirty.take_pending_at(ts);
                            *guard = Some(built);
                        }
                        // A worker panicked: publish nothing, keep the old
                        // slot, and let this search take the exact path.
                        None => return Ok(None),
                    }
                }
                // A reader older than a valid same-dimension build never
                // rewinds it; it scans `Value`s.
                Some(SlotAccess::Refuse) => return Ok(None),
                Some(SlotAccess::Refresh) => {
                    // The refresh is not a cancellation point: it removes the
                    // pending ids it is about to apply, so aborting partway
                    // would silently drop the rest from the dirty set and
                    // serve them stale. It is one pass over the dirty rows,
                    // bounded by them.
                    let c = guard.as_mut().expect("Refresh implies a built companion");
                    let mut scratch = Scratch::new(padded_dim(dim));
                    for id in slot.dirty.take_pending_at(ts) {
                        let row = self.companion_carrier(id, lid, kid, ts, dim);
                        c.apply(id, row, &mut scratch);
                    }
                    c.built_ts = ts;
                }
            }
        }
        let guard = slot
            .companion
            .read()
            .expect("vector companion lock poisoned");
        let Some(c) = guard.as_ref() else {
            return Ok(None);
        };
        if !slot.serves_reader(c, dim, ts) {
            return Ok(None);
        }
        Ok(served(label, scan(c)))
    }
}

#[cfg(test)]
mod tests {
    use relate_model::{VectorCoordKind, VectorCoords};

    use super::*;

    /// The policy's arms, one assertion each: a reordering that lets a
    /// rebuild rewind a pinned reader reds here.
    #[test]
    fn the_decision_covers_dimension_snapshot_and_drift() {
        assert_eq!(slot_access(4, 10, 8, 10, false), SlotAccess::Rebuild);
        assert_eq!(slot_access(4, 10, 8, 20, false), SlotAccess::Rebuild);
        assert_eq!(slot_access(4, 10, 4, 5, false), SlotAccess::Refuse);
        assert_eq!(slot_access(4, 10, 4, 10, false), SlotAccess::Refresh);
        assert_eq!(slot_access(4, 10, 4, 10, true), SlotAccess::Rebuild);
        assert_eq!(slot_access(4, 10, 4, 5, true), SlotAccess::Refuse);
    }

    /// The two-byte families (ADR-0736) are candidates like any other: the
    /// companion reads them through the scan's own widening read, so a
    /// FLOAT16 and a BFLOAT16 vector code from the `f32` values they hold,
    /// and a wrong-length vector is not a row.
    #[test]
    fn half_width_vectors_are_read_through_the_widening_read() {
        // binary16 patterns of 1.0, -2.0 and 0.5.
        let f16 = Value::vector(
            VectorCoordKind::Float16,
            VectorCoords::from_f16_bits(vec![0x3c00u16, 0xc000, 0x3800]),
        );
        // bfloat16 patterns of 1.0, -2.0 and 0.5.
        let bf16 = Value::vector(
            VectorCoordKind::BFloat16,
            VectorCoords::from_bf16_bits(vec![0x3f80u16, 0xc000, 0x3f00]),
        );
        for value in [f16, bf16] {
            match carrier_row(&value, 3) {
                CarrierRow::Row(row) => assert_eq!(row, vec![1.0, -2.0, 0.5]),
                CarrierRow::Skip => panic!("a half-width vector of the right length is a row"),
            }
            assert!(matches!(carrier_row(&value, 4), CarrierRow::Skip));
        }
    }
}
