### Notes

- `cargo xtask gate-change` reports gate-weakening lines in a change (ratchet
  list entries added, gate commands removed from CI, `needs:` or
  failure-swallowing edits, `EXPECTED_FAILURES`) as an advisory job summary
  in the lint job; it never fails (ADR-0977).
