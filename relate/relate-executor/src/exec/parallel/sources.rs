//! The work-stealing sources of the parallel pool (ADR-0791):
//! [`MorselSource`] hands bounded [`NodeId`] morsels to
//! `run_stream_parallel`'s workers, [`ChunkSource`] hands fixed-size
//! slices to `run_chunks_parallel`'s. Both are lock-free
//! (`AtomicUsize` cursor), abort-aware, cancellation-polling, and serial
//! no-ops on `wasm32`.

use std::ops::ControlFlow;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use relate_core::{NodeId, Result};

use crate::eval::bytecode::BATCH_ROWS;
use crate::overlay::ExecGraph;

/// Dedup one raw batch against prior labels under one `nodes` guard and
/// count the surviving reads (parallel workers always read a committed
/// snapshot — `run_stream_parallel` checked `shared_read_view()`).
/// `false` when nothing survives: the caller skips the batch.
#[cfg(not(target_arch = "wasm32"))]
fn dedup_prior_labels(
    worker_graph: &ExecGraph<'_>,
    raw_batch: &[NodeId],
    prior_lids: &[Option<relate_names::LabelId>],
    buf: &mut Vec<NodeId>,
    count_reads: bool,
) -> bool {
    worker_graph.base().filter_not_in_prior_labels_at(
        raw_batch,
        worker_graph.snapshot_ts(),
        prior_lids,
        buf,
    );
    if buf.is_empty() {
        return false;
    }
    if count_reads {
        crate::ctx::count_node_reads(buf.len() as u64);
    }
    true
}

/// The work-stealing step every source's pull loop shares: abort → done,
/// cancellation propagates, `fetch_add` claims the next chunk, past the
/// end → done. Returns the claimed chunk index.
#[cfg(not(target_arch = "wasm32"))]
fn next_chunk(
    cursor: &AtomicUsize,
    num_chunks: usize,
    abort: &AtomicBool,
    worker_graph: &ExecGraph<'_>,
) -> Result<Option<usize>> {
    if abort.load(Ordering::Relaxed) {
        return Ok(None);
    }
    worker_graph.check_cancelled()?;
    let idx = cursor.fetch_add(1, Ordering::Relaxed);
    Ok((idx < num_chunks).then_some(idx))
}

/// Lock-free work-stealing source of bounded [`NodeId`] morsel slices handed
/// to each worker inside [`run_stream_parallel`].
pub(crate) struct MorselSource<'s> {
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) kind: MorselSourceKind<'s>,
    #[cfg(target_arch = "wasm32")]
    _marker: std::marker::PhantomData<&'s ()>,
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) enum MorselSourceKind<'s> {
    Ids {
        ids: &'s [NodeId],
        prior_lids: &'s [Option<relate_names::LabelId>],
        chunk_size: usize,
        count_reads: bool,
        cursor: &'s AtomicUsize,
        abort: &'s AtomicBool,
    },
    Partitions {
        partitions: &'s [crate::graph::NodeScanRange],
        chunk_size: usize,
        cursor: &'s AtomicUsize,
        abort: &'s AtomicBool,
    },
    SerialIds {
        ids: &'s [NodeId],
        prior_lids: &'s [Option<relate_names::LabelId>],
        count_reads: bool,
        halted: &'s AtomicBool,
    },
}

impl MorselSource<'_> {
    /// Pull morsels until exhausted, aborted, or `on_batch` returns
    /// `ControlFlow::Break(())` or `Err`.
    pub(crate) fn for_each_batch(
        &self,
        worker_graph: &ExecGraph<'_>,
        mut on_batch: impl FnMut(&[NodeId]) -> Result<ControlFlow<()>>,
    ) -> Result<()> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (worker_graph, &mut on_batch);
            Ok(())
        }
        #[cfg(not(target_arch = "wasm32"))]
        match self.kind {
            MorselSourceKind::Ids {
                ids,
                prior_lids,
                chunk_size,
                count_reads,
                cursor,
                abort,
            } => {
                let step = chunk_size.clamp(1, BATCH_ROWS);
                let num_chunks = ids.len().div_ceil(step);
                let mut dedup_buf = if prior_lids.is_empty() {
                    Vec::new()
                } else {
                    Vec::with_capacity(step)
                };
                while let Some(idx) = next_chunk(cursor, num_chunks, abort, worker_graph)? {
                    let start = idx * step;
                    let end = (start + step).min(ids.len());
                    let raw_batch = &ids[start..end];
                    let batch = if prior_lids.is_empty() {
                        if count_reads {
                            crate::ctx::count_node_reads(raw_batch.len() as u64);
                        }
                        raw_batch
                    } else {
                        if !dedup_prior_labels(
                            worker_graph,
                            raw_batch,
                            prior_lids,
                            &mut dedup_buf,
                            count_reads,
                        ) {
                            continue;
                        }
                        &dedup_buf
                    };
                    if let ControlFlow::Break(()) = on_batch(batch)? {
                        abort.store(true, Ordering::Relaxed);
                        break;
                    }
                }
                Ok(())
            }
            MorselSourceKind::Partitions {
                partitions,
                chunk_size,
                cursor,
                abort,
            } => {
                let step = chunk_size.clamp(1, BATCH_ROWS);
                while let Some(idx) = next_chunk(cursor, partitions.len(), abort, worker_graph)? {
                    let part = partitions[idx];
                    worker_graph.for_each_node_chunk_in_range(part, step, None, |chunk| {
                        if abort.load(Ordering::Relaxed) {
                            return Ok(ControlFlow::Break(()));
                        }
                        worker_graph.check_cancelled()?;
                        crate::ctx::count_node_reads(chunk.len() as u64);
                        match on_batch(chunk)? {
                            ControlFlow::Continue(()) => Ok(ControlFlow::Continue(())),
                            ControlFlow::Break(()) => {
                                abort.store(true, Ordering::Relaxed);
                                Ok(ControlFlow::Break(()))
                            }
                        }
                    })?;
                }
                Ok(())
            }
            MorselSourceKind::SerialIds {
                ids,
                prior_lids,
                count_reads,
                halted,
            } => {
                if prior_lids.is_empty() {
                    for batch in ids.chunks(BATCH_ROWS) {
                        worker_graph.cancel_tick()?;
                        if count_reads {
                            crate::ctx::count_node_reads(batch.len() as u64);
                        }
                        if let ControlFlow::Break(()) = on_batch(batch)? {
                            halted.store(true, Ordering::Relaxed);
                            break;
                        }
                    }
                } else {
                    let mut buf = Vec::with_capacity(BATCH_ROWS);
                    for raw_batch in ids.chunks(BATCH_ROWS) {
                        worker_graph.cancel_tick()?;
                        if !dedup_prior_labels(
                            worker_graph,
                            raw_batch,
                            prior_lids,
                            &mut buf,
                            count_reads,
                        ) {
                            continue;
                        }
                        if let ControlFlow::Break(()) = on_batch(&buf)? {
                            halted.store(true, Ordering::Relaxed);
                            break;
                        }
                    }
                }
                Ok(())
            }
        }
    }
}

/// Lock-free work-stealing source of fixed-size slices handed to each worker
/// inside [`run_chunks_parallel`].
pub(crate) struct ChunkSource<'s, T> {
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) items: &'s [T],
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) chunk_size: usize,
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) cursor: &'s AtomicUsize,
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) abort: &'s AtomicBool,
    #[cfg(target_arch = "wasm32")]
    _marker: std::marker::PhantomData<&'s [T]>,
}

impl<T> ChunkSource<'_, T> {
    /// Pull fixed-size chunks until exhausted, aborted, or cancelled.
    pub(crate) fn for_each_chunk(
        &self,
        worker_graph: &ExecGraph<'_>,
        mut on_chunk: impl FnMut(&[T]) -> Result<()>,
    ) -> Result<()> {
        self.for_each_chunk_indexed(worker_graph, |_idx, _start, chunk| on_chunk(chunk))
    }

    /// [`Self::for_each_chunk`] also handing the chunk's index and its
    /// absolute start offset in the item slice — for work that keys its
    /// output by chunk (the fulltext corpus build's document-order merge,
    /// ADR-0832) instead of re-deriving either.
    pub(crate) fn for_each_chunk_indexed(
        &self,
        worker_graph: &ExecGraph<'_>,
        mut on_chunk: impl FnMut(usize, usize, &[T]) -> Result<()>,
    ) -> Result<()> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (worker_graph, &mut on_chunk);
            Ok(())
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let num_chunks = self.items.len().div_ceil(self.chunk_size);
            while let Some(idx) = next_chunk(self.cursor, num_chunks, self.abort, worker_graph)? {
                let start = idx * self.chunk_size;
                let end = (start + self.chunk_size).min(self.items.len());
                on_chunk(idx, start, &self.items[start..end])?;
            }
            Ok(())
        }
    }
}

/// Concrete exhaustive batch source adapting either a parallel worker's
/// [`MorselSource`] or a serial [`crate::pattern_walk::CandidateStream`] to
/// a total `on_batch` callback (no early-break channel).
pub(crate) enum BatchSource<'a> {
    Parallel(&'a MorselSource<'a>),
    Serial(&'a crate::pattern_walk::CandidateStream),
}

impl BatchSource<'_> {
    pub(crate) fn for_each_batch(
        &self,
        graph: &ExecGraph<'_>,
        mut on_batch: impl FnMut(&[NodeId]) -> Result<()>,
    ) -> Result<()> {
        match self {
            Self::Parallel(source) => source.for_each_batch(graph, |b| {
                on_batch(b)?;
                Ok(ControlFlow::Continue(()))
            }),
            Self::Serial(stream) => stream.for_each_batch(graph, BATCH_ROWS, |b| {
                on_batch(b)?;
                Ok(ControlFlow::Continue(()))
            }),
        }
    }
}
