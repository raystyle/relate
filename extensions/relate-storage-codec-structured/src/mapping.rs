//! The store ontology's `extensions.data_source_tables` and
//! `extensions.data_source_mappings` (ADR-0863) compiled into table views
//! and node and relationship maps. The document is read as the Ontology
//! Graph Spec's typed model and its mappings pass the spec's `mappable`
//! rules first; the compile then checks what the codec itself needs.

use std::collections::HashMap;

use indexmap::{IndexMap, IndexSet};
use ontology_graph_spec::model::mapping::{
    IdentifierMapping, Mapping as SpecMapping, NodeMapping, PropertyMapping, RelationshipMapping,
};
use ontology_graph_spec::model::property::Property;
use ontology_graph_spec::model::GraphModelExtensions;
use ontology_graph_spec::{GraphModel, MappingIdentification, ValidationSet};
use relate_model::folder_codec::{CodecError, CodecOntology};
use serde::Deserialize;
use serde_json::Value;

use crate::declared::{Declared, KeyKind};
use crate::table::{self, relate_custom, Table};

/// A mapped property: its graph name, the table column it reads, and the
/// type the ontology declares for it.
pub(crate) struct Prop {
    pub name: String,
    pub column: usize,
    pub declared: Declared,
}

/// A key property: its index into the node map's `props`, and its kind.
pub(crate) struct KeyProp {
    pub prop: usize,
    pub kind: KeyKind,
}

pub(crate) struct NodeMap {
    pub node: String,
    pub label: String,
    pub table: usize,
    pub props: Vec<Prop>,
    /// The key properties, in key order.
    pub key: Vec<KeyProp>,
    pub can_skip_unchanged: bool,
}

impl NodeMap {
    pub fn key_names(&self) -> impl Iterator<Item = &str> {
        self.key.iter().map(|k| self.props[k.prop].name.as_str())
    }

    pub fn key_columns(&self) -> impl Iterator<Item = usize> + '_ {
        self.key.iter().map(|k| self.props[k.prop].column)
    }
}

/// One column of a relationship end: it holds a value of the end node's
/// key, as the key property declares it.
pub(crate) struct EndColumn {
    pub column: usize,
    pub declared: Declared,
    pub kind: KeyKind,
}

/// One end of a relationship map: the node it matches, and the columns
/// holding that node's key values, in its key order.
pub(crate) struct End {
    pub node: String,
    pub label: String,
    pub columns: Vec<EndColumn>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Side {
    From,
    To,
}

/// Where a relationship map's rows lie: in the node rows of the end its
/// table keys, in rows of its own, or in rows its table keys a node by
/// that neither end is, which can be written but never added or removed.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Host {
    Own { side: Side, node_map: usize },
    Rows,
    Shared,
}

pub(crate) struct RelMap {
    pub rel_type: String,
    pub table: usize,
    pub from: End,
    pub to: End,
    pub props: Vec<Prop>,
    pub host: Host,
    pub can_skip_unchanged: bool,
}

impl RelMap {
    /// Whether this map writes a `rel_type` relationship from a `from` node to a `to` node.
    pub fn fits(&self, rel_type: &str, from: &str, to: &str) -> bool {
        self.rel_type == rel_type && self.from.node == from && self.to.node == to
    }
}

pub(crate) struct Mapping {
    pub tables: Vec<Table>,
    pub nodes: Vec<NodeMap>,
    pub rels: Vec<RelMap>,
    pub node_map_of_table: Vec<Option<usize>>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct GraphRelate {
    mappings: Option<String>,
}

impl Mapping {
    pub fn missing_ontology() -> CodecError {
        CodecError::malformed(
            "the structured codec maps files through the store's ontology, and the store has none",
        )
    }

    pub fn compile(ontology: Option<&CodecOntology>) -> Result<Self, CodecError> {
        let document = &ontology.ok_or_else(Self::missing_ontology)?.0;
        let model = model(document)?;
        refuse_custom_structured(&model)?;
        let extensions = &model.extensions;
        let (list, entries) = mapping_list(extensions)?;
        let mut compiler = Compiler {
            model: &model,
            tables: IndexMap::new(),
            nodes: Vec::new(),
            rels: Vec::new(),
        };
        let mut rels = Vec::new();
        for (i, entry) in entries.iter().enumerate() {
            let at = format!("mapping list '{list}' entry {i}");
            match entry {
                SpecMapping::Node(raw) => {
                    let at = format!("{at} (NODE '{}')", raw.node);
                    compiler.node(raw).map_err(|e| fail(&at, e))?;
                }
                SpecMapping::Relationship(raw) => rels.push((at, raw)),
                SpecMapping::Query(_) => {
                    return Err(fail(
                        &at,
                        "QUERY mappings are not supported: map rows with NODE and RELATIONSHIP mappings"
                            .into(),
                    ))
                }
                _ => {
                    return Err(fail(
                        &at,
                        "only NODE and RELATIONSHIP mappings are supported".into(),
                    ))
                }
            }
        }
        for (at, raw) in rels {
            let at = format!("{at} (RELATIONSHIP '{}')", raw.relationship);
            compiler.rel(raw).map_err(|e| fail(&at, e))?;
        }
        let tables: Vec<Table> = compiler.tables.into_values().collect();
        let nodes = compiler.nodes;
        let mut rels = compiler.rels;
        let mut node_map_of_table = vec![None; tables.len()];
        for (m, node) in nodes.iter().enumerate() {
            node_map_of_table[node.table] = Some(m);
        }
        compute_skip_unchanged(&nodes, &mut rels, &node_map_of_table);
        Ok(Self {
            tables,
            nodes,
            rels,
            node_map_of_table,
        })
    }

    pub fn claims(&self, path: &str) -> bool {
        self.tables.iter().any(|t| t.claims(path))
    }

    /// The files an element key may name: each part before a `#` that a
    /// table claims, as the file's path may hold `#` too.
    pub fn key_paths<'k>(&'k self, key: &'k str) -> impl Iterator<Item = &'k str> {
        key.match_indices('#')
            .map(move |(at, _)| &key[..at])
            .filter(|path| self.claims(path))
    }

    /// The one node map a new node's labels name.
    pub fn node_map_of(&self, labels: &[String]) -> Result<usize, CodecError> {
        let mut maps = (0..self.nodes.len()).filter(|&n| labels == [self.nodes[n].label.as_str()]);
        match (maps.next(), maps.next()) {
            (Some(n), None) => Ok(n),
            (None, _) => Err(CodecError::unsupported(format!(
                "a new :{} node has no NODE mapping",
                labels.join(":")
            ))),
            (Some(_), Some(_)) => Err(CodecError::unsupported(format!(
                "a new :{} node matches more than one NODE mapping",
                labels.join(":")
            ))),
        }
    }
}

/// The canonical document as the Ontology Graph Spec's typed model, its
/// mappings valid under the spec's `mappable` rules and identifying every
/// node by its properties: a write fills a property, never a bare column.
fn model(document: &Value) -> Result<GraphModel, CodecError> {
    let mut model = GraphModel::deserialize(document)
        .map_err(|e| CodecError::malformed(format!("the ontology: {e}")))?;
    model.longhand();
    let issues = model.validate(&ValidationSet::mappable());
    if !issues.is_empty() {
        let issues: Vec<String> = issues
            .iter()
            .map(|issue| match &issue.path {
                Some(path) => format!("{} (at {path})", issue.message),
                None => issue.message.clone(),
            })
            .collect();
        return Err(CodecError::malformed(format!(
            "the ontology's mappings: {}",
            issues.join("; ")
        )));
    }
    model
        .convert_mapping_identification(MappingIdentification::Properties)
        .map_err(|e| CodecError::malformed(format!("the ontology's mappings: {e}")))
}

fn fail(at: &str, detail: String) -> CodecError {
    CodecError::malformed(format!("{at}: {detail}"))
}

fn compute_skip_unchanged(
    nodes: &[NodeMap],
    rels: &mut [RelMap],
    node_map_of_table: &[Option<usize>],
) {
    let mut table_rel_count = vec![0usize; node_map_of_table.len()];
    for rel in rels.iter() {
        table_rel_count[rel.table] += 1;
    }
    for rel in rels.iter_mut() {
        if table_rel_count[rel.table] != 1 {
            continue;
        }
        let node_cols = node_map_of_table[rel.table]
            .into_iter()
            .flat_map(|nm| nodes[nm].props.iter().map(|p| (p.column, &p.declared)));
        let prop_cols = rel.props.iter().map(|p| (p.column, &p.declared));
        rel.can_skip_unchanged = match rel.host {
            Host::Own { side, .. } => {
                let other = match side {
                    Side::From => &rel.to,
                    Side::To => &rel.from,
                };
                compatible_columns(
                    node_cols
                        .chain(prop_cols)
                        .chain(other.columns.iter().map(|c| (c.column, &c.declared))),
                )
            }
            Host::Rows | Host::Shared => compatible_columns(
                node_cols
                    .chain(prop_cols)
                    .chain(rel.from.columns.iter().map(|c| (c.column, &c.declared)))
                    .chain(rel.to.columns.iter().map(|c| (c.column, &c.declared))),
            ),
        };
    }
}

fn compatible_columns<'a>(items: impl Iterator<Item = (usize, &'a Declared)>) -> bool {
    let mut seen: HashMap<usize, &Declared> = HashMap::new();
    for (col, decl) in items {
        if let Some(prev) = seen.insert(col, decl) {
            if prev != decl {
                return false;
            }
        }
    }
    true
}

fn refuse_custom_structured(model: &GraphModel) -> Result<(), CodecError> {
    let members = model
        .nodes
        .iter()
        .map(|(id, n)| ("node", id, &n.extensions.custom))
        .chain(
            model
                .relationships
                .iter()
                .map(|(id, r)| ("relationship", id, &r.extensions.custom)),
        );
    for (what, id, custom) in members {
        if custom.contains_key("structured") {
            return Err(CodecError::malformed(format!(
                "{what} '{id}': extensions.custom.structured is no longer read; map files through \
                 extensions.data_source_tables and extensions.data_source_mappings (ADR-0863)"
            )));
        }
    }
    Ok(())
}

/// The one mapping list the codec reads: the only one, or the one
/// `extensions.custom.relate.mappings` names.
fn mapping_list(extensions: &GraphModelExtensions) -> Result<(&str, &[SpecMapping]), CodecError> {
    let lists = &extensions.data_source_mappings;
    let named = relate_custom::<GraphRelate>(&extensions.custom)
        .map_err(|e| CodecError::malformed(format!("extensions.custom.relate: {e}")))?
        .mappings;
    if let Some(name) = named {
        return lists
            .get_key_value(&name)
            .map(|(name, list)| (name.as_str(), list.as_slice()))
            .ok_or_else(|| {
                CodecError::malformed(format!(
                    "extensions.custom.relate.mappings names '{name}', which is no extensions.data_source_mappings list"
                ))
            });
    }
    let mut all = lists.iter();
    match (all.next(), all.next()) {
        (None, _) => Err(CodecError::malformed(
            "the ontology declares no extensions.data_source_mappings to map files through",
        )),
        (Some((name, list)), None) => Ok((name.as_str(), list.as_slice())),
        (Some(_), Some(_)) => {
            let names: Vec<&str> = lists.keys().map(String::as_str).collect();
            Err(CodecError::malformed(format!(
                "the ontology holds several extensions.data_source_mappings lists ({}); name the one to read in extensions.custom.relate.mappings",
                names.join(", ")
            )))
        }
    }
}

struct Compiler<'d> {
    model: &'d GraphModel,
    tables: IndexMap<String, Table>,
    nodes: Vec<NodeMap>,
    rels: Vec<RelMap>,
}

impl Compiler<'_> {
    fn table(&mut self, id: &str) -> Result<usize, String> {
        if let Some(index) = self.tables.get_index_of(id) {
            return Ok(index);
        }
        let raw = self
            .model
            .extensions
            .data_source_tables
            .get(id)
            .ok_or_else(|| format!("table '{id}' is no extensions.data_source_tables entry"))?;
        let table = table::compile(id, raw).map_err(|e| format!("table '{id}': {e}"))?;
        Ok(self.tables.insert_full(id.to_string(), table).0)
    }

    fn column(&self, table: usize, name: &str) -> Result<usize, String> {
        let table = &self.tables[table];
        table
            .column_index(name)
            .ok_or_else(|| format!("table '{}' has no column '{name}'", table.id))
    }

    fn props(
        &self,
        table: usize,
        mapped: &IndexMap<String, PropertyMapping>,
        declared: &IndexMap<String, Property>,
        owner: &str,
    ) -> Result<Vec<Prop>, String> {
        mapped
            .iter()
            .map(|(id, mapping)| {
                let def = declared
                    .get(id)
                    .ok_or_else(|| format!("'{id}' is no property of {owner}"))?;
                Ok(Prop {
                    name: id.clone(),
                    column: self.column(table, &mapping.column)?,
                    declared: Declared::try_from(def.r#type)
                        .map_err(|e| format!("property '{id}' {e}"))?,
                })
            })
            .collect()
    }

    fn node(&mut self, raw: &NodeMapping) -> Result<(), String> {
        let def = self
            .model
            .nodes
            .get(&raw.node)
            .ok_or_else(|| format!("'{}' is no node of the ontology", raw.node))?;
        let label = def
            .labels
            .identifier
            .clone()
            .ok_or_else(|| format!("node '{}' has no identifying label", raw.node))?;
        let table = self.table(&raw.table)?;
        if let Some(other) = self.nodes.iter().find(|n| n.table == table) {
            return Err(format!(
                "table '{}' already maps node '{}'; a table maps at most one node",
                raw.table, other.node
            ));
        }
        let owner = format!("node '{}'", raw.node);
        let props = self.props(table, &raw.properties, &def.properties, &owner)?;
        if raw.identifying_properties.is_empty() {
            return Err("a NODE mapping needs identifying_properties".into());
        }
        let mut key: Vec<KeyProp> = Vec::new();
        for id in &raw.identifying_properties {
            let prop = raw
                .properties
                .get_index_of(id)
                .ok_or_else(|| format!("identifying property '{id}' is not mapped"))?;
            let kind = props[prop].declared.key_kind().ok_or_else(|| {
                format!(
                    "identifying property '{id}' must be declared STRING or INTEGER, not {}",
                    props[prop].declared.token()
                )
            })?;
            if key.iter().any(|k| k.prop == prop) {
                return Err(format!("identifying property '{id}' is listed twice"));
            }
            key.push(KeyProp { prop, kind });
        }
        let can_skip_unchanged = compatible_columns(props.iter().map(|p| (p.column, &p.declared)));
        let map = NodeMap {
            node: raw.node.clone(),
            label,
            table,
            props,
            key,
            can_skip_unchanged,
        };
        if let Some(other) = self.nodes.iter().find(|n| n.node == raw.node) {
            if !other.key_names().eq(map.key_names()) {
                return Err(format!(
                    "node '{}' is mapped twice with different identifying properties",
                    raw.node
                ));
            }
        }
        self.nodes.push(map);
        Ok(())
    }

    fn end(
        &self,
        table: usize,
        side: &str,
        node: &str,
        identifiers: &[IdentifierMapping],
    ) -> Result<End, String> {
        if node.is_empty() {
            return Err(format!("the relationship's '{side}' names no node"));
        }
        let map = self
            .nodes
            .iter()
            .find(|n| n.node == node)
            .ok_or_else(|| format!("{side} node '{node}' has no NODE mapping"))?;
        let key: Vec<&str> = map.key_names().collect();
        let given = identifiers
            .iter()
            .map(|identifier| {
                identifier
                    .node_property
                    .as_deref()
                    .map(|property| (property, identifier.relationship_column.as_str()))
                    .ok_or_else(|| {
                        format!("{side}_node_identifier holds an entry naming no node_property")
                    })
            })
            .collect::<Result<IndexMap<&str, &str>, _>>()?;
        let wanted: IndexSet<&str> = key.iter().copied().collect();
        if given.len() != identifiers.len()
            || given.keys().copied().collect::<IndexSet<_>>() != wanted
        {
            return Err(format!(
                "{side}_node_identifier maps properties [{}], but node '{node}' is identified by [{}]",
                identifiers
                    .iter()
                    .filter_map(|i| i.node_property.as_deref())
                    .collect::<Vec<_>>()
                    .join(", "),
                key.join(", ")
            ));
        }
        let columns = map
            .key
            .iter()
            .zip(&key)
            .map(|(k, id)| {
                Ok(EndColumn {
                    column: self.column(table, given[id])?,
                    declared: map.props[k.prop].declared.clone(),
                    kind: k.kind,
                })
            })
            .collect::<Result<_, String>>()?;
        Ok(End {
            node: node.to_string(),
            label: map.label.clone(),
            columns,
        })
    }

    fn rel(&mut self, raw: &RelationshipMapping) -> Result<(), String> {
        let def = self
            .model
            .relationships
            .get(&raw.relationship)
            .ok_or_else(|| format!("'{}' is no relationship of the ontology", raw.relationship))?;
        let table = self.table(&raw.table)?;
        let from = self.end(table, "from", &def.from.node, &raw.from_node_identifier)?;
        let to = self.end(table, "to", &def.to.node, &raw.to_node_identifier)?;
        let owner = format!("relationship '{}'", raw.relationship);
        let props = self.props(table, &raw.properties, &def.properties, &owner)?;
        let host = self.host(table, &from, &to);
        self.rels.push(RelMap {
            rel_type: def.r#type.clone(),
            table,
            from,
            to,
            props,
            host,
            can_skip_unchanged: false,
        });
        Ok(())
    }

    fn host(&self, table: usize, from: &End, to: &End) -> Host {
        let Some(node_map) = self.nodes.iter().position(|n| n.table == table) else {
            return Host::Rows;
        };
        let map = &self.nodes[node_map];
        let owns = |end: &End| {
            end.node == map.node && end.columns.iter().map(|c| c.column).eq(map.key_columns())
        };
        if owns(from) {
            Host::Own {
                side: Side::From,
                node_map,
            }
        } else if owns(to) {
            Host::Own {
                side: Side::To,
                node_map,
            }
        } else {
            Host::Shared
        }
    }
}
