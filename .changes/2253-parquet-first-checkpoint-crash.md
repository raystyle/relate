### Fixed

- In the Parquet snapshot codec, writing the very first checkpoint now lazily publishes an initial empty anchor `manifest.json` right before writing the first shard or ontology object. A crash occurring after shard parts or ontology objects are durable but before the generation-1 manifest rename no longer fails closed with a damaged store error when the WAL is intact, while deleted manifests continue to fail closed.
