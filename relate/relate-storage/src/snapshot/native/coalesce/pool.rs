//! The bounded worker pool the checkpoint writes its planned files on
//! (ADR-0844).

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;

/// The most workers one checkpoint write uses.
const MAX_WORKERS: usize = 8;

/// The pool width: the machine's cores, capped. Unit tests count rows
/// through thread-local meters, so a test runs inline unless it opts in
/// with [`with_pool_width`].
fn worker_count() -> usize {
    // Tests run inline unless they state a width.
    #[cfg(test)]
    return TEST_WIDTH
        .with(std::cell::Cell::get)
        .map_or(1, |width| width.min(MAX_WORKERS));
    // A target without threads (wasm) writes inline.
    #[cfg(all(not(test), target_arch = "wasm32"))]
    return 1;
    #[cfg(all(not(test), not(target_arch = "wasm32")))]
    return std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(MAX_WORKERS);
}

#[cfg(test)]
thread_local! {
    static TEST_WIDTH: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// Run `f` with the pool `width` wide for this thread's checkpoints,
/// whatever the machine's cores; the previous width is restored even when
/// `f` panics.
#[cfg(test)]
pub(in crate::snapshot::native) fn with_pool_width<R>(width: usize, f: impl FnOnce() -> R) -> R {
    struct Restore(Option<usize>);
    impl Drop for Restore {
        fn drop(&mut self) {
            TEST_WIDTH.with(|w| w.set(self.0));
        }
    }
    let _restore = Restore(TEST_WIDTH.with(|w| w.replace(Some(width))));
    f()
}

/// Run `work(0..count)` on at most `min(cores, MAX_WORKERS)` threads and
/// return the results in index order. Tasks are claimed in increasing
/// index order and a failure stops new claims, so every task below the
/// first failing index has run: the earliest `Err` in the returned list is
/// the same whatever the schedule. A task after the stop is `None`. One
/// worker, or one task, runs inline.
pub(super) fn map_ordered<T: Send, E: Send>(
    count: usize,
    work: impl Fn(usize) -> Result<T, E> + Sync,
) -> Vec<Option<Result<T, E>>> {
    let workers = worker_count().min(count);
    let slots: Vec<Mutex<Option<Result<T, E>>>> = (0..count).map(|_| Mutex::new(None)).collect();
    let next = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);
    let run = || loop {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let index = next.fetch_add(1, Ordering::Relaxed);
        if index >= count {
            return;
        }
        let result = work(index);
        if result.is_err() {
            stop.store(true, Ordering::Relaxed);
        }
        *slots[index].lock().unwrap_or_else(|e| e.into_inner()) = Some(result);
    };
    if workers <= 1 {
        run();
    } else {
        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(run);
            }
        });
    }
    slots
        .into_iter()
        .map(|slot| slot.into_inner().unwrap_or_else(|e| e.into_inner()))
        .collect()
}

/// [`map_ordered`] for work that cannot fail: every result, in index order.
/// No task fails, so none is skipped.
pub(super) fn map_all<T: Send>(count: usize, work: impl Fn(usize) -> T + Sync) -> Vec<T> {
    map_ordered(count, |index| {
        Ok::<_, std::convert::Infallible>(work(index))
    })
    .into_iter()
    .map(|slot| {
        slot.expect("only a failure stops the pool, and no task fails")
            .unwrap_or_else(|never| match never {})
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::{map_all, map_ordered, with_pool_width};

    #[test]
    fn results_come_back_in_index_order() {
        let out = with_pool_width(4, || map_ordered(50, |i| Ok::<_, ()>(i * 2)));
        assert_eq!(
            out.into_iter()
                .map(|r| r.unwrap().unwrap())
                .collect::<Vec<_>>(),
            (0..50).map(|i| i * 2).collect::<Vec<_>>()
        );
    }

    #[test]
    fn the_earliest_failure_is_reported_and_stops_the_rest() {
        let out = with_pool_width(4, || {
            map_ordered(200, |i| if i == 7 { Err(i) } else { Ok(i) })
        });
        let first = out.iter().position(|r| matches!(r, Some(Err(_)))).unwrap();
        assert_eq!(first, 7);
        // Every task below the failure ran.
        assert!(out[..7].iter().all(|r| matches!(r, Some(Ok(_)))));
    }

    #[test]
    fn an_infallible_map_returns_every_result_in_order() {
        let out = with_pool_width(4, || map_all(50, |i| i * 2));
        assert_eq!(out, (0..50).map(|i| i * 2).collect::<Vec<_>>());
    }
}
