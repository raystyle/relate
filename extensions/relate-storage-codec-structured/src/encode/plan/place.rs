use std::collections::{HashMap, HashSet};

use relate_model::folder_codec::{CodecError, EncodeRel};

use super::{Matched, Nodes, Plan, Planner, Ref, Rel, RowPlan};
use crate::decode::Join;
use crate::encode::{same_props, NewRow, Placed, RowChange, Slot};
use crate::keys::{doc_key, text_key};
use crate::mapping::Side;
use crate::refuse;
use crate::rows::{Props, SourceIndex};
use crate::table::View;

impl<'p> Planner<'p> {
    pub(super) fn own(
        &mut self,
        m: usize,
        side: Side,
        node_map: usize,
        rels: Vec<Rel<'p>>,
    ) -> Result<(), CodecError> {
        let mapping = self.nodes.mapping;
        let map = &mapping.rels[m];
        let other_end = match side {
            Side::From => &map.to,
            Side::To => &map.from,
        };
        let mut held: HashMap<Ref, (Ref, &EncodeRel)> = HashMap::with_capacity(rels.len());
        for (start, end, rel) in rels {
            let (own, other) = match side {
                Side::From => (start, end),
                Side::To => (end, start),
            };
            let what = || self.nodes.describe_rel(start, end, &rel.rel_type);
            if self.nodes.node_map(own) != node_map {
                return Err(refuse(format!(
                    "{}: table '{}' holds it in its :{} rows, and {} is mapped from another table",
                    what(),
                    mapping.tables[map.table].id,
                    mapping.nodes[node_map].label,
                    self.nodes.describe(own)
                )));
            }
            if held.insert(own, (other, rel)).is_some() {
                return Err(refuse(format!(
                    "{}: its row holds one :{} relationship, and the graph gives it several",
                    self.nodes.describe(own),
                    map.rel_type
                )));
            }
        }
        let kept = (0..self.nodes.model.elements.len())
            .filter(|&i| {
                self.nodes.model.elements[i].map == node_map && self.nodes.node_of[i].is_some()
            })
            .map(Ref::Old);
        let created = (0..self.nodes.creates.len())
            .filter(|&c| self.nodes.creates[c].map == node_map)
            .map(Ref::New);
        let owners: Vec<Ref> = kept.chain(created).collect();
        let can_skip = map.can_skip_unchanged;
        let mut held_by_row: HashMap<usize, usize> = HashMap::new();
        let mut elsewhere: HashSet<usize> = HashSet::new();
        for (l, link) in self.nodes.model.links.iter().enumerate() {
            if link.map == m {
                match link.join {
                    Join::Elsewhere => {
                        elsewhere.insert(link.row);
                    }
                    Join::Nodes { .. } if can_skip => {
                        held_by_row.insert(link.row, l);
                    }
                    Join::Nodes { .. } => {}
                }
            }
        }
        for own in owners {
            let slot = self.nodes.slot(own);
            let found = held.get(&own).copied();
            if found.is_none() && matches!(slot, Slot::Row(r) if elsewhere.contains(&r)) {
                continue;
            }
            if let Slot::Row(r) = slot {
                if self.own_rel_unchanged(m, side, own, r, found, &held_by_row) {
                    continue;
                }
            }
            let what = format!(
                "{}'s :{} relationship",
                self.nodes.describe(own),
                map.rel_type
            );
            self.end_cells(slot, other_end, found.map(|(other, _)| other), &what)?;
            self.rel_cells(slot, m, found.map(|(_, rel)| rel), &what)?;
        }
        Ok(())
    }

    fn own_rel_unchanged(
        &self,
        m: usize,
        side: Side,
        own: Ref,
        r: usize,
        found: Option<(Ref, &'p EncodeRel)>,
        held_by_row: &HashMap<usize, usize>,
    ) -> bool {
        let map = &self.nodes.mapping.rels[m];
        if !map.can_skip_unchanged || !self.is_unchanged_ref(own) {
            return false;
        }
        match (found, held_by_row.get(&r)) {
            (Some((other, rel)), Some(&l)) => {
                let full = match side {
                    Side::From => (own, other, rel),
                    Side::To => (other, own, rel),
                };
                self.link_is_unchanged(l, full)
            }
            (None, None) => {
                let other_end = match side {
                    Side::From => &map.to,
                    Side::To => &map.from,
                };
                let cells = self.nodes.model.rows[r].cells;
                other_end.columns.iter().all(|c| cells[c.column].is_none())
                    && map.props.iter().all(|p| cells[p.column].is_none())
            }
            _ => false,
        }
    }

    fn matched(&self, m: usize, rels: Vec<Rel<'p>>) -> Matched<'p> {
        let model = self.nodes.model;
        let mut by_ends: HashMap<(Ref, Ref), Vec<(usize, &Props)>> = HashMap::new();
        for (l, link) in model.links.iter().enumerate() {
            if let (true, Join::Nodes { start, end, props }) = (link.map == m, &link.join) {
                by_ends
                    .entry((Ref::Old(*start), Ref::Old(*end)))
                    .or_default()
                    .push((l, props));
            }
        }
        let mut pairs = Vec::new();
        let mut rest = Vec::new();
        for (start, end, rel) in rels {
            let exact = by_ends.get_mut(&(start, end)).and_then(|held| {
                let at = held
                    .iter()
                    .position(|(_, props)| same_props(props, &rel.props))?;
                Some(held.remove(at).0)
            });
            match exact {
                Some(l) => pairs.push((l, (start, end, rel))),
                None => rest.push((start, end, rel)),
            }
        }
        let mut fresh = Vec::new();
        for (start, end, rel) in rest {
            match by_ends.get_mut(&(start, end)).and_then(|held| held.pop()) {
                Some((l, _)) => pairs.push((l, (start, end, rel))),
                None => fresh.push((start, end, rel)),
            }
        }
        Matched {
            pairs,
            stale: by_ends.into_values().flatten().map(|(l, _)| l).collect(),
            fresh,
        }
    }

    fn link_is_unchanged(&self, l: usize, (start, end, rel): Rel<'p>) -> bool {
        match &self.nodes.model.links[l].join {
            Join::Nodes {
                start: hs,
                end: he,
                props,
            } => {
                start == Ref::Old(*hs)
                    && end == Ref::Old(*he)
                    && self.is_unchanged_ref(start)
                    && self.is_unchanged_ref(end)
                    && same_props(props, &rel.props)
            }
            Join::Elsewhere => false,
        }
    }

    pub(super) fn rows(&mut self, m: usize, rels: Vec<Rel<'p>>) -> Result<(), CodecError> {
        let can_skip = self.nodes.mapping.rels[m].can_skip_unchanged;
        let Matched {
            pairs,
            stale,
            fresh,
        } = self.matched(m, rels);
        for l in stale {
            self.rows[self.nodes.model.links[l].row] = RowPlan::Delete;
        }
        for (l, rel) in pairs {
            if can_skip && self.link_is_unchanged(l, rel) {
                continue;
            }
            self.link_cells(Slot::Row(self.nodes.model.links[l].row), m, rel)?;
        }
        for rel in fresh {
            let slot = Slot::New(self.append(self.nodes.mapping.rels[m].table));
            self.link_cells(slot, m, rel)?;
        }
        Ok(())
    }

    pub(super) fn shared(&mut self, m: usize, rels: Vec<Rel<'p>>) -> Result<(), CodecError> {
        let can_skip = self.nodes.mapping.rels[m].can_skip_unchanged;
        let Matched {
            pairs,
            stale,
            fresh,
        } = self.matched(m, rels);
        if !(stale.is_empty() && fresh.is_empty()) {
            let map = &self.nodes.mapping.rels[m];
            return Err(refuse(format!(
                "table '{}' keys a node neither end of :{} is; its rows cannot be added or removed",
                self.nodes.mapping.tables[map.table].id, map.rel_type
            )));
        }
        for (l, rel) in pairs {
            let r = self.nodes.model.links[l].row;
            if can_skip && self.is_unchanged_row(r) && self.link_is_unchanged(l, rel) {
                continue;
            }
            self.link_cells(Slot::Row(r), m, rel)?;
        }
        Ok(())
    }

    fn link_cells(
        &mut self,
        slot: Slot,
        m: usize,
        (start, end, rel): Rel<'p>,
    ) -> Result<(), CodecError> {
        let map = &self.nodes.mapping.rels[m];
        let what = self.nodes.describe_rel(start, end, &map.rel_type);
        self.end_cells(slot, &map.from, Some(start), &what)?;
        self.end_cells(slot, &map.to, Some(end), &what)?;
        self.rel_cells(slot, m, Some(rel), &what)
    }
}

impl Nodes<'_> {
    pub(super) fn place_for(&self, row: &NewRow) -> Result<(usize, SourceIndex), CodecError> {
        let table = &self.mapping.tables[row.table];
        let what = format!("a new row of table '{}'", table.id);
        let named = match table.file_column() {
            Some(c) => table
                .named_file(c, row.cells[c].value())
                .map_err(|e| refuse(format!("{what}: {e}")))?,
            None => None,
        };
        let read: Vec<(usize, SourceIndex)> = self
            .model
            .groups
            .iter()
            .enumerate()
            .filter(|(_, g)| g.table == row.table)
            .map(|(idx, g)| (idx, g.source))
            .collect();
        match (table.placement(named), read.as_slice()) {
            (Some(path), _) => read
                .iter()
                .copied()
                .find(|&(_, s)| self.sources[s.0].path() == path)
                .ok_or_else(|| {
                    refuse(format!(
                        "{what} goes in '{path}', which is not among the files read"
                    ))
                }),
            (None, [one]) => Ok(*one),
            (None, _) => Err(refuse(format!(
                "{what} has no file to go in: the table reads {} files; map a $file column to name one",
                read.len()
            ))),
        }
    }
}

impl Plan<'_> {
    pub fn key(&self, id: i64, placed: &Placed) -> Result<String, CodecError> {
        let nodes = &self.nodes;
        let at = nodes.refs[&id];
        let slot = nodes.slot(at);
        if let (Ref::Old(i), Slot::Row(r)) = (at, slot) {
            if matches!(self.changes.rows[r], RowChange::Keep) && !placed.contains_key(&slot) {
                return Ok(nodes.model.elements[i].key.to_string());
            }
        }
        let (table, source) = match slot {
            Slot::Row(r) => {
                let group = nodes.model.group(r);
                (group.table, group.source)
            }
            Slot::New(a) => {
                let append = &self.changes.appends[a];
                (append.row.table, append.source)
            }
        };
        let path = nodes.sources[source.0].path();
        match &nodes.mapping.tables[table].view {
            View::Doc(view) => {
                let segs = match placed.get(&slot) {
                    Some(segs) => segs.as_slice(),
                    None => match slot {
                        Slot::Row(r) => nodes.model.group(r).doc_segs(r).ok_or_else(|| {
                            refuse(format!("{}: missing document row path", nodes.describe(at)))
                        })?,
                        Slot::New(_) => {
                            return Err(refuse(format!(
                                "{}: new document row was not placed",
                                nodes.describe(at)
                            )));
                        }
                    },
                };
                Ok(doc_key(path, &view.rows, segs))
            }
            View::Csv { .. } | View::Lines(_) => {
                let map = &nodes.mapping.nodes[nodes.node_map(at)];
                let values = map
                    .key
                    .iter()
                    .zip(nodes.key_props(at)?)
                    .map(|(k, value)| {
                        k.kind.value(&value).ok_or_else(|| {
                            refuse(format!(
                                "{}: key property '{}' holds no {}",
                                nodes.describe(at),
                                map.props[k.prop].name,
                                k.kind.token()
                            ))
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(text_key(path, &values))
            }
        }
    }
}
