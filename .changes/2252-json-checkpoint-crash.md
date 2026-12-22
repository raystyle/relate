### Fixed

- In the JSON snapshot codec, `graph.json` now embeds `checkpoint_lsn` and `commit_ts` so its checkpoint boundary is self-describing and atomically published with the graph body. A crash occurring after `graph.json` is synced but before `manifest.json` is updated no longer leaves an unopenable store or causes WAL replay timestamp regression errors. Legacy `graph.json` files without these fields fall back cleanly to `manifest.json`.
