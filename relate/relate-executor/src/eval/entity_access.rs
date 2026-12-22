//! The deleted-entity read policy every entity payload reader shares
//! (`n.p`, `labels()`, `type()`, `properties()`, `keys()`, `{.*}`): one
//! classification of a bound entity, and the typed refusal a deletion in
//! the current batch raises.

use relate_core::{Error, Result, Value};

use crate::graph::EntityId;
use crate::overlay::ExecGraph;

pub(crate) fn reject_deleted_access(graph: &ExecGraph<'_>, v: &Value) -> Result<()> {
    match entity_id(v) {
        Some(id) if deleted_in_batch(graph, id) => Err(deleted_access_error(id)),
        _ => Ok(()),
    }
}

/// The bound node or relationship a value names, as the graph's one
/// kind-addressed id; `None` for any other value.
fn entity_id(v: &Value) -> Option<EntityId> {
    match v {
        Value::Node(n) => Some(EntityId::Node(n.id)),
        Value::Relationship(r) => Some(EntityId::Rel(r.id)),
        _ => None,
    }
}

fn deleted_in_batch(graph: &ExecGraph<'_>, id: EntityId) -> bool {
    match id {
        EntityId::Node(id) => graph.is_deleted_node(id),
        EntityId::Rel(id) => graph.is_deleted_rel(id),
    }
}

fn committed_deleted(graph: &ExecGraph<'_>, id: EntityId) -> bool {
    match id {
        EntityId::Node(id) => graph.is_committed_deleted_node(id),
        EntityId::Rel(id) => graph.is_committed_deleted_rel(id),
    }
}

fn deleted_access_error(id: EntityId) -> Error {
    Error::deleted_entity_access(match id {
        EntityId::Node(_) => "cannot access properties of a deleted node",
        EntityId::Rel(_) => "cannot access properties of a deleted relationship",
    })
}

/// Where a bound entity stands for a payload reader (`labels()`, `type()`,
/// `properties()`, `keys()`, `{.*}`): live; deleted by the current batch,
/// which the property readers refuse; or deleted by a committed earlier
/// batch (`CALL { … } IN TRANSACTIONS`), which reads as the empty entity,
/// as Neo4j reads an entity another transaction deleted.
pub(crate) enum EntityAccess {
    Live,
    DeletedInBatch(Error),
    CommittedDeleted,
}

impl EntityAccess {
    /// The one classification, cheapest state first.
    pub(crate) fn of(graph: &ExecGraph<'_>, v: &Value) -> Self {
        match entity_id(v) {
            Some(id) if deleted_in_batch(graph, id) => {
                Self::DeletedInBatch(deleted_access_error(id))
            }
            Some(id) if committed_deleted(graph, id) => Self::CommittedDeleted,
            _ => Self::Live,
        }
    }

    /// The property-reader policy over [`Self::of`]: a batch deletion
    /// refuses with `DeletedEntityAccess`, a committed deletion answers
    /// `gone`, a live entity answers `live()`.
    pub(crate) fn read<T>(
        graph: &ExecGraph<'_>,
        v: &Value,
        gone: T,
        live: impl FnOnce() -> T,
    ) -> Result<T> {
        match Self::of(graph, v) {
            Self::DeletedInBatch(refusal) => Err(refusal),
            Self::CommittedDeleted => Ok(gone),
            Self::Live => Ok(live()),
        }
    }
}
