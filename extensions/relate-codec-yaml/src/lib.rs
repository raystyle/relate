//! A span kit for folder codec children that read YAML or JSON
//! (ADR-0834, ADR-0837): parse a document into a tree whose every node
//! knows its byte range, type its scalars, render values back in their
//! original style, and edit the text by byte ranges so everything
//! untouched stays byte-identical.
//!
//! [`Splices`] are raw byte-range edits over any text; [`Edits`] lay a
//! document's grammar over them. [`Syntax`] selects that grammar for
//! rendering and edits: JSON writes strings double-quoted, refuses
//! non-finite floats, and edits its (always inline) objects and arrays
//! comma-aware.

#![forbid(unsafe_code)]

mod edit;
mod render;
mod splice;
mod text;
mod yaml;

pub use edit::{Edits, ListItem};
pub use relate_markdown::yaml_scalar::Context;
pub use render::inline;
pub use splice::Splices;
pub use yaml::{parse, MapEntry, Node};

/// The grammar a document is written back in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Syntax {
    /// Keeps a token's own string style; spells non-finite floats `.inf`
    /// and `.nan`.
    Yaml,
    /// Double-quotes every string; holds no non-finite float.
    Json,
}

#[cfg(test)]
mod tests;
