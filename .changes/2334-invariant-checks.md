### Notes

- Internal invariant checks in `relate-core` can now be switched off in a
  research test build behind a non-default rustc cfg (`invariant!` macro
  family, `cargo xtask check-invariants`, ADR-0983). Shipped and default
  builds keep every check; the first converted sites are the
  `presence_bits` bounds asserts.
