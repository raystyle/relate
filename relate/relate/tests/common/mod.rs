//! Helpers shared across the `relate` integration-test crates (each
//! file directly under `tests/` is its own crate; this module holds the
//! general-purpose helpers they share, and one submodule per family, each
//! described by its own header). Callers name the submodule
//! (`common::store::opts`); nothing is re-exported here.
//!
//! Each including test crate uses a different subset of these helpers, so
//! the ones it does not use would warn as dead code — allow it module-wide.
#![allow(dead_code)]

pub mod builtin_arguments;
pub mod bundle_bytes;
pub mod cancel;
pub mod ce_errors;
pub mod checkpoint;
pub mod companion;
pub mod deny_list;
pub mod env_seam;
pub mod exists_matrix;
pub mod fixtures;
pub mod fulltext;
pub mod load_csv;
pub mod namespace;
pub mod ontology;
pub mod plan;
pub mod rows;
pub mod show_variants;
pub mod store;
pub mod tracking_codec;
pub mod values;
pub mod vault;
pub mod vector;
pub mod vector_cancel;
