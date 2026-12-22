# Async-host example

Run with `cargo run -p relate --example async_host`.

The `relate` crate is synchronous: it has no async API and links no async
runtime, so a statement (and the fsync behind a write) blocks the thread that
runs it. An async host keeps its executor threads free by running each
statement on a blocking thread and awaiting the answer.

The example moves a `Connection` into a spawned thread, runs one statement,
and returns the connection with the result through the thread's `JoinHandle` — one
statement runs on a connection at a time, and a dropped handle just
detaches the thread and discards the answer. Under Tokio the same closure goes to
`tokio::task::spawn_blocking(move || …)` and the returned `JoinHandle` is
awaited in place of `join`; the example itself links no runtime,
so it compiles in CI with the crate's own dependencies.

The statement is not interruptible from the host's side by dropping the
future: use `query_with_params_cancellable` with a `CancelToken` clone to
stop it (ADR-0111).
