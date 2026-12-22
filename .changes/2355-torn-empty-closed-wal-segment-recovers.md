### Fixed

- A store that crashed across snapshot-mode (relaxed) WAL rotations and
  lost a closed segment's unbarriered header now opens and recovers the
  durable commits instead of failing with `truncated WAL magic`.
