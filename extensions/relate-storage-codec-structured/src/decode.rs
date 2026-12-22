use std::collections::HashMap;

use relate_model::folder_codec::{CodecError, CodecGraph, CodecNode, CodecRel};

use crate::declared::Raw;
use crate::keys::{show, KeyValue};
use crate::mapping::{End, Mapping};
use crate::rows::{decode_row_props, Cells, Group, Props, Source, SourceIndex};
use crate::table::Table;

pub(crate) struct Row<'a> {
    pub group: usize,
    pub cells: &'a Cells,
}

pub(crate) struct Element<'a> {
    pub map: usize,
    pub row: usize,
    pub key: &'a str,
    pub values: &'a [KeyValue],
    pub props: &'a Props,
}

pub(crate) struct Link {
    pub map: usize,
    pub row: usize,
    pub join: Join,
}

pub(crate) enum Join {
    Nodes {
        start: usize,
        end: usize,
        props: Props,
    },
    Elsewhere,
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum Scope {
    Folder,
    Part,
}

#[derive(Clone, Copy)]
pub(crate) struct Site<'a> {
    pub table: &'a Table,
    pub source: SourceIndex,
    pub scope: Scope,
    pub owner: &'a str,
}

pub(crate) struct Model<'a> {
    pub groups: Vec<Group<'a>>,
    pub rows: Vec<Row<'a>>,
    pub elements: Vec<Element<'a>>,
    pub links: Vec<Link>,
}

pub(crate) enum Joined<T> {
    Empty,
    Node(T),
    Elsewhere,
}

pub(crate) enum Resolved<T> {
    One(T),
    None,
    Many,
}

pub(crate) type ElementIndex<'e, T> = HashMap<(&'e str, &'e [KeyValue]), Vec<(SourceIndex, T)>>;

impl<'a> Model<'a> {
    pub fn decode(
        sources: &'a [Source],
        mapping: &'a Mapping,
        scope: Scope,
    ) -> Result<Self, CodecError> {
        let (groups, rows, elements) = collect_groups_rows_elements(sources, mapping);
        let mut model = Self {
            groups,
            rows,
            elements,
            links: Vec::new(),
        };
        model.check_unique_keys(sources)?;
        model.links(sources, mapping, scope)?;
        Ok(model)
    }

    pub fn group(&self, r: usize) -> &Group<'a> {
        &self.groups[self.rows[r].group]
    }

    pub fn place(&self, r: usize, sources: &[Source]) -> String {
        self.group(r).place(r, sources)
    }

    fn rows_of(&self, table: usize) -> impl Iterator<Item = usize> + '_ {
        self.groups
            .iter()
            .filter(move |g| g.table == table)
            .flat_map(Group::rows)
    }

    fn check_unique_keys(&self, sources: &[Source]) -> Result<(), CodecError> {
        let mut keys: HashMap<&str, usize> = HashMap::with_capacity(self.elements.len());
        for (i, element) in self.elements.iter().enumerate() {
            if let Some(other) = keys.insert(element.key, i) {
                return Err(CodecError::malformed(format!(
                    "{}: the row keys node '{}', which the row at {} keys already",
                    self.place(element.row, sources),
                    element.key,
                    self.place(self.elements[other].row, sources)
                )));
            }
        }
        Ok(())
    }

    fn links(
        &mut self,
        sources: &[Source],
        mapping: &Mapping,
        scope: Scope,
    ) -> Result<(), CodecError> {
        if mapping.rels.is_empty() {
            return Ok(());
        }
        let mut index: ElementIndex<'_, usize> = HashMap::with_capacity(self.elements.len());
        for (i, element) in self.elements.iter().enumerate() {
            index
                .entry((mapping.nodes[element.map].node.as_str(), element.values))
                .or_default()
                .push((self.group(element.row).source, i));
        }
        let mut links = Vec::new();
        for (m, rel) in mapping.rels.iter().enumerate() {
            let owner = format!(":{} relationship", rel.rel_type);
            let table = &mapping.tables[rel.table];
            for r in self.rows_of(rel.table) {
                let site = Site {
                    table,
                    source: self.group(r).source,
                    scope,
                    owner: &owner,
                };
                let place = || self.place(r, sources);
                let cells = self.rows[r].cells;
                let (from, to) = (
                    join_end(cells, &rel.from, "from", &index, site, place)?,
                    join_end(cells, &rel.to, "to", &index, site, place)?,
                );
                let join = match (from, to) {
                    (Joined::Node(start), Joined::Node(end)) => Join::Nodes {
                        start,
                        end,
                        props: decode_row_props(cells, &rel.props, table, &owner, place)?,
                    },
                    (Joined::Elsewhere, _) | (_, Joined::Elsewhere) => Join::Elsewhere,
                    _ => continue,
                };
                links.push(Link {
                    map: m,
                    row: r,
                    join,
                });
            }
        }
        self.links = links;
        Ok(())
    }

    pub fn graph(&self, mapping: &Mapping) -> CodecGraph {
        CodecGraph {
            nodes: self
                .elements
                .iter()
                .map(|e| CodecNode {
                    key: e.key.to_string(),
                    labels: vec![mapping.nodes[e.map].label.clone()],
                    props: e.props.clone(),
                })
                .collect(),
            rels: self
                .links
                .iter()
                .filter_map(|l| match &l.join {
                    Join::Nodes { start, end, props } => Some(CodecRel {
                        rel_type: mapping.rels[l.map].rel_type.clone(),
                        start: self.elements[*start].key.to_string(),
                        end: self.elements[*end].key.to_string(),
                        props: props.clone(),
                    }),
                    Join::Elsewhere => None,
                })
                .collect(),
        }
    }
}

pub(crate) fn collect_groups_rows_elements<'a>(
    sources: &'a [Source],
    mapping: &'a Mapping,
) -> (Vec<Group<'a>>, Vec<Row<'a>>, Vec<Element<'a>>) {
    let mut groups = Vec::new();
    let mut rows = Vec::new();
    let mut elements_by_map: Vec<Vec<Element<'a>>> =
        (0..mapping.nodes.len()).map(|_| Vec::new()).collect();
    for t in 0..mapping.tables.len() {
        for (s, source) in sources.iter().enumerate() {
            let Some(cached_table) = source.cached.tables.iter().find(|ct| ct.table == t) else {
                continue;
            };
            let first = rows.len();
            let group_idx = groups.len();
            let group = Group::from_cached(SourceIndex(s), t, cached_table, first);
            rows.extend(cached_table.cells.iter().map(|cells| Row {
                group: group_idx,
                cells,
            }));
            for elem in &cached_table.elements {
                elements_by_map[elem.map].push(Element {
                    map: elem.map,
                    row: first + elem.local_row,
                    key: elem.key.as_str(),
                    values: elem.values.as_slice(),
                    props: &elem.props,
                });
            }
            groups.push(group);
        }
    }
    let total_elements: usize = elements_by_map.iter().map(Vec::len).sum();
    let mut elements = Vec::with_capacity(total_elements);
    for bucket in elements_by_map {
        elements.extend(bucket);
    }
    (groups, rows, elements)
}

pub(crate) fn join_end<T: Copy>(
    cells: &Cells,
    end: &End,
    side: &str,
    index: &ElementIndex<'_, T>,
    site: Site<'_>,
    place: impl Fn() -> String,
) -> Result<Joined<T>, CodecError> {
    let fail =
        |detail: String| CodecError::malformed(format!("{}: {}: {detail}", place(), site.owner));
    let Some(values) =
        end_values(cells, end, site.table).map_err(|e| fail(format!("{side} {e}")))?
    else {
        return Ok(Joined::Empty);
    };
    let named = |e: &str| fail(format!("{side} key {} {e} :{}", show(&values), end.label));
    match (
        resolve_in_index(index, &end.node, site.source, &values),
        site.scope,
    ) {
        (Resolved::One(element), _) => Ok(Joined::Node(element)),
        (Resolved::None, Scope::Part) => Ok(Joined::Elsewhere),
        (Resolved::None, Scope::Folder) => Err(named("names no")),
        (Resolved::Many, _) => Err(named("names more than one")),
    }
}

pub(crate) fn resolve_in_index<T: Copy>(
    index: &ElementIndex<'_, T>,
    end_node: &str,
    source: SourceIndex,
    values: &[KeyValue],
) -> Resolved<T> {
    let all = index
        .get(&(end_node, values))
        .map_or(&[][..], Vec::as_slice);
    let mut local = None;
    for &(elem_source, elem) in all {
        if elem_source == source && local.replace(elem).is_some() {
            return Resolved::Many;
        }
    }
    match (local, all) {
        (Some(one), _) => Resolved::One(one),
        (None, [(_, one)]) => Resolved::One(*one),
        (None, []) => Resolved::None,
        (None, _) => Resolved::Many,
    }
}

fn end_values(cells: &Cells, end: &End, table: &Table) -> Result<Option<Vec<KeyValue>>, String> {
    let held: Vec<Option<&Raw>> = end
        .columns
        .iter()
        .map(|c| cells[c.column].as_ref())
        .collect();
    if held.iter().all(Option::is_none) {
        return Ok(None);
    }
    held.into_iter()
        .zip(&end.columns)
        .map(|(cell, column)| {
            let raw = cell.ok_or("key is partly empty")?;
            let value = column.declared.read(raw).map_err(|misfit| {
                format!(
                    "key (column '{}') {}",
                    table.column_name(column.column),
                    misfit.detail
                )
            })?;
            column
                .kind
                .value(&value)
                .ok_or_else(|| format!("key holds no {}", column.kind.token()))
        })
        .collect::<Result<_, _>>()
        .map(Some)
}
