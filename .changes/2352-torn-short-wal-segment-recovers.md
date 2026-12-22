### Fixed

- A store whose newest WAL segment was cut between creation and its
  header write — a crash during store creation, or after its
  predecessors were checkpointed — now opens and recovers the durable
  state instead of failing with `truncated WAL magic`.
