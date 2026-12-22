### Changed

- `relate import` now declares a uniqueness constraint on each id column, its
  range index the constraint's owned index (ADR-0940), so an imported store
  refuses a duplicate id and `MERGE` on the id is safe. The first open of a
  large imported store takes slightly longer while the constraint backfills;
  import time and memory are unchanged. A store imported earlier keeps its plain
  index: drop `import_<label>_<property>` and `CREATE CONSTRAINT ... IS UNIQUE`
  to upgrade it.
