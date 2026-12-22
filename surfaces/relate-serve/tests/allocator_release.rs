//! A served process returns large transient buffers to the OS (glibc only).
//!
//! Its own test binary: the assertion is on the process's resident set, which
//! a shared binary's other tests would move.

#![cfg(all(target_os = "linux", target_env = "gnu"))]

use relate_serve::allocator::pin_mmap_threshold;
use relate_test_support::sampling::process_rss_bytes;

const CLIENTS: usize = 8;
const ROUNDS: usize = 40;
const BUFFERS_PER_ROUND: usize = 4;
const BUFFER_BYTES: usize = 8 << 20;
/// The slack a returned process may keep: thread stacks, allocator metadata.
const ALLOWED_GROWTH: u64 = 48 << 20;

/// One client's query-shaped churn: several large buffers alive at once, all
/// touched, then freed, round after round. A small allocation made after each
/// buffer stays alive (a plan, a cached row) and sits above the freed block, so
/// the heap cannot be trimmed from the top: a freed buffer that lived on the
/// heap stays resident. Returns the survivors; the caller drops them after it
/// has measured.
fn client() -> Vec<Vec<u8>> {
    let mut survivors = Vec::new();
    for _ in 0..ROUNDS {
        let mut held = Vec::with_capacity(BUFFERS_PER_ROUND);
        for fill in 0..BUFFERS_PER_ROUND as u8 {
            held.push(vec![fill; BUFFER_BYTES]);
            survivors.push(vec![0u8; 64]);
        }
        std::hint::black_box(&held);
    }
    survivors
}

#[test]
fn large_buffers_return_to_the_os_after_concurrent_clients() {
    assert!(
        std::env::var_os("MALLOC_MMAP_THRESHOLD_").is_none(),
        "the test measures the pin, not an operator override"
    );
    assert_eq!(pin_mmap_threshold(), Ok(()));

    let before = process_rss_bytes().expect("a Linux process has an RSS sample");
    let survivors: Vec<Vec<Vec<u8>>> = std::thread::scope(|scope| {
        let clients: Vec<_> = (0..CLIENTS).map(|_| scope.spawn(client)).collect();
        clients
            .into_iter()
            .map(|c| c.join().expect("a client thread panicked"))
            .collect()
    });
    let after = process_rss_bytes().expect("a Linux process has an RSS sample");
    drop(survivors);

    assert!(
        after < before + ALLOWED_GROWTH,
        "resident memory stayed at {} MiB after the clients finished (was {} MiB before)",
        after >> 20,
        before >> 20
    );
}
