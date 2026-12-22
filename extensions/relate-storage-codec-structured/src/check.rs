use std::collections::{BTreeSet, HashMap, HashSet};

use relate_model::folder_codec::{
    CheckAnswer, CodecError, EncodeGraph, EncodeNode, EncodeRel, FolderFile, GraphDelta, NodeKey,
};

use crate::cache::{CodecCache, CompiledMapping};
use crate::decode::{Join, Model, Scope};
use crate::encode::encode_with_model;
use crate::mapping::{End, Host, Mapping, RelMap};
use crate::refuse;
use crate::table::Table;

pub(crate) fn check(
    paths: &[String],
    files: &[FolderFile],
    delta: &GraphDelta,
    compiled: &CompiledMapping,
    cache: &CodecCache,
) -> Result<CheckAnswer, CodecError> {
    let mapping = &compiled.mapping;
    let present: HashSet<&str> = paths.iter().map(String::as_str).collect();
    let missing: Vec<String> = reach(delta, mapping)?
        .into_iter()
        .filter(|path| !present.contains(path.as_str()))
        .collect();
    if !missing.is_empty() {
        return Ok(CheckAnswer::Need(missing));
    }
    let sources = cache.sources(files, compiled)?;
    let model = Model::decode(&sources, mapping, Scope::Part)?;
    let graph = overlay(&model, delta, mapping);
    encode_with_model(&sources, &model, &graph, compiled, Scope::Part, cache)?;
    Ok(CheckAnswer::Admit)
}

#[derive(Clone, Copy)]
enum DeltaNode<'d> {
    Written(&'d EncodeNode),
    Endpoint(&'d NodeKey),
    Absent,
}

fn delta_index(delta: &GraphDelta) -> HashMap<i64, DeltaNode<'_>> {
    let mut index = HashMap::with_capacity(delta.endpoints.len() + delta.nodes.len());
    for endpoint in &delta.endpoints {
        index.insert(endpoint.id, DeltaNode::Endpoint(endpoint));
    }
    for node in &delta.nodes {
        index.insert(node.id, DeltaNode::Written(node));
    }
    index
}

fn delta_keys(delta: &GraphDelta) -> impl Iterator<Item = (&str, i64)> {
    delta
        .nodes
        .iter()
        .filter_map(|node| node.key.as_deref().map(|key| (key, node.id)))
        .chain(
            delta
                .endpoints
                .iter()
                .chain(&delta.deleted)
                .map(|node| (node.key.as_str(), node.id)),
        )
}

fn place(table: &Table, named: Option<&str>, what: &str, noun: &str) -> Result<String, CodecError> {
    table.placement(named).map(String::from).ok_or_else(|| {
        refuse(format!(
            "{what} has no file to go in: table '{}' reads its files by a wildcard glob and the \
             {noun} names none; map a $file column to name one",
            table.id
        ))
    })
}

fn reach(delta: &GraphDelta, mapping: &Mapping) -> Result<BTreeSet<String>, CodecError> {
    let mut paths: BTreeSet<String> = delta_keys(delta)
        .flat_map(|(key, _)| mapping.key_paths(key))
        .map(String::from)
        .collect();
    for node in delta.nodes.iter().filter(|node| node.key.is_none()) {
        let map = &mapping.nodes[mapping.node_map_of(&node.labels)?];
        let table = &mapping.tables[map.table];
        let what = format!("a new :{} node", map.label);
        let mut named = None;
        for prop in map.props.iter().filter(|prop| table.is_file(prop.column)) {
            let value = table
                .named_file(prop.column, node.props.get(&prop.name))
                .map_err(|e| refuse(format!("{what}: {e}")))?;
            named = named.or(value);
        }
        paths.insert(place(table, named, &what, "node")?);
    }
    if !delta.rels.is_empty() {
        let nodes = delta_index(delta);
        for rel in &delta.rels {
            let start = nodes.get(&rel.start).copied().unwrap_or(DeltaNode::Absent);
            let end = nodes.get(&rel.end).copied().unwrap_or(DeltaNode::Absent);
            let (starts, ends) = (end_nodes(mapping, start)?, end_nodes(mapping, end)?);
            for map in &mapping.rels {
                let fits = starts
                    .iter()
                    .any(|from| ends.iter().any(|to| map.fits(&rel.rel_type, from, to)));
                if !fits || matches!(map.host, Host::Own { .. }) {
                    continue;
                }
                let table = &mapping.tables[map.table];
                let what = format!("a :{} relationship", map.rel_type);
                let named = named_file(mapping, map, rel, [start, end])
                    .map_err(|e| refuse(format!("{what}: {e}")))?;
                paths.insert(place(table, named.as_deref(), &what, "relationship")?);
            }
        }
    }
    Ok(paths)
}

fn end_nodes<'m>(mapping: &'m Mapping, node: DeltaNode) -> Result<Vec<&'m str>, CodecError> {
    let key = match node {
        DeltaNode::Written(EncodeNode { key: Some(key), .. })
        | DeltaNode::Endpoint(NodeKey { key, .. }) => key,
        DeltaNode::Written(EncodeNode { labels, .. }) => {
            let n = mapping.node_map_of(labels)?;
            return Ok(vec![mapping.nodes[n].node.as_str()]);
        }
        DeltaNode::Absent => return Ok(Vec::new()),
    };
    Ok(mapping
        .key_paths(key)
        .flat_map(|path| {
            mapping
                .nodes
                .iter()
                .filter(move |map| mapping.tables[map.table].claims(path))
        })
        .map(|map| map.node.as_str())
        .collect())
}

fn named_file(
    mapping: &Mapping,
    map: &RelMap,
    rel: &EncodeRel,
    ends: [DeltaNode; 2],
) -> Result<Option<String>, String> {
    let table = &mapping.tables[map.table];
    let Some(column) = table.file_column() else {
        return Ok(None);
    };
    for prop in map.props.iter().filter(|prop| prop.column == column) {
        if let Some(path) = table.named_file(column, rel.props.get(&prop.name))? {
            return Ok(Some(path.to_string()));
        }
    }
    for (end, node) in [&map.from, &map.to].into_iter().zip(ends) {
        let Some(i) = end.columns.iter().position(|c| c.column == column) else {
            continue;
        };
        if let Some(path) = end_file(mapping, (table, column), end, i, node)? {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

fn end_file(
    mapping: &Mapping,
    (table, column): (&Table, usize),
    end: &End,
    i: usize,
    node: DeltaNode,
) -> Result<Option<String>, String> {
    for map in mapping.nodes.iter().filter(|map| map.node == end.node) {
        let Some(key) = map.key.get(i) else {
            continue;
        };
        let prop = &map.props[key.prop];
        let found = match node {
            DeltaNode::Written(written) => table
                .named_file(column, written.props.get(&prop.name))?
                .map(String::from),
            DeltaNode::Endpoint(endpoint) => {
                let own = &mapping.tables[map.table];
                own.is_file(prop.column)
                    .then(|| {
                        mapping
                            .key_paths(&endpoint.key)
                            .find(|path| own.claims(path))
                    })
                    .flatten()
                    .map(String::from)
            }
            DeltaNode::Absent => None,
        };
        if found.is_some() {
            return Ok(found);
        }
    }
    Ok(None)
}

fn overlay(model: &Model<'_>, delta: &GraphDelta, mapping: &Mapping) -> EncodeGraph {
    let mut ids: HashMap<String, i64> = delta_keys(delta)
        .map(|(key, id)| (key.to_string(), id))
        .collect();
    let written: HashSet<i64> = delta
        .nodes
        .iter()
        .map(|node| node.id)
        .chain(delta.deleted.iter().map(|node| node.id))
        .collect();
    let mut next = ids
        .values()
        .chain(delta.nodes.iter().map(|node| &node.id))
        .max()
        .map_or(0, |id| id + 1);
    let mut graph = EncodeGraph {
        nodes: delta.nodes.clone(),
        rels: delta.rels.clone(),
    };
    let mut elem_ids = Vec::with_capacity(model.elements.len());
    for elem in &model.elements {
        let id = match ids.get(elem.key) {
            Some(&id) => id,
            None => {
                let id = next;
                next += 1;
                ids.insert(elem.key.to_string(), id);
                id
            }
        };
        elem_ids.push(id);
        if !written.contains(&id) {
            graph.nodes.push(EncodeNode {
                id,
                key: Some(elem.key.to_string()),
                labels: vec![mapping.nodes[elem.map].label.clone()],
                props: elem.props.clone(),
            });
        }
    }
    let mut next_rel = delta
        .rels
        .iter()
        .map(|rel| rel.id)
        .max()
        .map_or(0, |id| id + 1);
    for link in &model.links {
        let Join::Nodes { start, end, props } = &link.join else {
            continue;
        };
        let (start_id, end_id) = (elem_ids[*start], elem_ids[*end]);
        if written.contains(&start_id) || written.contains(&end_id) {
            continue;
        }
        graph.rels.push(EncodeRel {
            id: next_rel,
            rel_type: mapping.rels[link.map].rel_type.clone(),
            start: start_id,
            end: end_id,
            props: props.clone(),
        });
        next_rel += 1;
    }
    graph
}
