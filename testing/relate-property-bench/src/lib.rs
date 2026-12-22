//! Layout benchmark for ADR-0909's packed per-node property records:
//! three candidate layouts measured over the real property data of a
//! store (or the synthetic pokec fixture). See
//! `docs/testing/property-layout-bench.md`.

#![forbid(unsafe_code)]

pub mod bench;
pub mod codec;
pub mod layout;
pub mod load;
