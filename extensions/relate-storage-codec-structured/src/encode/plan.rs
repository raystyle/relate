mod place;

use std::collections::HashMap;

use relate_model::folder_codec::{CodecError, EncodeGraph, EncodeNode, EncodeRel};
use relate_model::CypherValue;

use super::{Append, CellEdit, Cells, Changes, NewRow, RowChange, Slot};
use crate::declared::{same, Declared, Raw};
use crate::decode::{Join, Model};
use crate::mapping::{End, Host, Mapping};
use crate::refuse;
use crate::rows::Source;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Ref {
    Old(usize),
    New(usize),
}

enum RowPlan<'p> {
    Keep,
    DeferredNode(usize),
    Write(Cells<'p>),
    Delete,
}

struct Create<'p> {
    node: &'p EncodeNode,
    map: usize,
    row: usize,
}

type Rel<'p> = (Ref, Ref, &'p EncodeRel);

struct Matched<'p> {
    pairs: Vec<(usize, Rel<'p>)>,
    stale: Vec<usize>,
    fresh: Vec<Rel<'p>>,
}

struct Nodes<'p> {
    sources: &'p [Source],
    model: &'p Model<'p>,
    mapping: &'p Mapping,
    refs: HashMap<i64, Ref>,
    node_of: Vec<Option<&'p EncodeNode>>,
    creates: Vec<Create<'p>>,
}

impl<'p> Nodes<'p> {
    fn node(&self, at: Ref) -> &'p EncodeNode {
        match at {
            Ref::Old(i) => self.node_of[i].expect("a graph node's element is kept"),
            Ref::New(c) => self.creates[c].node,
        }
    }

    fn node_map(&self, at: Ref) -> usize {
        match at {
            Ref::Old(i) => self.model.elements[i].map,
            Ref::New(c) => self.creates[c].map,
        }
    }

    fn slot(&self, at: Ref) -> Slot {
        match at {
            Ref::Old(i) => Slot::Row(self.model.elements[i].row),
            Ref::New(c) => Slot::New(self.creates[c].row),
        }
    }

    fn describe(&self, at: Ref) -> String {
        match at {
            Ref::Old(i) => format!("'{}'", self.model.elements[i].key),
            Ref::New(c) => format!("a new :{}", self.mapping.nodes[self.creates[c].map].label),
        }
    }

    fn describe_rel(&self, start: Ref, end: Ref, rel_type: &str) -> String {
        format!(
            "({})-[:{rel_type}]->({})",
            self.describe(start),
            self.describe(end)
        )
    }

    fn key_props(&self, at: Ref) -> Result<Vec<CypherValue>, CodecError> {
        let map = &self.mapping.nodes[self.node_map(at)];
        let node = self.node(at);
        map.key_names()
            .map(|name| {
                node.props.get(name).cloned().ok_or_else(|| {
                    refuse(format!(
                        "{}: key property '{name}' has no value",
                        self.describe(at)
                    ))
                })
            })
            .collect()
    }
}

pub(super) struct Plan<'p> {
    pub changes: Changes<'p>,
    nodes: Nodes<'p>,
}

pub(super) fn plan<'p>(
    sources: &'p [Source],
    model: &'p Model<'p>,
    mapping: &'p Mapping,
    graph: &'p EncodeGraph,
) -> Result<Plan<'p>, CodecError> {
    let mut planner = Planner::new(sources, model, mapping, graph)?;
    planner.match_nodes()?;
    planner.rels(graph)?;
    planner.settle()
}

struct Planner<'p> {
    nodes: Nodes<'p>,
    rows: Vec<RowPlan<'p>>,
    new: Vec<NewRow<'p>>,
}

impl<'p> Planner<'p> {
    fn new(
        sources: &'p [Source],
        model: &'p Model<'p>,
        mapping: &'p Mapping,
        graph: &'p EncodeGraph,
    ) -> Result<Self, CodecError> {
        let by_key: HashMap<&str, usize> = model
            .elements
            .iter()
            .enumerate()
            .map(|(i, e)| (e.key, i))
            .collect();
        let mut planner = Self {
            nodes: Nodes {
                sources,
                model,
                mapping,
                refs: HashMap::with_capacity(graph.nodes.len()),
                node_of: vec![None; model.elements.len()],
                creates: Vec::new(),
            },
            rows: model.rows.iter().map(|_| RowPlan::Keep).collect(),
            new: Vec::new(),
        };
        for node in &graph.nodes {
            let at = match &node.key {
                Some(key) => {
                    let i = *by_key
                        .get(key.as_str())
                        .ok_or_else(|| refuse(format!("'{key}' no longer matches the files")))?;
                    if planner.nodes.node_of[i].replace(node).is_some() {
                        return Err(refuse(format!("two nodes stand for '{key}'")));
                    }
                    Ref::Old(i)
                }
                None => {
                    let map = mapping.node_map_of(&node.labels)?;
                    let row = planner.append(mapping.nodes[map].table);
                    planner.nodes.creates.push(Create { node, map, row });
                    Ref::New(planner.nodes.creates.len() - 1)
                }
            };
            planner.nodes.refs.insert(node.id, at);
        }
        Ok(planner)
    }

    fn table_of(&self, slot: Slot) -> usize {
        match slot {
            Slot::Row(r) => self.nodes.model.group(r).table,
            Slot::New(a) => self.new[a].table,
        }
    }

    fn is_unchanged_row(&self, r: usize) -> bool {
        matches!(self.rows[r], RowPlan::Keep | RowPlan::DeferredNode(_))
    }

    fn is_unchanged_ref(&self, at: Ref) -> bool {
        match at {
            Ref::Old(i) => self.is_unchanged_row(self.nodes.model.elements[i].row),
            Ref::New(_) => false,
        }
    }

    fn cells(&mut self, slot: Slot, what: &str) -> Result<&mut Cells<'p>, CodecError> {
        let width = self.nodes.mapping.tables[self.table_of(slot)].column_count();
        match slot {
            Slot::Row(r) => {
                match self.rows[r] {
                    RowPlan::Keep => {
                        self.rows[r] = RowPlan::Write(keep(width));
                    }
                    RowPlan::DeferredNode(i) => {
                        self.rows[r] = RowPlan::Write(keep(width));
                        self.node_cells(Ref::Old(i))?;
                    }
                    RowPlan::Write(_) => {}
                    RowPlan::Delete => {
                        return Err(refuse(format!(
                            "{what}: its row is being deleted and cannot be written"
                        )));
                    }
                }
                let RowPlan::Write(cells) = &mut self.rows[r] else {
                    return Err(refuse(format!(
                        "{what}: its row is being deleted and cannot be written"
                    )));
                };
                Ok(cells)
            }
            Slot::New(a) => Ok(&mut self.new[a].cells),
        }
    }

    fn set(
        &mut self,
        slot: Slot,
        column: usize,
        value: Option<CypherValue>,
        declared: &'p Declared,
        what: &str,
    ) -> Result<(), CodecError> {
        let mapping = self.nodes.mapping;
        let name = mapping.tables[self.table_of(slot)].column_name(column);
        let edit = match value {
            Some(value) => CellEdit::Set { value, declared },
            None => CellEdit::Clear,
        };
        let cells = self.cells(slot, what)?;
        let agree = match (&cells[column], &edit) {
            (CellEdit::Keep, _) | (CellEdit::Clear, CellEdit::Clear) => true,
            (CellEdit::Set { value: a, .. }, CellEdit::Set { value: b, .. }) => same(a, b),
            _ => false,
        };
        if !agree {
            return Err(refuse(format!(
                "{what}: two changes write different values into column '{name}'"
            )));
        }
        cells[column] = edit;
        Ok(())
    }

    fn append(&mut self, table: usize) -> usize {
        let width = self.nodes.mapping.tables[table].column_count();
        self.new.push(NewRow {
            table,
            cells: keep(width),
        });
        self.new.len() - 1
    }

    fn node_cells(&mut self, at: Ref) -> Result<(), CodecError> {
        let mapping = self.nodes.mapping;
        let node = self.nodes.node(at);
        let map = &mapping.nodes[self.nodes.node_map(at)];
        let what = self.nodes.describe(at);
        if node.labels != [map.label.as_str()] {
            return Err(refuse(format!("{what} cannot change its labels")));
        }
        if let Some(name) = node
            .props
            .keys()
            .find(|k| !map.props.iter().any(|p| &p.name == *k))
        {
            return Err(refuse(format!("{what}: property '{name}' is not mapped")));
        }
        let slot = self.nodes.slot(at);
        for prop in &map.props {
            let value = node.props.get(&prop.name).cloned();
            self.set(slot, prop.column, value, &prop.declared, &what)?;
        }
        Ok(())
    }

    fn match_nodes(&mut self) -> Result<(), CodecError> {
        let model = self.nodes.model;
        let mapping = self.nodes.mapping;
        for (i, element) in model.elements.iter().enumerate() {
            match self.nodes.node_of[i] {
                Some(node) => {
                    let map = &mapping.nodes[element.map];
                    if map.can_skip_unchanged
                        && node.labels == [map.label.as_str()]
                        && super::same_props(element.props, &node.props)
                    {
                        self.rows[element.row] = RowPlan::DeferredNode(i);
                    } else {
                        self.node_cells(Ref::Old(i))?;
                    }
                }
                None => self.rows[element.row] = RowPlan::Delete,
            }
        }
        for c in 0..self.nodes.creates.len() {
            self.node_cells(Ref::New(c))?;
        }
        Ok(())
    }

    fn end_cells(
        &mut self,
        slot: Slot,
        end: &'p End,
        other: Option<Ref>,
        what: &str,
    ) -> Result<(), CodecError> {
        let key = other.map(|o| self.nodes.key_props(o)).transpose()?;
        for (i, column) in end.columns.iter().enumerate() {
            let value = key.as_ref().map(|k| k[i].clone());
            self.set(slot, column.column, value, &column.declared, what)?;
        }
        Ok(())
    }

    fn rel_cells(
        &mut self,
        slot: Slot,
        m: usize,
        rel: Option<&EncodeRel>,
        what: &str,
    ) -> Result<(), CodecError> {
        let map = &self.nodes.mapping.rels[m];
        if let Some(name) = rel.and_then(|rel| {
            rel.props
                .keys()
                .find(|k| !map.props.iter().any(|p| &p.name == *k))
        }) {
            return Err(refuse(format!("{what}: property '{name}' is not mapped")));
        }
        for prop in &map.props {
            let value = rel.and_then(|r| r.props.get(&prop.name).cloned());
            self.set(slot, prop.column, value, &prop.declared, what)?;
        }
        Ok(())
    }

    fn rels(&mut self, graph: &'p EncodeGraph) -> Result<(), CodecError> {
        let mut by_map: Vec<Vec<Rel<'p>>> =
            self.nodes.mapping.rels.iter().map(|_| Vec::new()).collect();
        for rel in &graph.rels {
            let end = |id: i64| {
                self.nodes.refs.get(&id).copied().ok_or_else(|| {
                    refuse(format!(
                        "relationship {} names node {id}, which the graph does not hold",
                        rel.id
                    ))
                })
            };
            let (start, stop) = (end(rel.start)?, end(rel.end)?);
            let m = self.rel_map(rel, start, stop)?;
            by_map[m].push((start, stop, rel));
        }
        for (m, rels) in by_map.into_iter().enumerate() {
            match self.nodes.mapping.rels[m].host {
                Host::Own { side, node_map } => self.own(m, side, node_map, rels)?,
                Host::Rows => self.rows(m, rels)?,
                Host::Shared => self.shared(m, rels)?,
            }
        }
        Ok(())
    }

    fn rel_map(&self, rel: &EncodeRel, start: Ref, end: Ref) -> Result<usize, CodecError> {
        let from = &self.nodes.mapping.nodes[self.nodes.node_map(start)].node;
        let to = &self.nodes.mapping.nodes[self.nodes.node_map(end)].node;
        let fits: Vec<usize> = (0..self.nodes.mapping.rels.len())
            .filter(|&m| self.nodes.mapping.rels[m].fits(&rel.rel_type, from, to))
            .collect();
        let what = || self.nodes.describe_rel(start, end, &rel.rel_type);
        if let [m] = fits.as_slice() {
            return Ok(*m);
        }
        if fits.is_empty() {
            return Err(refuse(format!(
                "{}: no RELATIONSHIP mapping writes it",
                what()
            )));
        }
        let mut held: Vec<usize> = self
            .nodes
            .model
            .links
            .iter()
            .filter(|l| {
                fits.contains(&l.map)
                    && matches!(l.join, Join::Nodes { start: s, end: e, .. }
                        if Ref::Old(s) == start && Ref::Old(e) == end)
            })
            .map(|l| l.map)
            .collect();
        held.dedup();
        match held.as_slice() {
            [m] => Ok(*m),
            _ => Err(refuse(format!(
                "{}: more than one RELATIONSHIP mapping could write it",
                what()
            ))),
        }
    }

    fn settle(self) -> Result<Plan<'p>, CodecError> {
        let Planner { nodes, rows, new } = self;
        let settled_rows = rows
            .into_iter()
            .zip(&nodes.model.rows)
            .map(|(plan_row, row)| match plan_row {
                RowPlan::Keep | RowPlan::DeferredNode(_) => RowChange::Keep,
                RowPlan::Delete => RowChange::Delete,
                RowPlan::Write(mut cells) => {
                    let mut any_change = false;
                    for (edit, held) in cells.iter_mut().zip(row.cells) {
                        if holds(held.as_ref(), edit) {
                            *edit = CellEdit::Keep;
                        } else if !matches!(edit, CellEdit::Keep) {
                            any_change = true;
                        }
                    }
                    if any_change {
                        RowChange::Write(cells)
                    } else {
                        RowChange::Keep
                    }
                }
            })
            .collect();
        let mut by_group = vec![Vec::new(); nodes.model.groups.len()];
        let mut appends = Vec::with_capacity(new.len());
        for row in new {
            let (group, source) = nodes.place_for(&row)?;
            by_group[group].push(appends.len());
            appends.push(Append { source, row });
        }
        Ok(Plan {
            changes: Changes {
                rows: settled_rows,
                appends,
                by_group,
            },
            nodes,
        })
    }
}

fn keep<'m>(width: usize) -> Cells<'m> {
    (0..width).map(|_| CellEdit::Keep).collect()
}

fn holds(held: Option<&Raw>, edit: &CellEdit) -> bool {
    match (held, edit) {
        (None, CellEdit::Clear) => true,
        (Some(raw), CellEdit::Set { value, declared }) => {
            declared.read(raw).is_ok_and(|v| same(&v, value))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::{CodecCache, DEFAULT_FILE_CACHE_BYTES};
    use crate::decode::Scope;
    use crate::encode::render::{render, Rendered};
    use crate::tests::{file, ontology};
    use serde_json::json;

    #[test]
    fn settle_collapses_all_keep_writes_and_render_skips_untouched_sources() {
        let ont = ontology(
            json!({
                "order": {
                    "labels": {"identifier": "Order"},
                    "properties": {"id": {"type": "STRING"}, "total": {"type": "FLOAT"}}
                },
                "note": {
                    "labels": {"identifier": "Note"},
                    "properties": {"id": {"type": "STRING"}, "body": {"type": "STRING"}}
                }
            }),
            json!({}),
            json!({
                "orders.csv": {"source": "local", "columns": [{"name": "id"}, {"name": "total"}]},
                "notes.csv": {"source": "local", "columns": [{"name": "id"}, {"name": "body"}]}
            }),
            json!([
                {"type": "NODE", "node": "order", "table": "orders.csv", "identifying_properties": ["id"],
                 "properties": {"id": {"column": "id"}, "total": {"column": "total"}}},
                {"type": "NODE", "node": "note", "table": "notes.csv", "identifying_properties": ["id"],
                 "properties": {"id": {"column": "id"}, "body": {"column": "body"}}}
            ]),
        );
        let files = [
            file("orders.csv", "id,total\no1,1e2\no2,9.5\n"),
            file("notes.csv", "id,body\nn1,hello\n"),
        ];
        let cache = CodecCache::new(DEFAULT_FILE_CACHE_BYTES);
        let compiled = cache.compile(Some(&ont)).unwrap();
        let sources = cache.sources(&files, &compiled).unwrap();
        let model = Model::decode(&sources, &compiled.mapping, Scope::Folder).unwrap();

        let mut graph = EncodeGraph {
            nodes: model
                .elements
                .iter()
                .enumerate()
                .map(|(i, e)| EncodeNode {
                    id: i as i64,
                    key: Some(e.key.to_string()),
                    labels: vec![compiled.mapping.nodes[e.map].label.clone()],
                    props: e.props.clone(),
                })
                .collect(),
            rels: Vec::new(),
        };

        let mut planner = Planner::new(&sources, &model, &compiled.mapping, &graph).unwrap();
        planner.match_nodes().unwrap();
        assert!(matches!(planner.rows[0], RowPlan::DeferredNode(0)));
        assert!(matches!(planner.rows[1], RowPlan::DeferredNode(1)));
        assert!(matches!(planner.rows[2], RowPlan::DeferredNode(2)));
        planner.cells(Slot::Row(0), "order").unwrap();
        assert!(matches!(planner.rows[0], RowPlan::Write(_)));
        let settled = planner.settle().unwrap();
        assert!(settled
            .changes
            .rows
            .iter()
            .all(|r| matches!(r, RowChange::Keep)));
        let (rendered, _) = render(&sources, &model, &compiled.mapping, &settled.changes).unwrap();
        assert!(rendered
            .iter()
            .all(|(_, r)| matches!(r, Rendered::Unchanged)));

        let mut delete_planner = Planner::new(&sources, &model, &compiled.mapping, &graph).unwrap();
        delete_planner.rows[0] = RowPlan::Delete;
        let err = delete_planner
            .cells(Slot::Row(0), "order")
            .err()
            .expect("writing to a deleted row refuses");
        assert!(err.message.contains("being deleted"), "{err}");

        graph.nodes[0]
            .props
            .insert("total".into(), CypherValue::Float(250.0));
        let edited_plan = plan(&sources, &model, &compiled.mapping, &graph).unwrap();
        assert!(matches!(edited_plan.changes.rows[0], RowChange::Write(_)));
        assert!(matches!(edited_plan.changes.rows[1], RowChange::Keep));
        assert!(matches!(edited_plan.changes.rows[2], RowChange::Keep));
        let (rendered, _) =
            render(&sources, &model, &compiled.mapping, &edited_plan.changes).unwrap();
        assert!(matches!(rendered[0].1, Rendered::Changed(_)));
        assert!(matches!(rendered[1].1, Rendered::Unchanged));
    }
}
