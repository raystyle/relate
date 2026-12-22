### Notes

- A weekly CI lane (and `scripts/unchecked-invariants-lane.sh` locally) builds
  the core, executor and facade tests with the switchable invariant checks
  compiled out and fails when the failing set differs from a committed list of
  by-design failures, when a listed test stops failing, or when a test hangs.
  Research evidence, not a merge gate (ADR-0983).
