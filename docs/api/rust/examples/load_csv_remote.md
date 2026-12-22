# Example: a host-supplied fetcher for http(s) `LOAD CSV`

Run the [compiled Rust example](../../../../relate/relate/examples/load_csv_remote.rs)
from the repository root:

```bash
cargo run -p relate --example load_csv_remote
```

It shows that an `https` source is denied on a default open
(`LOAD CSV remote sources are not enabled`), then opens an in-memory database
with `OpenOptions { load_csv_remote: Some(Arc::new(fetcher)), ..Default::default() }`
and reads three rows through a stub `CsvRemote`. A real fetcher issues a
bounded GET, stops reading at `max_bytes + 1` bytes, bounds its own time and
chooses its own redirect policy; the engine re-checks the length and the
encoding itself. The fetcher is a separate capability: it enables no local
file access, and the local root enables no URL (ADR-0723).
