### Notes

- `cargo xtask shape` is a new CI lint gate (ADR-0958): a file-length ratchet (no `.rs` file over 1000 lines, with one shrink-only allowlist for the existing offenders) and a double-public-path check (a `pub mod` that is also re-exported). Run it locally with `cargo xtask shape --base origin/main`.
