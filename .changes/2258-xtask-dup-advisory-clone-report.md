### Notes

- `cargo xtask dup` reports the clones of 200 or more tokens that a change
  introduced against its merge base, in the lint job's log and job summary
  (ADR-0965). It is advisory and never fails: measured precision is 35 to
  46%, and a gate waits for 60% on 30 or more judged samples.
