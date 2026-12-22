//! The graph entity values — [`Node`], [`Relationship`] and [`Path`] — with
//! their accessors and logical-size accounting, split out of `value/mod.rs`
//! the way `point` and `depth` split before them (ADR-0903).

use std::ops::ControlFlow;
use std::sync::Arc;

use crate::{NodeId, RelId};

use super::*;

#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub id: NodeId,
    pub(super) labels: Arc<Vec<String>>,
    pub(super) properties: Arc<PropertyMap>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Relationship {
    pub id: RelId,
    pub start: NodeId,
    pub end: NodeId,
    pub(super) rel_type: String,
    pub(super) properties: Arc<PropertyMap>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Path {
    pub nodes: Vec<Node>,
    pub rels: Vec<Relationship>,
}

/// The logical size (ADR-0042) `add` sums for one entity standing alone,
/// as the value holding it counts it.
fn entity_logical_bytes(
    add: impl FnOnce(&mut u64, u64, u32, &mut ExpansionMemo) -> ControlFlow<()>,
) -> u64 {
    let mut total = 0;
    let next = next_depth(0).expect("one container is within the ADR-0462 depth cap");
    let flow = add(&mut total, u64::MAX, next, &mut ExpansionMemo::off());
    debug_assert!(flow.is_continue(), "an entity's logical bytes broke");
    total
}

impl Node {
    /// Build a node from its identifier, labels and properties.
    pub fn new(id: NodeId, labels: Arc<Vec<String>>, properties: Arc<PropertyMap>) -> Self {
        Self {
            id,
            labels,
            properties,
        }
    }

    /// The node's labels.
    pub fn labels(&self) -> &[String] {
        &self.labels
    }

    /// The shared label list, for callers that clone the handle rather than
    /// the strings.
    pub fn labels_arc(&self) -> &Arc<Vec<String>> {
        &self.labels
    }

    /// The shared label list, mutably, for in-place copy-on-write edits.
    pub fn labels_arc_mut(&mut self) -> &mut Arc<Vec<String>> {
        &mut self.labels
    }

    /// The node's properties.
    pub fn properties(&self) -> &PropertyMap {
        &self.properties
    }

    /// The shared property map, for callers that clone the handle rather
    /// than the map.
    pub fn properties_arc(&self) -> &Arc<PropertyMap> {
        &self.properties
    }

    /// The shared property map, mutably, for in-place copy-on-write edits.
    pub fn properties_arc_mut(&mut self) -> &mut Arc<PropertyMap> {
        &mut self.properties
    }

    /// Consume the node, yielding its shared property map without a
    /// refcount bump.
    pub fn into_properties(self) -> Arc<PropertyMap> {
        self.properties
    }

    /// Documented logical size (ADR-0042) — its labels and properties,
    /// exactly as a [`Value::Node`] holding it counts them.
    pub fn logical_bytes(&self) -> u64 {
        entity_logical_bytes(|acc, budget, depth, memo| {
            add_node_bytes(self, acc, budget, depth, memo)
        })
    }

    pub fn to_cypher_literal(&self) -> String {
        self.to_cypher_literal_at(0)
    }

    /// [`Node::to_cypher_literal`] with the ADR-0462 `depth` (the number of
    /// containers enclosing this node).
    pub(super) fn to_cypher_literal_at(&self, depth: u32) -> String {
        let Some(next) = next_depth(depth) else {
            return DEPTH_LIMIT_MARKER.into();
        };
        let labels: String = self.labels.iter().map(|l| format!(":{l}")).collect();
        let props = props_suffix(&self.properties, next);
        format!("({labels}{props})")
    }
}

impl Relationship {
    /// Build a relationship from its identifier, endpoints, type and
    /// properties.
    pub fn new(
        id: RelId,
        start: NodeId,
        end: NodeId,
        rel_type: String,
        properties: Arc<PropertyMap>,
    ) -> Self {
        Self {
            id,
            start,
            end,
            rel_type,
            properties,
        }
    }

    /// The relationship's type.
    pub fn rel_type(&self) -> &str {
        &self.rel_type
    }

    /// The relationship's properties.
    pub fn properties(&self) -> &PropertyMap {
        &self.properties
    }

    /// The shared property map, for callers that clone the handle rather
    /// than the map.
    pub fn properties_arc(&self) -> &Arc<PropertyMap> {
        &self.properties
    }

    /// The shared property map, mutably, for in-place copy-on-write edits.
    pub fn properties_arc_mut(&mut self) -> &mut Arc<PropertyMap> {
        &mut self.properties
    }

    /// Consume the relationship, yielding its shared property map without
    /// a refcount bump.
    pub fn into_properties(self) -> Arc<PropertyMap> {
        self.properties
    }

    /// Documented logical size (ADR-0042) — its type and properties,
    /// exactly as a [`Value::Relationship`] holding it counts them.
    pub fn logical_bytes(&self) -> u64 {
        entity_logical_bytes(|acc, budget, depth, memo| {
            add_rel_bytes(self, acc, budget, depth, memo)
        })
    }

    pub fn to_cypher_literal(&self) -> String {
        self.to_cypher_literal_at(0)
    }

    /// [`Relationship::to_cypher_literal`] with the ADR-0462 `depth`.
    pub(super) fn to_cypher_literal_at(&self, depth: u32) -> String {
        let Some(next) = next_depth(depth) else {
            return DEPTH_LIMIT_MARKER.into();
        };
        let props = props_suffix(&self.properties, next);
        format!("[:{}{}]", self.rel_type, props)
    }
}

impl Path {
    pub fn to_cypher_literal(&self) -> String {
        self.to_cypher_literal_at(0)
    }

    /// [`Path::to_cypher_literal`] with the ADR-0462 `depth`.
    pub(super) fn to_cypher_literal_at(&self, depth: u32) -> String {
        // The path itself is the container (`depth + 1`); its embedded
        // entities are not an extra level, so they get `depth`.
        if next_depth(depth).is_none() {
            return DEPTH_LIMIT_MARKER.into();
        }
        format!(
            "<{}>",
            self.walk(
                |n| n.to_cypher_literal_at(depth),
                |r, current| directed(direction_arrows(r, current), r.to_cypher_literal_at(depth))
            )
        )
    }

    /// The CIP-271 `toString()` form of a path: no enclosing `<…>` and no
    /// properties — the same label-only / type-only element rendering a
    /// standalone node or relationship gets (Neo4j 2026.10.1 renders
    /// `toString(path)` as `(:A)-[:FIRST]->(:B)<-[:SECOND]-(:C)`). The
    /// display walk renders no properties, so nothing recurses and no
    /// depth budget applies — the literal twin's guard bounds its own
    /// property-rendering recursion, not this walk.
    pub(super) fn display_string(&self) -> String {
        self.walk(node_display, |r, current| {
            directed(direction_arrows(r, current), relationship_display(r))
        })
    }

    /// The path's element chain — one node then, if the path continues
    /// past it, the relationship traversed from it. `node` renders one
    /// node; `rel` renders one relationship and receives the current
    /// node's id, the one bit of direction that is always defined: the
    /// literal and display walks compose their [`direction_arrows`] from
    /// it, the pretty walk ignores it for its self-dashed form.
    ///
    /// The shape — a path is nothing, or a node followed by
    /// node–relationship–node links — is a **debug** assertion: the
    /// engine's own constructors always produce it (a violation is an
    /// engine bug and fails loudly in debug and test builds), while
    /// `Path`'s public fields let a foreign value (a wire decoder, an
    /// external binding) carry any shape — and rendering is infallible,
    /// so a malformed foreign path renders its well-formed prefix
    /// instead of panicking the library.
    pub(super) fn walk(
        &self,
        node: impl Fn(&Node) -> String,
        rel: impl Fn(&Relationship, NodeId) -> String,
    ) -> String {
        debug_assert!(
            self.nodes.len() == self.rels.len() + 1
                || (self.nodes.is_empty() && self.rels.is_empty()),
            "a path is a node, then node-relationship-node links - or empty"
        );
        let mut s = String::new();
        if let Some(first) = self.nodes.first() {
            s.push_str(&node(first));
            for (i, r) in self.rels.iter().enumerate() {
                let (Some(current), Some(next)) = (self.nodes.get(i), self.nodes.get(i + 1)) else {
                    // A relationship beyond the nodes it connects — the
                    // malformed shape the debug assertion above names.
                    break;
                };
                s.push_str(&rel(r, current.id));
                s.push_str(&node(next));
            }
        }
        s
    }
}
