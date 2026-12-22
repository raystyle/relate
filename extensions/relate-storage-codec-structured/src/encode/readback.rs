use std::collections::{HashMap, HashSet};

use indexmap::IndexSet;
use relate_model::folder_codec::{CodecError, CodecErrorKind, EncodeGraph};

use super::same_props;
use crate::cache::{CodecCache, CompiledMapping};
use crate::decode::{
    collect_groups_rows_elements, join_end, Element, ElementIndex, Join, Joined, Model, Row, Scope,
    Site,
};
use crate::keys::KeyValue;
use crate::mapping::{Mapping, RelMap};
use crate::refuse;
use crate::rows::{decode_row_props, Group, Props, Source, SourceIndex};

const PREFIX: &str = "the edited files do not read back as the graph";

#[derive(Clone, Copy)]
enum ElemRef {
    Old(usize),
    New(usize),
}

type ExpectedRels<'a> = HashMap<(&'a str, &'a str, &'a str), Vec<&'a Props>>;

pub(super) struct ReadbackInput<'a> {
    pub old_sources: &'a [Source],
    pub old_model: &'a Model<'a>,
    pub modified: Vec<(SourceIndex, String)>,
    pub graph: &'a EncodeGraph,
    pub compiled: &'a CompiledMapping,
    pub keys: &'a HashMap<i64, String>,
    pub scope: Scope,
    pub cache: &'a CodecCache,
}

struct Modified<'a> {
    orig: &'a [SourceIndex],
    sources: &'a [Source],
    set: &'a HashSet<SourceIndex>,
    groups: &'a [Group<'a>],
    rows: &'a [Row<'a>],
    elements: &'a [Element<'a>],
}

impl Modified<'_> {
    fn contains(&self, source: SourceIndex) -> bool {
        self.set.contains(&source)
    }

    fn orig_source(&self, row: usize) -> SourceIndex {
        self.orig[self.groups[self.rows[row].group].source.0]
    }

    fn place(&self, row: usize) -> String {
        self.groups[self.rows[row].group].place(row, self.sources)
    }
}

struct GroupSlice<'a> {
    groups: Vec<(SourceIndex, &'a Group<'a>)>,
    rows: &'a [Row<'a>],
    sources: &'a [Source],
}

pub(super) fn readback(input: ReadbackInput<'_>) -> Result<(), CodecError> {
    let mapping = &input.compiled.mapping;
    let mut orig = Vec::with_capacity(input.modified.len());
    let mut sources = Vec::with_capacity(input.modified.len());
    let mut set = HashSet::with_capacity(input.modified.len());
    for (orig_s, text) in input.modified {
        let old = &input.old_sources[orig_s.0];
        let src = input
            .cache
            .source_from_text(old.file, old.path(), text, old.doc_syntax, input.compiled)
            .map_err(unreadable)?;
        orig.push(orig_s);
        sources.push(src);
        set.insert(orig_s);
    }
    let (groups, rows, elements) = collect_groups_rows_elements(&sources, mapping);
    let rb = Readback {
        old_sources: input.old_sources,
        old_model: input.old_model,
        modified: Modified {
            orig: &orig,
            sources: &sources,
            set: &set,
            groups: &groups,
            rows: &rows,
            elements: &elements,
        },
        mapping,
        graph: input.graph,
        keys: input.keys,
        scope: input.scope,
    };
    let key_count = rb.check_nodes()?;
    rb.check_rels(key_count)
}

struct Readback<'a> {
    old_sources: &'a [Source],
    old_model: &'a Model<'a>,
    modified: Modified<'a>,
    mapping: &'a Mapping,
    graph: &'a EncodeGraph,
    keys: &'a HashMap<i64, String>,
    scope: Scope,
}

impl<'a> Readback<'a> {
    fn element(&self, r: ElemRef) -> &Element<'a> {
        match r {
            ElemRef::Old(i) => &self.old_model.elements[i],
            ElemRef::New(j) => &self.modified.elements[j],
        }
    }

    fn elem_place(&self, r: ElemRef) -> String {
        match r {
            ElemRef::Old(i) => self
                .old_model
                .place(self.old_model.elements[i].row, self.old_sources),
            ElemRef::New(j) => self.modified.place(self.modified.elements[j].row),
        }
    }

    fn untouched(&self) -> impl Iterator<Item = (usize, SourceIndex, &Element<'a>)> + '_ {
        self.old_model
            .elements
            .iter()
            .enumerate()
            .filter_map(|(i, elem)| {
                let source = self.old_model.group(elem.row).source;
                (!self.modified.contains(source)).then_some((i, source, elem))
            })
    }

    fn check_nodes(&self) -> Result<usize, CodecError> {
        let mut by_key: HashMap<&str, ElemRef> =
            HashMap::with_capacity(self.old_model.elements.len() + self.modified.elements.len());
        for (i, _, elem) in self.untouched() {
            by_key.insert(elem.key, ElemRef::Old(i));
        }
        for (j, elem) in self.modified.elements.iter().enumerate() {
            if let Some(other) = by_key.insert(elem.key, ElemRef::New(j)) {
                let place_new = self.elem_place(ElemRef::New(j));
                let place_other = self.elem_place(other);
                return Err(unreadable(CodecError::malformed(format!(
                    "{place_new}: the row keys node '{}', which the row at {place_other} keys already",
                    elem.key
                ))));
            }
        }

        let wanted: HashSet<&str> = self.keys.values().map(String::as_str).collect();
        for (_, _, elem) in self.untouched() {
            if !wanted.contains(elem.key) {
                return Err(fail(format!("'{}' appears", elem.key)));
            }
        }
        for elem in self.modified.elements {
            if !wanted.contains(elem.key) {
                return Err(fail(format!("'{}' appears", elem.key)));
            }
        }
        for node in &self.graph.nodes {
            let key = self.keys[&node.id].as_str();
            let found = by_key
                .get(key)
                .ok_or_else(|| fail(format!("'{key}' is missing")))?;
            let elem = self.element(*found);
            if node.labels != [self.mapping.nodes[elem.map].label.as_str()]
                || !same_props(elem.props, &node.props)
            {
                return Err(fail(format!(
                    "'{key}' reads back with other labels or properties"
                )));
            }
        }
        Ok(by_key.len())
    }

    fn check_rels(&self, key_count: usize) -> Result<(), CodecError> {
        let dirty_types = self.dirty_node_types();
        let unmodified_rechecks: IndexSet<usize> = self
            .mapping
            .rels
            .iter()
            .enumerate()
            .filter(|(_, rel)| {
                dirty_types.contains(rel.from.node.as_str())
                    || dirty_types.contains(rel.to.node.as_str())
            })
            .map(|(m, _)| m)
            .collect();
        let mod_tables: HashSet<usize> = self.modified.groups.iter().map(|g| g.table).collect();
        let modified_rechecks: Vec<&RelMap> = self
            .mapping
            .rels
            .iter()
            .filter(|rel| mod_tables.contains(&rel.table))
            .collect();

        let mut expected: ExpectedRels<'a> = HashMap::with_capacity(self.graph.rels.len());
        for rel in &self.graph.rels {
            expected
                .entry((&rel.rel_type, &self.keys[&rel.start], &self.keys[&rel.end]))
                .or_default()
                .push(&rel.props);
        }

        for link in &self.old_model.links {
            if unmodified_rechecks.contains(&link.map)
                || self
                    .modified
                    .contains(self.old_model.group(link.row).source)
            {
                continue;
            }
            if let Join::Nodes { start, end, props } = &link.join {
                consume_rel(
                    &mut expected,
                    &self.mapping.rels[link.map].rel_type,
                    self.old_model.elements[*start].key,
                    self.old_model.elements[*end].key,
                    props,
                )?;
            }
        }

        if !unmodified_rechecks.is_empty() || !modified_rechecks.is_empty() {
            let index = self.build_element_index(key_count);
            if !unmodified_rechecks.is_empty() {
                let slice = GroupSlice {
                    groups: self
                        .old_model
                        .groups
                        .iter()
                        .filter(|g| !self.modified.contains(g.source))
                        .map(|g| (g.source, g))
                        .collect(),
                    rows: &self.old_model.rows,
                    sources: self.old_sources,
                };
                for &m in &unmodified_rechecks {
                    self.recheck_groups(&self.mapping.rels[m], &slice, &index, &mut expected)?;
                }
            }
            if !modified_rechecks.is_empty() {
                let slice = GroupSlice {
                    groups: self
                        .modified
                        .groups
                        .iter()
                        .map(|g| (self.modified.orig[g.source.0], g))
                        .collect(),
                    rows: self.modified.rows,
                    sources: self.modified.sources,
                };
                for rel in modified_rechecks {
                    self.recheck_groups(rel, &slice, &index, &mut expected)?;
                }
            }
        }

        match expected.iter().find(|(_, left)| !left.is_empty()) {
            Some(((rel_type, start, end), _)) => {
                Err(fail(format!("({start})-[:{rel_type}]->({end}) is missing")))
            }
            None => Ok(()),
        }
    }

    fn build_element_index(&self, key_count: usize) -> ElementIndex<'a, ElemRef> {
        let mut index: ElementIndex<'a, ElemRef> = HashMap::with_capacity(key_count);
        for (i, source, elem) in self.untouched() {
            index
                .entry((self.mapping.nodes[elem.map].node.as_str(), elem.values))
                .or_default()
                .push((source, ElemRef::Old(i)));
        }
        for (j, elem) in self.modified.elements.iter().enumerate() {
            let source = self.modified.orig_source(elem.row);
            index
                .entry((self.mapping.nodes[elem.map].node.as_str(), elem.values))
                .or_default()
                .push((source, ElemRef::New(j)));
        }
        index
    }

    fn recheck_groups(
        &self,
        rel: &'a RelMap,
        slice: &GroupSlice<'a>,
        index: &ElementIndex<'a, ElemRef>,
        expected: &mut ExpectedRels<'a>,
    ) -> Result<(), CodecError> {
        let owner = format!(":{} relationship", rel.rel_type);
        let table = &self.mapping.tables[rel.table];
        for &(source, group) in slice.groups.iter().filter(|(_, g)| g.table == rel.table) {
            let site = Site {
                table,
                source,
                scope: self.scope,
                owner: &owner,
            };
            for r in group.rows() {
                let cells = slice.rows[r].cells;
                let place = || group.place(r, slice.sources);
                let (from, to) = (
                    join_end(cells, &rel.from, "from", index, site, place).map_err(unreadable)?,
                    join_end(cells, &rel.to, "to", index, site, place).map_err(unreadable)?,
                );
                if let (Joined::Node(start), Joined::Node(end)) = (from, to) {
                    let props = decode_row_props(cells, &rel.props, table, &owner, place)
                        .map_err(unreadable)?;
                    consume_rel(
                        expected,
                        &rel.rel_type,
                        self.element(start).key,
                        self.element(end).key,
                        &props,
                    )?;
                }
            }
        }
        Ok(())
    }

    fn dirty_node_types(&self) -> HashSet<&'a str> {
        if self.modified.set.is_empty() || self.mapping.rels.is_empty() {
            return HashSet::new();
        }
        type SigMap<'a> = HashMap<(SourceIndex, &'a str, &'a [KeyValue]), Vec<&'a str>>;
        let mut old_sigs: SigMap<'a> = HashMap::new();
        for elem in &self.old_model.elements {
            let source = self.old_model.group(elem.row).source;
            if self.modified.contains(source) {
                old_sigs
                    .entry((
                        source,
                        self.mapping.nodes[elem.map].node.as_str(),
                        elem.values,
                    ))
                    .or_default()
                    .push(elem.key);
            }
        }
        let mut new_sigs: SigMap<'a> = HashMap::new();
        for elem in self.modified.elements {
            let source = self.modified.orig_source(elem.row);
            new_sigs
                .entry((
                    source,
                    self.mapping.nodes[elem.map].node.as_str(),
                    elem.values,
                ))
                .or_default()
                .push(elem.key);
        }
        for list in old_sigs.values_mut() {
            list.sort_unstable();
        }
        for list in new_sigs.values_mut() {
            list.sort_unstable();
        }
        let mut dirty = HashSet::new();
        for (k, v) in &old_sigs {
            if new_sigs.get(k) != Some(v) {
                dirty.insert(k.1);
            }
        }
        for (k, v) in &new_sigs {
            if old_sigs.get(k) != Some(v) {
                dirty.insert(k.1);
            }
        }
        dirty
    }
}

fn consume_rel<'k>(
    expected: &mut ExpectedRels<'k>,
    rel_type: &'k str,
    start: &'k str,
    end: &'k str,
    props: &Props,
) -> Result<(), CodecError> {
    let shape = (rel_type, start, end);
    let left = expected.get_mut(&shape).and_then(|left| {
        let at = left.iter().position(|p| same_props(p, props))?;
        Some(left.swap_remove(at))
    });
    if left.is_none() {
        return Err(fail(format!("({start})-[:{rel_type}]->({end}) appears")));
    }
    Ok(())
}

fn fail(detail: String) -> CodecError {
    refuse(format!("{PREFIX}: {detail}"))
}

fn unreadable(error: CodecError) -> CodecError {
    CodecError {
        kind: CodecErrorKind::Unsupported,
        message: format!("{PREFIX}: {}", error.message),
    }
}
