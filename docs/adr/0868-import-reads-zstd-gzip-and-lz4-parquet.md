---
type: adr
area: cli
claim: 2626eb6cb100254435b143d3d67788bff1ea2ad6
date: 2026-12-10
name: 0868-import-reads-zstd-gzip-and-lz4-parquet
status: accepted
tags:
  - import
  - dependencies
title: relate import reads zstd, gzip and lz4 Parquet, with the C zstd library
REFERENCES:
  - "[[adr/0724-bulk-import-command]]"
  - "[[adr/0553-wide-columns-are-the-parquet-checkpoint-format]]"
---

# ADR-0868: relate import reads zstd, gzip and lz4 Parquet, with the C zstd library

## Context

The workspace pins `parquet` with the `snap` codec only. A zstd-compressed
file fails at the first read with `Disabled feature at compile time: zstd`.
polars writes zstd by default, so many of the Parquet files people bring to
`relate import` ([ADR-0724](./0724-bulk-import-command.md)) cannot be read; a
generator had to re-encode its output to snappy first. Gzip and lz4 files fail
the same way.

## Decision

1. **Enable the `parquet` crate's `zstd`, `lz4` and `flate2` codecs.**
   Together with snappy, the import reads uncompressed, snappy, zstd, gzip and
   lz4 (raw) files. Brotli and LZO stay unsupported and are refused at the
   first read.

2. **zstd is the C library.** The crate's `zstd` feature wraps libzstd; its
   `zstd-sys` builds one C library with the `cc` crate. That is a native build
   step in an engine-group dependency tree (R6), accepted: it is a single small
   library and every supported target has a C toolchain in CI. Gzip uses
   `flate2`'s pure-Rust backend and lz4 uses `lz4_flex`, so neither adds a
   native build. wasm is unaffected: the Parquet codec is not built for
   `wasm32`.

3. **Decode and encode both compile; the checkpoint writer's codec does not
   change.** Checkpoints keep writing snappy. Only reading changes.

## Consequences

- Release binaries grow by about 0.6 MB (1.5%).
- Licensing is unchanged: Relate stays Apache-2.0. The new crates are
  permissive: `zstd`, `zstd-safe` and `zstd-sys` (with the bundled libzstd,
  taken under its BSD option) are BSD-3-Clause and BSD-2-Clause, `lz4_flex`
  is MIT, `flate2` and `miniz_oxide` are MIT or Apache-2.0. The BSD notice
  duty rides `THIRDPARTY-NOTICES.md`, regenerated in this change, and the
  `deny.toml` license policy passes for all four shipped manifests.
- A pure-Rust zstd (`ruzstd`, `libzstd-rs-sys`) is the alternative to revisit:
  `parquet` has no pluggable codec, so `ruzstd` cannot be used without an
  upstream change, and `libzstd-rs-sys` is a first release whose C-API shim is
  not yet wired into the `zstd` crate. Swapping it in later is a dependency
  change only, with no format or behavior effect.
- Tests: one import under every supported codec produces the same store.
