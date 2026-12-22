use std::collections::BTreeSet;

use relate_core::Result;

#[cfg(not(target_arch = "wasm32"))]
use super::IO_WORKER_CAP;
use super::{io_workers, virt_parent, write_temp_then_rename, FileBarrier, Vfs};

fn write_batch_serial<P: AsRef<str>>(vfs: &dyn Vfs, writes: &[(P, &[u8])]) -> Result<()> {
    for (path, bytes) in writes {
        write_temp_then_rename(vfs, path.as_ref(), FileBarrier::DurabilityBarrier, |file| {
            file.write_all(bytes)
        })?;
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
fn write_batch_entries<P: AsRef<str> + Sync>(
    vfs: &dyn Vfs,
    writes: &[(P, &[u8])],
    workers: usize,
) -> Result<()> {
    let workers = workers.clamp(1, IO_WORKER_CAP).min(writes.len());
    if workers > 1 {
        let stripe = writes.len().div_ceil(workers).max(1);
        let outcomes = std::thread::scope(|scope| {
            let handles: Vec<_> = writes
                .chunks(stripe)
                .map(|chunk| scope.spawn(move || write_batch_serial(vfs, chunk)))
                .collect();
            handles
                .into_iter()
                .map(crate::join_or_resume)
                .collect::<Vec<_>>()
        });
        for outcome in outcomes {
            outcome?;
        }
        return Ok(());
    }
    write_batch_serial(vfs, writes)
}

#[cfg(target_arch = "wasm32")]
fn write_batch_entries<P: AsRef<str> + Sync>(
    vfs: &dyn Vfs,
    writes: &[(P, &[u8])],
    _workers: usize,
) -> Result<()> {
    write_batch_serial(vfs, writes)
}

pub(super) fn atomic_write_batch_with_workers<P: AsRef<str> + Sync>(
    vfs: &dyn Vfs,
    writes: &[(P, &[u8])],
    workers: usize,
) -> Result<()> {
    if writes.is_empty() {
        return Ok(());
    }
    let parents: BTreeSet<&str> = writes
        .iter()
        .map(|(path, _)| virt_parent(path.as_ref()).unwrap_or(""))
        .collect();
    for parent in &parents {
        vfs.create_dir_all_for_atomic(parent)?;
    }
    write_batch_entries(vfs, writes, workers)?;
    for parent in &parents {
        vfs.sync_dir(parent)?;
    }
    Ok(())
}

pub(crate) fn atomic_write_batch<P: AsRef<str> + Sync>(
    vfs: &dyn Vfs,
    writes: &[(P, &[u8])],
) -> Result<()> {
    atomic_write_batch_with_workers(vfs, writes, io_workers(writes.len()))
}
