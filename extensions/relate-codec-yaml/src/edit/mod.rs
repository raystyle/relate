//! Byte-range edits over one file's text: replace a value, append or
//! remove a mapping entry, append or remove a sequence item, rewrite a
//! block list. Every edit touches only the bytes of what changes. Flow
//! (inline) collections, which is every JSON object and array, take their
//! entries comma-aware and are resolved together at [`Edits::apply`], so
//! any mix of removals and appends on one collection composes. A block
//! collection's removals are resolved there too: one that loses every
//! member and gains none is written empty (`{}`, `[]`).
//!
//! A rewritten node keeps its anchor and tag in front of its new content.
//! Removing a node takes its anchors with it, so [`Edits::apply`] refuses
//! a batch that removes an anchor some alias it keeps still refers to.

mod collection;

use std::collections::{BTreeSet, HashMap};

use relate_model::folder_codec::CodecError;
use relate_model::CypherValue;

use self::collection::{BlockKind, Collections};
use crate::render::{inline, styled};
use crate::splice::{unsupported, Splices};
use crate::text::{break_before, column, line_end, line_indent, line_start};
use crate::yaml::{Anchor, Kind, MapEntry, Node, Origin, Scalar};
use crate::{Context, Syntax};

/// One item of a list [`Edits::set_list`] writes: an original item kept
/// as its own text, or a value written anew.
pub enum ListItem<'n> {
    Keep(&'n Node),
    Write(CypherValue),
}

pub struct Edits<'t> {
    splices: Splices<'t>,
    syntax: Syntax,
    collections: Collections,
    /// Anchors the edits remove, and per anchor the aliases they remove.
    dropped: Vec<Anchor>,
    unlinked: HashMap<usize, usize>,
}

impl<'t> Edits<'t> {
    pub fn new(path: &'t str, text: &'t str, syntax: Syntax) -> Self {
        Self::over(Splices::new(path, text), syntax)
    }

    /// Edits over byte splices already made beside them, which must not
    /// touch what the edits do: [`Edits::apply`] refuses an overlap.
    pub fn over(splices: Splices<'t>, syntax: Syntax) -> Self {
        Self {
            splices,
            syntax,
            collections: Collections::default(),
            dropped: Vec::new(),
            unlinked: HashMap::new(),
        }
    }

    fn text(&self) -> &'t str {
        self.splices.text
    }

    fn unsupported(&self, detail: impl std::fmt::Display) -> CodecError {
        unsupported(self.splices.path, detail)
    }

    fn check_editable(&self, collection: &Node, what: &str) -> Result<(), CodecError> {
        if collection.aliased() {
            return Err(self.unsupported(format!("{what} is an alias; it cannot be edited")));
        }
        Ok(())
    }

    /// The one rule for rewriting a node's content in place: its text is
    /// its own, and there is content to rewrite.
    fn in_place(&self, node: &Node, what: &str) -> Result<(), CodecError> {
        if node.aliased() || node.body == node.end {
            return Err(self.unsupported(format!(
                "{what} holds an alias or an empty value; it cannot be rewritten in place"
            )));
        }
        Ok(())
    }

    fn append_lines<'a>(&mut self, after: usize, pad: usize, lines: impl Iterator<Item = &'a str>) {
        let source = self.text();
        let end = line_end(source, after);
        let indent = " ".repeat(pad);
        let mut text = break_before(source, end).to_string();
        for line in lines {
            text.push_str(&indent);
            text.push_str(line);
            text.push('\n');
        }
        self.splices.splice(end..end, text);
    }

    /// Records the anchors and aliases removing `node` takes out.
    fn drop_node(&mut self, node: &Node) {
        match &node.origin {
            Origin::Alias { anchor, .. } => {
                *self.unlinked.entry(anchor.id).or_default() += 1;
                return;
            }
            Origin::InsideAlias(_) => return,
            Origin::Written {
                anchor: Some(anchor),
                ..
            } => self.dropped.push(anchor.clone()),
            Origin::Written { anchor: None, .. } => {}
        }
        self.drop_children(node);
    }

    fn drop_children(&mut self, node: &Node) {
        for child in node.children() {
            self.drop_node(child);
        }
    }

    /// Rewrites the scalar `node` in its original style.
    pub fn set_scalar(
        &mut self,
        node: &Node,
        what: &str,
        value: &CypherValue,
    ) -> Result<(), CodecError> {
        let Kind::Scalar(Scalar { style, .. }) = node.kind() else {
            return Err(self.unsupported(format!("{what} does not hold a scalar")));
        };
        self.in_place(node, what)?;
        let text = self.text();
        let region = &text[node.body..node.end];
        let header = region.split_once('\n').map_or(region, |(line, _)| line);
        let indent = if node.is_block_scalar() {
            region
                .split('\n')
                .skip(1)
                .find(|line| !line.trim().is_empty())
                .map(|line| line.len() - line.trim_start_matches(' ').len())
                .unwrap_or_else(|| line_indent(text, node.start) + 2)
        } else {
            0
        };
        let text = styled(value, *style, node.context, header, indent, self.syntax)?;
        self.splices.fit_splice(node.body..node.end, text);
        Ok(())
    }

    /// Adds `entries` to `map`: a block mapping takes them after its last
    /// entry, a flow one comma-aware at its end.
    pub fn append(&mut self, map: &Node, what: &str, entries: &[String]) -> Result<(), CodecError> {
        if entries.is_empty() {
            return Ok(());
        }
        self.check_editable(map, what)?;
        if let Kind::Map { flow: true, .. } = map.kind() {
            self.collections.flow(map).extend(entries);
            return Ok(());
        }
        let Some((first, rest)) = map.entries().and_then(<[MapEntry]>::split_first) else {
            return Err(self.unsupported(format!("{what} is not a block mapping written in place")));
        };
        let last = rest.last().unwrap_or(first);
        let pad = column(self.text(), first.key.start);
        self.append_lines(last.value.end, pad, entries.iter().map(String::as_str));
        self.collections
            .block(map, what, || BlockKind::map(first, rest.len()))
            .grow();
        Ok(())
    }

    /// Replaces `node`'s content with `text` verbatim, after its anchor and tag.
    pub fn replace(&mut self, node: &Node, what: &str, text: String) -> Result<(), CodecError> {
        self.in_place(node, what)?;
        self.splices.fit_splice(node.body..node.end, text);
        self.drop_children(node);
        Ok(())
    }

    pub fn remove(&mut self, map: &Node, what: &str, key: &str) -> Result<(), CodecError> {
        let Kind::Map { flow, entries } = map.kind() else {
            return Err(self.unsupported(format!("{what} is not a mapping")));
        };
        let (Some((first, rest)), Some(i)) = (
            entries.split_first(),
            entries.iter().position(|e| e.key.scalar() == Some(key)),
        ) else {
            return Err(self.unsupported(format!("{what} holds no '{key}'")));
        };
        self.check_editable(map, what)?;
        let MapEntry { key: k, value: v } = &entries[i];
        if *flow {
            self.collections.flow(map).remove(i);
        } else {
            let text = self.text();
            let start = line_start(text, k.start);
            let bytes = if text[start..k.start].trim().is_empty() {
                Ok(start..line_end(text, v.end))
            } else {
                match entries.get(i + 1) {
                    Some(MapEntry { key: next, .. }) => Ok(k.start..next.start),
                    None => {
                        Err(self.unsupported(format!("{what}: '{key}' cannot be removed in place")))
                    }
                }
            };
            self.collections
                .block(map, what, || BlockKind::map(first, rest.len()))
                .remove(i, bytes);
        }
        self.drop_node(k);
        self.drop_node(v);
        Ok(())
    }

    pub fn remove_item(&mut self, seq: &Node, what: &str, index: usize) -> Result<(), CodecError> {
        let Kind::Seq { flow, items } = seq.kind() else {
            return Err(self.unsupported(format!("{what} is not a sequence")));
        };
        let (Some((_, rest)), Some(item)) = (items.split_first(), items.get(index)) else {
            return Err(self.unsupported(format!("{what} holds no item {index}")));
        };
        self.check_editable(seq, what)?;
        if *flow {
            self.collections.flow(seq).remove(index);
        } else {
            let text = self.text();
            let before = text[..item.start].trim_end_matches(' ');
            let start = line_start(text, before.len());
            let alone = before
                .strip_suffix('-')
                .is_some_and(|p| p[start..].trim().is_empty());
            let bytes = if alone {
                Ok(start..line_end(text, item.end))
            } else {
                Err(self.unsupported(format!("{what}: item {index} cannot be removed in place")))
            };
            self.collections
                .block(seq, what, || BlockKind::seq(rest.len()))
                .remove(index, bytes);
        }
        self.drop_node(item);
        Ok(())
    }

    pub fn push_item(&mut self, seq: &Node, what: &str, item: &str) -> Result<(), CodecError> {
        let Kind::Seq { flow, items } = seq.kind() else {
            return Err(self.unsupported(format!("{what} is not a sequence")));
        };
        self.check_editable(seq, what)?;
        if *flow {
            self.collections.flow(seq).push(item.to_string());
            return Ok(());
        }
        let text = self.text();
        let Some((last, rest, dash)) = items.split_last().and_then(|(last, rest)| {
            let dash = text[..last.start].trim_end_matches(' ').strip_suffix('-')?;
            Some((last, rest, dash.len()))
        }) else {
            return Err(self.unsupported(format!("{what}: an item cannot be appended in place")));
        };
        let line = format!("- {item}");
        self.append_lines(last.end, column(text, dash), std::iter::once(line.as_str()));
        self.collections
            .block(seq, what, || BlockKind::seq(rest.len()))
            .grow();
        Ok(())
    }

    /// Rewrites the block sequence under `key` as `items`, which hold at
    /// least one item: an empty list has no block form.
    pub fn set_list(
        &mut self,
        map: &Node,
        what: &str,
        key: &str,
        items: &[ListItem],
    ) -> Result<(), CodecError> {
        if items.is_empty() {
            return Err(self.unsupported(format!(
                "{what}: '{key}' cannot be rewritten as an empty block list"
            )));
        }
        let Some(node) = map.get(key) else {
            return Err(self.unsupported(format!("{what} holds no '{key}'")));
        };
        let Kind::Seq {
            flow: false,
            items: old,
        } = node.kind()
        else {
            return Err(self.unsupported(format!("{what}: '{key}' is not a block sequence")));
        };
        self.in_place(node, what)?;
        let source = self.text();
        let pad = " ".repeat(column(source, node.body));
        let start = line_start(source, node.body);
        let end = line_end(source, node.end);
        let mut text = String::new();
        let mut kept = BTreeSet::new();
        for item in items {
            let item = match item {
                ListItem::Keep(original) => {
                    kept.insert(original.start);
                    source[original.start..original.end].to_string()
                }
                ListItem::Write(value) => inline(value, Context::Block, self.syntax)?,
            };
            text.push_str(&format!("{pad}- {item}\n"));
        }
        self.splices.fit_splice(start..end, text);
        for item in old.iter().filter(|item| !kept.contains(&item.start)) {
            self.drop_node(item);
        }
        Ok(())
    }

    /// Applies every edit through [`Splices::apply`], refusing a batch
    /// that removes an anchor an alias it keeps refers to.
    pub fn apply(mut self) -> Result<String, CodecError> {
        std::mem::take(&mut self.collections).apply(&mut self.splices)?;
        let path = self.splices.path;
        let out = self.splices.apply()?;
        for anchor in &self.dropped {
            let unlinked = self.unlinked.get(&anchor.id).copied().unwrap_or(0);
            let left = anchor.refs().saturating_sub(unlinked);
            if left > 0 {
                let name = &anchor.name;
                return Err(unsupported(
                    path,
                    format!(
                        "the anchor '&{name}' cannot be removed: {left} alias(es) '*{name}' still refer to it"
                    ),
                ));
            }
        }
        Ok(out)
    }
}
