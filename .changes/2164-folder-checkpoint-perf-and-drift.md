### Changed

- Markdown and folder-codec checkpoints now batch file writes with
  `durability_barrier` and deduplicated directory syncs, perform 1-pass
  stat-first censuses, and run incremental markdown encoding over dirty
  nodes and affected link neighbors (ADR-0947).
- The `structured` folder codec eliminates an O(N²) line-number scan on
  kept rows, shares decoded models in commit checks, runs incremental
  readback over modified files, and caches compiled mappings and parsed
  files.
- `relate-codec/1` adds opt-in `sessionCache` support so live codec
  sessions can omit unchanged file bytes and ontology payloads by SHA-256
  digest, with automatic reset on respawn and fallback for legacy codecs.

### Fixed

- Folder-store external-edit drift errors now list the added, modified,
  and deleted paths and give accurate `.relate/wal/` recovery guidance
  when uncheckpointed writes are pending instead of advising a trapping
  close-and-reopen.
