### Notes

- The 33 workspace crates that contain no `unsafe` now carry `#![forbid(unsafe_code)]` in every target root, and the workspace denies `unsafe_op_in_unsafe_fn`; `cargo xtask check-unsafe` (ADR-0959) fails a crate that could carry the forbid and does not.
