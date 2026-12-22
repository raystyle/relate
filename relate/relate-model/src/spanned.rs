//! The one span carrier every AST node shares (ADR-0867): [`Spanned`] wraps a
//! node with its source range, and [`HasSpan`] reads the range off any node,
//! so a validation rule never cares which kind of node it blames.

use std::hash::{Hash, Hasher};
use std::ops::{Deref, DerefMut};

use crate::Span;

/// A source range that never takes part in equality or hashing: two nodes
/// that differ only in where they were written are the same node, which keeps
/// plan caching, normalization and AST-equality tests independent of
/// positions (the invariant ADR-0800 set for expressions).
///
/// `None` marks a synthesized node, never a fabricated range.
#[derive(Debug, Clone, Copy, Default)]
pub struct SourceSpan(pub Option<Span>);

impl PartialEq for SourceSpan {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for SourceSpan {}

impl Hash for SourceSpan {
    fn hash<H: Hasher>(&self, _: &mut H) {}
}

/// A node that knows where it was written.
pub trait HasSpan {
    /// The node's source range, or `None` for a synthesized node.
    fn span(&self) -> Option<Span>;
}

/// `node` with the source range it was parsed from. Derefs to the node;
/// equality and hashing are the node's alone.
#[derive(Debug, Clone, Copy, Default)]
pub struct Spanned<T> {
    pub node: T,
    pub span: SourceSpan,
}

impl<T> Spanned<T> {
    /// `node` located at `span` (`None`: the parser was not over statement
    /// text, see the parser's span rule).
    pub fn new(node: T, span: Option<Span>) -> Self {
        Spanned {
            node,
            span: SourceSpan(span),
        }
    }

    /// `node` with no source range: a node a builder synthesizes.
    pub fn synthetic(node: T) -> Self {
        Self::new(node, None)
    }

    /// The node, dropping its range.
    pub fn into_inner(self) -> T {
        self.node
    }
}

impl<T> HasSpan for Spanned<T> {
    fn span(&self) -> Option<Span> {
        self.span.0
    }
}

impl<T> Deref for Spanned<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.node
    }
}

impl<T> DerefMut for Spanned<T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.node
    }
}

impl<T: PartialEq> PartialEq for Spanned<T> {
    fn eq(&self, other: &Self) -> bool {
        self.node == other.node
    }
}

impl<T: Eq> Eq for Spanned<T> {}

impl<T: Hash> Hash for Spanned<T> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.node.hash(state);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::hash_map::DefaultHasher;

    fn hash_of<T: Hash>(t: &T) -> u64 {
        let mut h = DefaultHasher::new();
        t.hash(&mut h);
        h.finish()
    }

    #[test]
    fn equality_and_hash_ignore_the_span() {
        let a = Spanned::new(7, Some(Span::new(0, 1)));
        let b = Spanned::new(7, Some(Span::new(5, 9)));
        assert_eq!(a, b);
        assert_eq!(hash_of(&a), hash_of(&b));
        assert_ne!(a, Spanned::synthetic(8));
    }

    #[test]
    fn derefs_to_the_node_and_reports_its_span() {
        let a = Spanned::new(String::from("x"), Some(Span::new(2, 3)));
        assert_eq!(a.len(), 1);
        assert_eq!(a.span(), Some(Span::new(2, 3)));
        assert_eq!(Spanned::synthetic(1).span(), None);
    }
}
