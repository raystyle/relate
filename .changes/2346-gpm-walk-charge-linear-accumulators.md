### Fixed

- Quantified path patterns now share group accumulators linearly across
  repetition levels instead of copying accumulator lists at each descent,
  reducing retained accumulator memory from $O(\text{depth}^2)$ to $O(\text{depth})$.
- The GPM walk machine now charges its retained frames, neighbor buffers,
  and repetition-level trail state to the workspace ledger, refusing deep
  unbounded walks under a tight `--concurrent-logical-workspace-limit`.
