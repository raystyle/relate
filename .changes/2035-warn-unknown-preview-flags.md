### Changed

- Unknown preview feature flags now emit a warning and are ignored instead of
  failing to open or parse, consistently across `relate.yaml`, `--preview`,
  `RELATE_PREVIEW`, Rust (`PreviewFeatures::parse*` now returns
  `ParsedPreview`), Python (`preview=`), and WASM (`preview`), while valid
  preview feature names in the same list still take effect (ADR-0931).
