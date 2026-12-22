//! The open's and every reload's checks of a freshly loaded graph,
//! before it serves.

use relate_executor::{ExecGraph, Graph};
use relate_model::EntityKind;
use relate_storage::FolderKeys;

use crate::{Error, Result};

pub(crate) fn check_loaded_graph(graph: &Graph) -> Result<()> {
    if graph.commit_ts() == u64::MAX || graph.next_node_id() < 0 || graph.next_rel_id() < 0 {
        return Err(Error::storage(
            "persisted timestamp or next ID is unsupported",
        ));
    }
    Ok(())
}

/// The folder check (ADR-0837): `graph`, loaded from a supplied
/// codec's folder store, against the graph type it serves under — the
/// committed facts once applied, else the store's own. The scan is
/// `db.ontology.apply`'s validate-first one; its first violation refuses,
/// the element named by the codec keys the load returned (`keys`). Only
/// such a load returns keys: every other store — the built-in markdown
/// codec's vault among them, whose committed schema the open tail applies
/// like any store's — checks nothing here.
pub(crate) fn check_loaded_folder(keys: Option<&FolderKeys>, graph: &Graph) -> Result<()> {
    let Some(keys) = keys else {
        return Ok(());
    };
    let view = ExecGraph::read_at(graph, graph.commit_ts());
    let Some(violation) = relate_executor::graph_type_violation(&view)? else {
        return Ok(());
    };
    // A node by its codec key, or `#<id>` when the load did not key it
    // (a WAL replay created it): `'<node>'` for a node,
    // `'(<start>)-[:TYPE]->(<end>)'` for a relationship.
    let node = |id: i64| {
        keys.key_of(id)
            .map_or_else(|| format!("#{id}"), str::to_owned)
    };
    let element = match violation.entity {
        EntityKind::Node => format!("node '{}'", node(violation.id)),
        EntityKind::Relationship => {
            let rel = view.rel(violation.id).ok_or_else(|| {
                Error::internal(format!(
                    "relationship {} violates the graph type but is unreadable",
                    violation.id
                ))
            })?;
            format!(
                "relationship '({})-[:{}]->({})'",
                node(rel.start),
                rel.rel_type(),
                node(rel.end)
            )
        }
    };
    Err(Error::storage(format!(
        "folder codec '{}': open: the loaded {element} violates the store's graph type: \
         {violation}",
        keys.codec()
    )))
}
