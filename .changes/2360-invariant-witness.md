### Notes

- The switchable invariant checks gained a release witness (ADR-0983):
  a build with the unchecked-invariants cfgs embeds a fixed marker, the
  release workflow scans every built artifact for it before the tag, and
  `cargo xtask check-package` refuses a build environment naming the cfg.
