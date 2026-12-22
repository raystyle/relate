//! Document rows written back through the YAML and JSON edit kit: a
//! changed cell sets, adds or removes what its column path names, a
//! changed `$key` of the row's own entry renames it, a deleted row leaves
//! its collection, and a new row joins the collection its rows path and
//! bindings name. Every other binding is the row's place: a change to it
//! is refused unless it is where the edits leave the row. Item drops and
//! renames move later rows, which [`Moves`] follows.

mod tree;

use std::collections::{BTreeSet, HashMap, HashSet};

use indexmap::map::Entry;
use indexmap::{IndexMap, IndexSet};
use relate_codec_yaml::{inline, Edits, ListItem, Node, Syntax};
use relate_model::folder_codec::CodecError;
use relate_model::CypherValue;

use self::tree::{entry, merge, render, row_tree, Members, Tree};
use super::{pin_file, unmovable, Batch, CellEdit, Cells, Placed, RowChange, Slot};
use crate::declared::{same, written};
use crate::keys::doc_key;
use crate::path::{child, descend, spell_segs, Seg, Step};
use crate::refuse;
use crate::rows::{Doc, DocGroup};
use crate::table::{Bound, Column, DocCol, Wild};

type DocBatch<'b, 'm> = Batch<'b, 'm, &'b DocGroup<'b>>;

/// Writes every group of one document, and answers where its kept and
/// new rows land.
pub(super) fn write(
    edits: &mut Edits,
    path: &str,
    doc: &Doc,
    batches: &[DocBatch],
) -> Result<Placed, CodecError> {
    let mut writer = Writer::new(path, doc, batches);
    for batch in batches {
        writer.table(edits, batch)?;
    }
    writer.flush(edits)
}

/// The item drops and entry renames in each collection, by its path.
#[derive(Default)]
struct Moves {
    drops: HashMap<Vec<Seg>, BTreeSet<usize>>,
    renames: HashMap<Vec<Seg>, HashMap<String, String>>,
}

impl Moves {
    fn relocate(&self, segs: &[Seg]) -> Vec<Seg> {
        let mut old = Vec::new();
        let mut new = Vec::new();
        for seg in segs {
            new.push(match seg {
                Seg::Member(name) => Seg::Member(
                    self.renames
                        .get(&old)
                        .and_then(|r| r.get(name))
                        .unwrap_or(name)
                        .clone(),
                ),
                Seg::Item(i) => {
                    Seg::Item(i - self.drops.get(&old).map_or(0, |d| d.range(..i).count()))
                }
            });
            old.push(seg.clone());
        }
        new
    }
}

/// A kept row's cell bound to a wildcard of its rows path, set to the
/// name or index the row must hold there once the edits are made.
struct Pin {
    what: String,
    wild: Wild,
    segs: Vec<Seg>,
    value: Option<CypherValue>,
}

#[derive(Default)]
struct MapOps {
    drop: IndexSet<String>,
    entries: Members,
}

#[derive(Default)]
struct SeqOps {
    drop: IndexSet<usize>,
    items: Vec<Tree>,
}

impl SeqOps {
    fn push_item(&mut self, tree: Tree) -> usize {
        let index = self.items.len();
        self.items.push(tree);
        index
    }
}

/// What one collection gains and loses.
enum CollectionOps<'s> {
    Map { node: &'s Node, ops: MapOps },
    Seq { node: &'s Node, ops: SeqOps },
}

impl<'s> CollectionOps<'s> {
    fn for_node(node: &'s Node) -> Option<Self> {
        if node.entries().is_some() {
            Some(Self::Map {
                node,
                ops: MapOps::default(),
            })
        } else if node.items().is_some() {
            Some(Self::Seq {
                node,
                ops: SeqOps::default(),
            })
        } else {
            None
        }
    }
}

struct Writer<'s> {
    path: &'s str,
    doc: &'s Doc,
    /// The deleted rows, by their paths.
    gone: HashSet<Vec<Seg>>,
    ops: IndexMap<Vec<Seg>, CollectionOps<'s>>,
    /// Each kept and new row's path before the moves.
    placed: Vec<(Slot, Vec<Seg>)>,
    pins: Vec<Pin>,
    moves: Moves,
}

impl<'s> Writer<'s> {
    fn new(path: &'s str, doc: &'s Doc, batches: &[DocBatch]) -> Self {
        let gone = batches
            .iter()
            .flat_map(|b| {
                b.at_rows(b.kind.segs)
                    .filter(|(r, _)| matches!(b.changes.rows[*r], RowChange::Delete))
                    .map(|(_, segs)| segs.clone())
            })
            .collect();
        Self {
            path,
            doc,
            gone,
            ops: IndexMap::new(),
            placed: Vec::new(),
            pins: Vec::new(),
            moves: Moves::default(),
        }
    }

    fn held(&self, segs: &[Seg]) -> &'s Node {
        descend(&self.doc.node, segs).expect("a row and its collections are in its document")
    }

    fn ops_of(&mut self, segs: &[Seg], node: &'s Node) -> Option<&mut CollectionOps<'s>> {
        match self.ops.entry(segs.to_vec()) {
            Entry::Occupied(entry) => Some(entry.into_mut()),
            Entry::Vacant(entry) => Some(entry.insert(CollectionOps::for_node(node)?)),
        }
    }

    fn map_ops(&mut self, segs: &[Seg], node: &'s Node) -> Option<&mut MapOps> {
        match self.ops_of(segs, node)? {
            CollectionOps::Map { ops, .. } => Some(ops),
            CollectionOps::Seq { .. } => None,
        }
    }

    fn seq_ops(&mut self, segs: &[Seg], node: &'s Node) -> Option<(usize, &mut SeqOps)> {
        let existing = node.items()?.len();
        match self.ops_of(segs, node)? {
            CollectionOps::Seq { ops, .. } => Some((existing, ops)),
            CollectionOps::Map { .. } => None,
        }
    }

    fn drop(&mut self, container: &[Seg], seg: &Seg, what: &str) -> Result<(), CodecError> {
        let node = self.held(container);
        match seg {
            Seg::Member(name) => {
                let Some(ops) = self.map_ops(container, node) else {
                    return Err(refuse(format!(
                        "{what}: {} is not a mapping",
                        spell_segs('$', container)
                    )));
                };
                ops.drop.insert(name.clone());
            }
            Seg::Item(index) => {
                let Some((_, ops)) = self.seq_ops(container, node) else {
                    return Err(refuse(format!(
                        "{what}: {} is not a list",
                        spell_segs('$', container)
                    )));
                };
                ops.drop.insert(*index);
            }
        }
        Ok(())
    }

    fn table(&mut self, edits: &mut Edits, batch: &DocBatch) -> Result<(), CodecError> {
        let part = batch.kind;
        let own_entry = |wild: &Wild| wild.bound == Bound::Key && wild.step + 1 == part.rows.len();
        for (r, segs) in batch.at_rows(part.segs) {
            let key = doc_key(batch.source.path(), part.rows, segs);
            match &batch.changes.rows[r] {
                RowChange::Delete => {
                    self.delete(segs, &key)?;
                    continue;
                }
                RowChange::Keep => {}
                RowChange::Write(cells) => {
                    for (column, edit) in part.columns.iter().zip(cells) {
                        if let CellEdit::Keep = edit {
                            continue;
                        }
                        let what = format!("{key} column '{}'", column.name);
                        let value = edit.value();
                        match &column.binding {
                            DocCol::Path(col_segs) => {
                                self.write(edits, segs, col_segs, value, &what)?
                            }
                            DocCol::Wild(wild) if own_entry(wild) => match segs.split_last() {
                                Some((Seg::Member(old), container)) => {
                                    self.rename(edits, container, old, value, &what)?
                                }
                                _ => return Err(unmovable(&what, &wild.to_string())),
                            },
                            DocCol::Wild(wild) => self.pins.push(Pin {
                                what,
                                wild: *wild,
                                segs: segs.clone(),
                                value: value.cloned(),
                            }),
                            DocCol::File => pin_file(edit, batch.source.path(), || what)?,
                        }
                    }
                }
            }
            self.placed.push((Slot::Row(r), segs.clone()));
        }
        for &a in batch.new {
            self.add(a, batch)?;
        }
        Ok(())
    }

    fn delete(&mut self, segs: &[Seg], key: &str) -> Result<(), CodecError> {
        let Some((seg, container)) = segs.split_last() else {
            return Err(refuse(format!(
                "deleting '{key}' is not supported: its row is the whole file"
            )));
        };
        let buried = (1..segs.len()).any(|n| self.gone.contains(&segs[..n]));
        if !buried {
            self.drop(container, seg, key)?;
        }
        Ok(())
    }

    fn write(
        &mut self,
        edits: &mut Edits,
        row_segs: &[Seg],
        path: &[Seg],
        value: Option<&CypherValue>,
        what: &str,
    ) -> Result<(), CodecError> {
        let value = value.map(written);
        let mut segs = row_segs.to_vec();
        let mut node = self.held(&segs);
        for (i, seg) in path.iter().enumerate() {
            if let Some(next) = child(node, seg) {
                node = next;
                segs.push(seg.clone());
                continue;
            }
            let Some(value) = value else {
                return Ok(());
            };
            let Some(ops) = self.map_ops(&segs, node) else {
                return Err(refuse(format!(
                    "{what}: {} is not a mapping",
                    spell_segs('$', &segs)
                )));
            };
            let Seg::Member(name) = seg else {
                return Err(refuse(format!(
                    "{what}: only missing mapping members can be created"
                )));
            };
            let mut tree = Tree::Map(Members::new());
            tree.set(&path[i + 1..], value.into_owned())
                .map_err(|e| refuse(format!("{what}: {e}")))?;
            return merge(&mut ops.entries, name.clone(), tree)
                .map_err(|e| refuse(format!("{what}: {e}")));
        }
        let parent = segs
            .split_last()
            .map(|(seg, container)| (self.held(container), seg));
        match (value, segs.split_last()) {
            (Some(value), _) => set(edits, node, parent, &value, self.doc.syntax, what),
            (None, Some((seg, container))) if !path.is_empty() => self.drop(container, seg, what),
            (None, _) => Err(refuse(format!(
                "{what}: the row's own value cannot be removed"
            ))),
        }
    }

    fn rename(
        &mut self,
        edits: &mut Edits,
        container: &[Seg],
        old: &str,
        value: Option<&CypherValue>,
        what: &str,
    ) -> Result<(), CodecError> {
        let Some(CypherValue::Str(new)) = value else {
            return Err(refuse(format!(
                "{what} names the row's entry; it takes a string"
            )));
        };
        let map = self.held(container);
        let renames = self.moves.renames.entry(container.to_vec()).or_default();
        if map.get(new).is_some() || renames.values().any(|v| v == new) {
            return Err(refuse(format!("{what}: the name '{new}' is taken")));
        }
        let entry = map
            .entry(old)
            .ok_or_else(|| refuse(format!("{what}: entry '{old}' is missing")))?;
        edits.replace(
            entry.key(),
            what,
            inline(
                &CypherValue::Str(new.clone()),
                map.content_context(),
                self.doc.syntax,
            )?,
        )?;
        renames.insert(old.to_string(), new.clone());
        Ok(())
    }

    fn add(&mut self, a: usize, batch: &DocBatch) -> Result<(), CodecError> {
        let part = batch.kind;
        let table = batch.table;
        let cells = &batch.changes.appends[a].row.cells;
        let what = format!("a new row of table '{}'", table.id);
        let fixed = || {
            refuse(format!(
                "{what}: its rows path names one fixed place; only a rows path ending in '.*' or '[*]' takes new rows"
            ))
        };
        let (last, outer) = part
            .rows
            .split_last()
            .filter(|(last, _)| last.is_wild())
            .ok_or_else(fixed)?;
        let bindings = Bindings {
            columns: part.columns,
            cells,
            what: &what,
        };
        let mut segs = Vec::new();
        let mut n = 0;
        for (step, at) in outer.iter().zip(0..) {
            segs.push(match step {
                Step::Member(name) => Seg::Member(name.clone()),
                Step::Item(i) => Seg::Item(*i),
                Step::Entries => Seg::Member(bindings.entry_name(n, at)?),
                Step::Items => Seg::Item(bindings.item_index(n, at)?),
            });
            n += usize::from(step.is_wild());
        }
        let path = self.path;
        let place = || format!("{path}#{}", spell_segs('$', &segs));
        let container = descend(&self.doc.node, &segs)
            .ok_or_else(|| refuse(format!("{what}: {} does not exist", place())))?;
        let tree = row_tree(part.columns, cells).map_err(|e| refuse(format!("{what}: {e}")))?;
        let last = match last {
            Step::Entries => {
                let name = bindings.entry_name(n, outer.len())?;
                let Some(ops) = self.map_ops(&segs, container) else {
                    return Err(refuse(format!("{what}: {} is not a mapping", place())));
                };
                if container.get(&name).is_some() || ops.entries.contains_key(&name) {
                    return Err(refuse(format!(
                        "{what}: {} already holds '{name}'",
                        place()
                    )));
                }
                ops.entries.insert(name.clone(), tree);
                Seg::Member(name)
            }
            Step::Items => {
                let Some((existing, ops)) = self.seq_ops(&segs, container) else {
                    return Err(refuse(format!("{what}: {} is not a list", place())));
                };
                let offset = ops.push_item(tree);
                Seg::Item(existing + offset)
            }
            Step::Member(_) | Step::Item(_) => return Err(fixed()),
        };
        segs.push(last);
        self.placed.push((Slot::New(a), segs));
        Ok(())
    }

    fn flush(mut self, edits: &mut Edits) -> Result<Placed, CodecError> {
        let syntax = self.doc.syntax;
        for (segs, ops) in self.ops {
            let what = format!("{}#{}", self.path, spell_segs('$', &segs));
            match ops {
                CollectionOps::Map { node, ops } => {
                    for name in &ops.drop {
                        edits.remove(node, &what, name)?;
                    }
                    let added = ops
                        .entries
                        .iter()
                        .map(|(name, tree)| entry(name, tree, node.content_context(), syntax))
                        .collect::<Result<Vec<_>, _>>()?;
                    edits.append(node, &what, &added)?;
                }
                CollectionOps::Seq { node, ops } => {
                    if !ops.drop.is_empty() {
                        self.moves
                            .drops
                            .entry(segs)
                            .or_default()
                            .extend(ops.drop.iter().copied());
                    }
                    for i in &ops.drop {
                        edits.remove_item(node, &what, *i)?;
                    }
                    for tree in &ops.items {
                        edits.push_item(node, &what, &tree.render(syntax)?)?;
                    }
                }
            }
        }
        for pin in &self.pins {
            let held = match (&self.moves.relocate(&pin.segs)[pin.wild.step], &pin.value) {
                (Seg::Member(name), Some(CypherValue::Str(value))) => name == value,
                (Seg::Item(i), Some(CypherValue::Int(value))) => {
                    i64::try_from(*i).is_ok_and(|i| i == *value)
                }
                _ => false,
            };
            if !held {
                return Err(unmovable(&pin.what, &pin.wild.to_string()));
            }
        }
        Ok(self
            .placed
            .iter()
            .map(|(slot, segs)| (*slot, self.moves.relocate(segs)))
            .collect())
    }
}

/// A new row's cells as the bindings of its rows path's wildcards.
struct Bindings<'c, 'm> {
    columns: &'c [Column<DocCol>],
    cells: &'c Cells<'m>,
    what: &'c str,
}

impl Bindings<'_, '_> {
    /// The value the first set cell binding `wild` holds.
    fn bound(&self, wild: Wild) -> Option<&CypherValue> {
        self.columns
            .iter()
            .zip(self.cells)
            .filter(|(c, _)| c.binding == DocCol::Wild(wild))
            .find_map(|(_, edit)| edit.value())
    }

    fn unbound(&self, n: usize) -> CodecError {
        refuse(format!(
            "{}: no column gives wildcard {n} of its rows path a value",
            self.what
        ))
    }

    /// The entry name the `n`-th wildcard, step `step`, binds.
    fn entry_name(&self, n: usize, step: usize) -> Result<String, CodecError> {
        match self.bound(Wild {
            bound: Bound::Key,
            n,
            step,
        }) {
            Some(CypherValue::Str(name)) => Ok(name.clone()),
            _ => Err(self.unbound(n)),
        }
    }

    /// The item index the `n`-th wildcard, step `step`, binds.
    fn item_index(&self, n: usize, step: usize) -> Result<usize, CodecError> {
        match self.bound(Wild {
            bound: Bound::Index,
            n,
            step,
        }) {
            Some(CypherValue::Int(i)) => usize::try_from(*i)
                .map_err(|_| refuse(format!("{}: index {i} is negative", self.what))),
            _ => Err(self.unbound(n)),
        }
    }
}

/// Writes `value` over `node`, which sits in `parent` under its segment.
fn set(
    edits: &mut Edits,
    node: &Node,
    parent: Option<(&Node, &Seg)>,
    value: &CypherValue,
    syntax: Syntax,
    what: &str,
) -> Result<(), CodecError> {
    match (value, node.items(), parent) {
        (CypherValue::List(new), Some(items), Some((map, Seg::Member(key))))
            if !node.is_flow() && !new.is_empty() =>
        {
            let mut unused: Vec<&Node> = items.collect();
            let list: Vec<ListItem> = new
                .iter()
                .map(|value| {
                    match unused
                        .iter()
                        .position(|n| n.typed().is_some_and(|held| same(&held, value)))
                    {
                        Some(at) => ListItem::Keep(unused.remove(at)),
                        None => ListItem::Write(value.clone()),
                    }
                })
                .collect();
            edits.set_list(map, what, key, &list)
        }
        (CypherValue::List(_), _, _) => edits.replace(node, what, render(value, syntax)?),
        (value, _, _) if node.scalar().is_some() => edits.set_scalar(node, what, value),
        (value, _, _) => edits.replace(node, what, render(value, syntax)?),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collection_ops_classifies_mapping_sequence_and_scalar_nodes() {
        let map_node = relate_codec_yaml::parse("m.yaml", "a: 1\n").unwrap();
        let Some(CollectionOps::Map { mut ops, .. }) = CollectionOps::for_node(&map_node) else {
            panic!("expected map ops");
        };
        ops.drop.insert("a".into());
        ops.drop.insert("a".into());
        ops.drop.insert("b".into());
        ops.entries
            .insert("c".into(), Tree::Leaf(CypherValue::Int(1)));
        let dropped: Vec<&str> = ops.drop.iter().map(String::as_str).collect();
        assert_eq!(dropped, ["a", "b"]);
        assert_eq!(ops.entries.len(), 1);

        let seq_node = relate_codec_yaml::parse("s.yaml", "- 1\n- 2\n").unwrap();
        let Some(CollectionOps::Seq { mut ops, .. }) = CollectionOps::for_node(&seq_node) else {
            panic!("expected seq ops");
        };
        ops.drop.insert(1);
        ops.drop.insert(1);
        ops.drop.insert(0);
        assert_eq!(ops.push_item(Tree::Leaf(CypherValue::Int(10))), 0);
        assert_eq!(ops.push_item(Tree::Leaf(CypherValue::Int(20))), 1);
        let dropped: Vec<usize> = ops.drop.iter().copied().collect();
        assert_eq!(dropped, [1, 0]);
        assert_eq!(ops.items.len(), 2);

        let scalar_node = relate_codec_yaml::parse("v.yaml", "42\n").unwrap();
        assert!(CollectionOps::for_node(&scalar_node).is_none());
    }
}
