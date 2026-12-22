//! The segment-rotation cluster (ADR-0020): the close-and-swap tail
//! every rotation shares, with one durability barrier per group flush
//! (ADR-0077); the ontology-op rotation that keeps every ontology
//! record in an `MDBWAL04` segment (ADR-0120 §4); and the
//! trimmed-active rotation that keeps a trimmed segment from regrowing
//! under the same id.

use relate_core::{Error, Result};

use super::scan::{open_append, segment_path, write_magic};
use super::{BarrierMode, ClosedSegment, SegmentHigh, Wal, MAGIC};

#[derive(Clone, Copy)]
enum RotationSync {
    Barrier,
    Relaxed,
}

impl RotationSync {
    fn syncs_old_segment(self) -> bool {
        matches!(self, Self::Barrier)
    }

    fn syncs_new_magic(self) -> bool {
        matches!(self, Self::Barrier)
    }
}

impl Wal {
    /// Close the open segment so a checkpoint can dump `lsn <=` this return value.
    pub fn rotate(&mut self) -> Result<u64> {
        self.rotate_inner(RotationSync::Barrier)
    }

    /// Rotate without issuing a durability barrier on either WAL segment.
    pub fn rotate_relaxed(&mut self) -> Result<u64> {
        self.rotate_inner(RotationSync::Relaxed)
    }

    pub(super) fn rotate_away_from_trimmed_active(&mut self) -> Result<()> {
        if self.commits > 0 {
            self.rotate()?;
            return Ok(());
        }
        self.ensure_writable()?;
        self.swap_to_fresh_segment(RotationSync::Barrier)
    }

    pub(super) fn rotate_to_admitting_magic(&mut self, ontology_op: bool) -> Result<()> {
        self.ensure_writable()?;
        if ontology_op {
            self.set_ontology_held(true);
        }
        self.close_active_segment(RotationSync::Barrier)
    }

    fn record_barrier(&mut self, issued: bool) {
        #[cfg(test)]
        if issued {
            self.barrier_calls += 1;
        }
        #[cfg(not(test))]
        let _ = issued;
    }

    fn close_active_segment(&mut self, sync: RotationSync) -> Result<()> {
        let (closed_id, barrier_issued) = {
            let w = self.state.active_writable_mut()?;
            let issued = if sync.syncs_old_segment() {
                w.ensure_durable(BarrierMode::IfNeeded)?
            } else {
                false
            };
            (w.seg_id, issued)
        };
        self.record_barrier(barrier_issued);
        // `self.commits > 0` is the live spelling of the scan's
        // `scan.hint.is_some()`: a segment that delivered no frames has no
        // high-water mark.
        let closed = ClosedSegment {
            seg_id: closed_id,
            high: (self.commits > 0).then_some(SegmentHigh {
                max_lsn: self.lsn,
                commit_ts: self.last_commit_ts,
            }),
        };
        self.swap_to_fresh_segment(sync)?;
        self.state.active_writable_mut()?.source.closed.push(closed);
        self.commits = 0;
        Ok(())
    }

    fn swap_to_fresh_segment(&mut self, sync: RotationSync) -> Result<()> {
        let magic = self.new_segment_magic;
        let w = self.state.active_writable_mut()?;
        let next_id = match w.seg_id.checked_add(1) {
            Some(id) => id,
            None => {
                w.poison();
                return Err(Error::storage("WAL segment ID overflow"));
            }
        };
        let path = segment_path(&w.source.prefix, next_id);
        let sync_new = sync.syncs_new_magic();
        let next = match write_magic(&*w.source.vfs, &path, magic.bytes(), sync_new)
            .and_then(|()| open_append(&*w.source.vfs, &path))
        {
            Ok(next) => next,
            Err(e) => {
                w.poison();
                return Err(e);
            }
        };
        w.install_segment(next_id, next, magic, sync_new)?;
        self.bytes = MAGIC.len() as u64;
        Ok(())
    }

    fn rotate_inner(&mut self, sync: RotationSync) -> Result<u64> {
        self.ensure_writable()?;
        if self.commits > 0 {
            self.close_active_segment(sync)?;
        }
        Ok(self.checkpoint_pin().0)
    }
}
