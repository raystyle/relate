//! The fake slot pool both test modules build on: an in-memory
//! [`SyncSlot`] stand-in per OPFS slot, wrapped as the [`Pool`] the
//! native OPFS pins and the wasm32 bindings pins (through a prepared
//! VFS) drive — sibling-shared test infrastructure, so it lives in its
//! own module beside the pins (AGENTS.md's layering rule), not inside
//! either consumer's test file.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use relate::Error;

use super::slot::SyncSlot;
use super::vfs::OpfsVfs;

pub(crate) struct MemSlot {
    data: Mutex<Vec<u8>>,
    fail_flush: AtomicBool,
}

impl MemSlot {
    fn new() -> Self {
        Self {
            data: Mutex::new(Vec::new()),
            fail_flush: AtomicBool::new(false),
        }
    }

    /// The backing's guard, the one spelling of the poison-recovery
    /// acquisition — a poisoned slot is still read and written rather
    /// than stranding the pool over a panicked test.
    fn data(&self) -> std::sync::MutexGuard<'_, Vec<u8>> {
        self.data.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Refuse this slot's `flush` from now on — the catalog-slot
    /// spelling the OPFS pins use directly (`pool.catalog.fail_flush()`)
    /// and the pool seams build on.
    pub(crate) fn fail_flush(&self) {
        self.fail_flush.store(true, Ordering::Relaxed);
    }

    #[cfg(all(test, target_arch = "wasm32"))]
    fn heal_flush(&self) {
        self.fail_flush.store(false, Ordering::Relaxed);
    }
}

impl SyncSlot for MemSlot {
    fn read_at(&self, at: u64, buf: &mut [u8]) -> relate::Result<usize> {
        let data = self.data();
        let start = slot_offset(at)?;
        if start >= data.len() || buf.is_empty() {
            return Ok(0);
        }
        let n = buf.len().min(data.len() - start);
        buf[..n].copy_from_slice(&data[start..start + n]);
        Ok(n)
    }

    fn write_at(&self, at: u64, buf: &[u8]) -> relate::Result<()> {
        let mut data = self.data();
        let start = slot_offset(at)?;
        let end = start
            .checked_add(buf.len())
            .ok_or_else(|| Error::storage(SLOT_OFFSET_PAST))?;
        if end > data.len() {
            data.resize(end, 0);
        }
        data[start..end].copy_from_slice(buf);
        Ok(())
    }

    fn flush(&self) -> relate::Result<()> {
        if self.fail_flush.load(Ordering::Relaxed) {
            Err(Error::storage("flush failed"))
        } else {
            Ok(())
        }
    }

    fn size(&self) -> relate::Result<u64> {
        Ok(self.data().len() as u64)
    }

    fn truncate(&self, len: u64) -> relate::Result<()> {
        let len = slot_offset(len)?;
        self.data().resize(len, 0);
        Ok(())
    }
}

/// The one refusal an engine-supplied offset that cannot index the
/// in-memory backing raises — the fake's spelling of the checked offset
/// narrowing every real in-memory backing runs.
const SLOT_OFFSET_PAST: &str = "offset past the fake slot's addressable length";

/// The checked `u64 → usize` admission for an offset into the backing,
/// the in-memory analogue of the container bytes form's narrowing.
fn slot_offset(at: u64) -> relate::Result<usize> {
    usize::try_from(at).map_err(|_| Error::storage(SLOT_OFFSET_PAST))
}

pub(crate) struct Pool {
    pub(crate) catalog: Arc<MemSlot>,
    pub(crate) slots: Vec<Arc<MemSlot>>,
}

impl Pool {
    pub(crate) fn new(n: usize) -> Self {
        assert!(n > 0, "a slot pool is never empty");
        Self {
            catalog: Arc::new(MemSlot::new()),
            slots: (0..n).map(|_| Arc::new(MemSlot::new())).collect(),
        }
    }

    pub(crate) fn open(&self) -> OpfsVfs {
        let files = self
            .slots
            .iter()
            .map(|slot| Box::new(SharedSlot(Arc::clone(slot))) as Box<dyn SyncSlot>)
            .collect();
        OpfsVfs::open_slots(Box::new(SharedSlot(Arc::clone(&self.catalog))), files).unwrap()
    }
}

/// Test seam for the failed-reset pin in bindings.rs: refuse the flush
/// of an untouched slot, so the OPFS wipe — which truncates and
/// flushes every slot, used or free — fails while the live store's
/// files stay untouched. Gated to the wasm32 test build, where its
/// consumer (the bindings module and its pins) compiles.
#[cfg(all(test, target_arch = "wasm32"))]
impl Pool {
    pub(crate) fn fail_wipe(&self) {
        self.slots
            .last()
            .expect("a slot pool is never empty")
            .fail_flush();
    }

    /// The seam's every-slot spelling: the whole pool refuses flushes,
    /// so whichever slot a publish touches first fails it.
    pub(crate) fn fail_all_flushes(&self) {
        for slot in &self.slots {
            slot.fail_flush();
        }
    }

    /// The seam's recovery half: a pool the failure emptied is reusable
    /// once its slots flush again.
    pub(crate) fn heal_all_flushes(&self) {
        for slot in &self.slots {
            slot.heal_flush();
        }
    }
}

struct SharedSlot(Arc<MemSlot>);

impl SyncSlot for SharedSlot {
    fn read_at(&self, at: u64, buf: &mut [u8]) -> relate::Result<usize> {
        self.0.read_at(at, buf)
    }
    fn write_at(&self, at: u64, buf: &[u8]) -> relate::Result<()> {
        self.0.write_at(at, buf)
    }
    fn flush(&self) -> relate::Result<()> {
        self.0.flush()
    }
    fn size(&self) -> relate::Result<u64> {
        self.0.size()
    }
    fn truncate(&self, len: u64) -> relate::Result<()> {
        self.0.truncate(len)
    }
}
