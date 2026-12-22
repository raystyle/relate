use indexmap::IndexMap;
use relate_codec_yaml::{inline, Context, Syntax};
use relate_model::folder_codec::CodecError;
use relate_model::CypherValue;

use crate::declared::written;
use crate::encode::{CellEdit, Cells};
use crate::path::Seg;
use crate::table::{Column, DocCol};

pub(super) type Members = IndexMap<String, Tree>;

pub(super) enum Tree {
    Leaf(CypherValue),
    Map(Members),
}

impl Tree {
    pub(super) fn set(&mut self, segs: &[Seg], value: CypherValue) -> Result<(), String> {
        let taken = || "two columns write one member".to_string();
        let Some((seg, rest)) = segs.split_first() else {
            return match self {
                Tree::Map(members) if members.is_empty() => {
                    *self = Tree::Leaf(value);
                    Ok(())
                }
                _ => Err(taken()),
            };
        };
        let Seg::Member(name) = seg else {
            return Err("only missing mapping members can be created".into());
        };
        let Tree::Map(members) = self else {
            return Err(taken());
        };
        members
            .entry(name.clone())
            .or_insert_with(|| Tree::Map(Members::new()))
            .set(rest, value)
    }

    pub(super) fn merge(&mut self, other: Tree) -> Result<(), String> {
        match (self, other) {
            (Tree::Map(mine), Tree::Map(theirs)) => {
                for (name, tree) in theirs {
                    merge(mine, name, tree)?;
                }
                Ok(())
            }
            _ => Err("two changes write one member".into()),
        }
    }

    pub(super) fn render(&self, syntax: Syntax) -> Result<String, CodecError> {
        match self {
            Tree::Leaf(value) => render(value, syntax),
            Tree::Map(members) => {
                let members = members
                    .iter()
                    .map(|(name, tree)| entry(name, tree, Context::Flow, syntax))
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(format!("{{{}}}", members.join(", ")))
            }
        }
    }
}

/// `tree` added as member `name`, merged into what `members` holds there.
pub(super) fn merge(members: &mut Members, name: String, tree: Tree) -> Result<(), String> {
    match members.get_mut(&name) {
        Some(held) => held.merge(tree).map_err(|e| format!("'{name}': {e}")),
        None => {
            members.insert(name, tree);
            Ok(())
        }
    }
}

pub(super) fn render(value: &CypherValue, syntax: Syntax) -> Result<String, CodecError> {
    match value {
        CypherValue::List(items) => {
            let items = items
                .iter()
                .map(|item| inline(item, Context::Flow, syntax))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(format!("[{}]", items.join(", ")))
        }
        value => inline(value, Context::Flow, syntax),
    }
}

pub(super) fn entry(
    name: &str,
    tree: &Tree,
    context: Context,
    syntax: Syntax,
) -> Result<String, CodecError> {
    Ok(format!(
        "{}: {}",
        inline(&CypherValue::Str(name.to_string()), context, syntax)?,
        tree.render(syntax)?
    ))
}

pub(super) fn row_tree(columns: &[Column<DocCol>], cells: &Cells) -> Result<Tree, String> {
    let mut tree = Tree::Map(Members::new());
    for (column, edit) in columns.iter().zip(cells) {
        if let (DocCol::Path(segs), CellEdit::Set { value, .. }) = (&column.binding, edit) {
            tree.set(segs, written(value).into_owned())?;
        }
    }
    Ok(tree)
}
