use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroUsize;
use std::ops::Range;

use relate_model::folder_codec::CodecError;

use crate::splice::{unsupported, Splices};
use crate::text::column;
use crate::yaml::{Kind, MapEntry, Node};

pub(super) struct Flow {
    open: usize,
    close: usize,
    spans: Vec<(usize, usize)>,
    removed: BTreeSet<usize>,
    added: Vec<String>,
}

impl Flow {
    pub(super) fn extend(&mut self, entries: &[String]) {
        self.added.extend_from_slice(entries);
    }

    pub(super) fn push(&mut self, item: String) {
        self.added.push(item);
    }

    pub(super) fn remove(&mut self, index: usize) {
        self.removed.insert(index);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum BlockKind {
    SoloMap(String),
    Map(NonZeroUsize),
    Seq(NonZeroUsize),
}

impl BlockKind {
    pub(super) fn map(first: &MapEntry, extra: usize) -> Self {
        if extra == 0 {
            match first.key.scalar() {
                Some(key) => Self::SoloMap(key.to_string()),
                None => Self::Map(NonZeroUsize::MIN),
            }
        } else {
            Self::Map(NonZeroUsize::MIN.saturating_add(extra))
        }
    }

    pub(super) fn seq(extra: usize) -> Self {
        Self::Seq(NonZeroUsize::MIN.saturating_add(extra))
    }

    fn empty(&self) -> &'static str {
        match self {
            Self::SoloMap(_) | Self::Map(_) => "{}",
            Self::Seq(_) => "[]",
        }
    }

    fn members(&self) -> usize {
        match self {
            Self::SoloMap(_) => 1,
            Self::Map(n) | Self::Seq(n) => n.get(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BlockGrowth {
    Shrinking,
    Growing,
}

#[derive(Debug)]
enum BlockOutcome {
    Empty(&'static str),
    Splice(BTreeMap<usize, Result<Range<usize>, CodecError>>),
    RefuseOnlyEntry(String),
}

fn settle_outcome(
    growth: BlockGrowth,
    kind: BlockKind,
    removed: BTreeMap<usize, Result<Range<usize>, CodecError>>,
) -> BlockOutcome {
    match (growth, kind) {
        (BlockGrowth::Shrinking, kind) if removed.len() == kind.members() => {
            BlockOutcome::Empty(kind.empty())
        }
        (BlockGrowth::Growing, BlockKind::SoloMap(key)) if !removed.is_empty() => {
            BlockOutcome::RefuseOnlyEntry(key)
        }
        (BlockGrowth::Shrinking | BlockGrowth::Growing, _) => BlockOutcome::Splice(removed),
    }
}

pub(super) struct Block {
    body: usize,
    end: usize,
    what: String,
    kind: BlockKind,
    removed: BTreeMap<usize, Result<Range<usize>, CodecError>>,
    growth: BlockGrowth,
}

impl Block {
    fn new(body: usize, end: usize, kind: BlockKind, what: &str) -> Self {
        Self {
            body,
            end,
            what: what.to_string(),
            kind,
            removed: BTreeMap::new(),
            growth: BlockGrowth::Shrinking,
        }
    }

    pub(super) fn grow(&mut self) {
        self.growth = BlockGrowth::Growing;
    }

    pub(super) fn remove(&mut self, index: usize, bytes: Result<Range<usize>, CodecError>) {
        self.removed.insert(index, bytes);
    }

    fn apply(self, splices: &mut Splices<'_>) -> Result<(), CodecError> {
        let range = self.body..self.end;
        let what = self.what;
        match settle_outcome(self.growth, self.kind, self.removed) {
            BlockOutcome::Empty(empty) => {
                splices.fit_splice(range, empty.to_string());
                Ok(())
            }
            BlockOutcome::RefuseOnlyEntry(key) => Err(unsupported(
                splices.path,
                format!("{what} cannot lose its only entry '{key}'"),
            )),
            BlockOutcome::Splice(removed) => {
                for bytes in removed.into_values() {
                    splices.splice(bytes?, String::new());
                }
                Ok(())
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Collections {
    flows: Vec<Flow>,
    blocks: Vec<Block>,
}

impl Collections {
    pub(super) fn flow(&mut self, collection: &Node) -> &mut Flow {
        let at = match self.flows.iter().position(|f| f.open == collection.body) {
            Some(at) => at,
            None => {
                let spans = match collection.kind() {
                    Kind::Seq { items, .. } => items.iter().map(|n| (n.start, n.end)).collect(),
                    Kind::Map { entries, .. } => {
                        entries.iter().map(|e| (e.key.start, e.value.end)).collect()
                    }
                    Kind::Scalar(_) => Vec::new(),
                };
                self.flows.push(Flow {
                    open: collection.body,
                    close: collection.end,
                    spans,
                    removed: BTreeSet::new(),
                    added: Vec::new(),
                });
                self.flows.len() - 1
            }
        };
        &mut self.flows[at]
    }

    pub(super) fn block(
        &mut self,
        node: &Node,
        what: &str,
        kind: impl FnOnce() -> BlockKind,
    ) -> &mut Block {
        let at = match self.blocks.iter().position(|b| b.body == node.body) {
            Some(at) => at,
            None => {
                self.blocks
                    .push(Block::new(node.body, node.end, kind(), what));
                self.blocks.len() - 1
            }
        };
        &mut self.blocks[at]
    }

    pub(super) fn apply(self, splices: &mut Splices<'_>) -> Result<(), CodecError> {
        for flow in self.flows {
            resolve_flow(flow, splices);
        }
        for block in self.blocks {
            block.apply(splices)?;
        }
        Ok(())
    }
}

fn resolve_flow(flow: Flow, splices: &mut Splices<'_>) {
    let Flow {
        open,
        close,
        spans,
        removed,
        added,
    } = flow;
    let Some(&(first, _)) = spans.first() else {
        splices.splice(open + 1..close - 1, added.join(", "));
        return;
    };
    let text = splices.text;
    let sep = if text[open..first].contains('\n') {
        format!(",\n{}", " ".repeat(column(text, first)))
    } else {
        ", ".to_string()
    };
    let last_end = spans[spans.len() - 1].1;
    let Some(kept) = (0..spans.len()).rev().find(|i| !removed.contains(i)) else {
        if added.is_empty() {
            splices.splice(open + 1..close - 1, String::new());
        } else {
            splices.splice(first..last_end, added.join(&sep));
        }
        return;
    };
    for &i in &removed {
        if i < kept {
            splices.splice(spans[i].0..spans[i + 1].0, String::new());
        } else {
            splices.splice(spans[i - 1].1..spans[i].1, String::new());
        }
    }
    let text: String = added.iter().map(|entry| format!("{sep}{entry}")).collect();
    if !text.is_empty() {
        splices.splice(last_end..last_end, text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nz(n: usize) -> NonZeroUsize {
        NonZeroUsize::new(n).unwrap()
    }

    fn settle(block: Block) -> BlockOutcome {
        settle_outcome(block.growth, block.kind, block.removed)
    }

    #[test]
    fn block_kind_empty_literals_and_members() {
        assert_eq!(BlockKind::SoloMap("k".into()).empty(), "{}");
        assert_eq!(BlockKind::SoloMap("k".into()).members(), 1);
        assert_eq!(BlockKind::Map(nz(3)).empty(), "{}");
        assert_eq!(BlockKind::Map(nz(3)).members(), 3);
        assert_eq!(BlockKind::Seq(nz(2)).empty(), "[]");
        assert_eq!(BlockKind::Seq(nz(2)).members(), 2);
        assert_eq!(BlockKind::seq(0).members(), 1);
        assert_eq!(BlockKind::seq(2).members(), 3);
    }

    #[test]
    fn solo_map_transitions_cover_grow_remove_and_conflict_in_both_orders() {
        let mut grow_only = Block::new(0, 7, BlockKind::SoloMap("only".into()), "m");
        grow_only.grow();
        assert!(matches!(
            settle(grow_only),
            BlockOutcome::Splice(ref removed) if removed.is_empty()
        ));

        let mut remove_only = Block::new(0, 7, BlockKind::SoloMap("only".into()), "m");
        remove_only.remove(0, Ok(0..7));
        assert!(matches!(settle(remove_only), BlockOutcome::Empty("{}")));

        let mut remove_then_grow = Block::new(0, 7, BlockKind::SoloMap("only".into()), "m");
        remove_then_grow.remove(0, Ok(0..7));
        remove_then_grow.grow();
        assert!(matches!(
            settle(remove_then_grow),
            BlockOutcome::RefuseOnlyEntry(ref key) if key == "only"
        ));

        let mut grow_then_remove = Block::new(0, 7, BlockKind::SoloMap("only".into()), "m");
        grow_then_remove.grow();
        grow_then_remove.remove(0, Ok(0..7));
        assert!(matches!(
            settle(grow_then_remove),
            BlockOutcome::RefuseOnlyEntry(ref key) if key == "only"
        ));
    }

    #[test]
    fn multi_entry_map_and_seq_transitions() {
        let mut all_removed_map = Block::new(0, 10, BlockKind::Map(nz(2)), "m");
        all_removed_map.remove(0, Ok(0..5));
        all_removed_map.remove(1, Ok(5..10));
        assert!(matches!(settle(all_removed_map), BlockOutcome::Empty("{}")));

        let mut partial_map = Block::new(0, 10, BlockKind::Map(nz(2)), "m");
        partial_map.remove(0, Ok(0..5));
        assert!(matches!(
            settle(partial_map),
            BlockOutcome::Splice(ref removed) if removed.len() == 1
        ));

        let mut removed_then_grown_map = Block::new(0, 10, BlockKind::Map(nz(2)), "m");
        removed_then_grown_map.remove(0, Ok(0..5));
        removed_then_grown_map.remove(1, Ok(5..10));
        removed_then_grown_map.grow();
        assert!(matches!(
            settle(removed_then_grown_map),
            BlockOutcome::Splice(ref removed) if removed.len() == 2
        ));

        let mut grown_then_removed_map = Block::new(0, 10, BlockKind::Map(nz(2)), "m");
        grown_then_removed_map.grow();
        grown_then_removed_map.remove(0, Ok(0..5));
        grown_then_removed_map.remove(1, Ok(5..10));
        assert!(matches!(
            settle(grown_then_removed_map),
            BlockOutcome::Splice(ref removed) if removed.len() == 2
        ));

        let mut emptied_seq = Block::new(0, 4, BlockKind::Seq(nz(1)), "s");
        emptied_seq.remove(0, Ok(0..4));
        assert!(matches!(settle(emptied_seq), BlockOutcome::Empty("[]")));

        let mut grown_seq = Block::new(0, 4, BlockKind::Seq(nz(1)), "s");
        grown_seq.remove(0, Ok(0..4));
        grown_seq.grow();
        assert!(matches!(
            settle(grown_seq),
            BlockOutcome::Splice(ref removed) if removed.len() == 1
        ));

        let mut grow_first_seq = Block::new(0, 4, BlockKind::Seq(nz(1)), "s");
        grow_first_seq.grow();
        grow_first_seq.remove(0, Ok(0..4));
        assert!(matches!(
            settle(grow_first_seq),
            BlockOutcome::Splice(ref removed) if removed.len() == 1
        ));
    }
}
