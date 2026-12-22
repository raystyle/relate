//! A YAML document as a tree whose every node knows its byte range in the
//! source text, built from `saphyr_parser` events and their span markers.
//! A scalar's range is its source token (quotes and block headers
//! included, a block scalar's trailing blank lines excluded); a block
//! collection's range runs from its first token to the end of its last
//! descendant. A node's range starts at its properties (anchor, tag);
//! its content starts at `body`. An alias's range is its own `*name` token.
//!
//! An anchored node is stored once. An alias shares it: its content is a
//! view of the anchored node built the first time it is read, one level at
//! a time, so a document whose aliases nest (the "billion laughs") costs
//! only what a reader visits. What a reader can visit is bounded too: the
//! document's expanded size — every alias counted as the nodes it stands
//! for — is checked against a budget at parse, and a document over it is
//! refused.

mod parse;

use std::cell::{Cell, OnceCell};
use std::rc::Rc;

use relate_markdown::yaml_scalar::{Context, Plain};
use relate_model::CypherValue;
use saphyr_parser::ScalarStyle;

pub use self::parse::parse;

/// A mapping entry: its key node and its value node.
#[derive(Debug)]
pub struct MapEntry {
    pub(crate) key: Rc<Node>,
    pub(crate) value: Rc<Node>,
}

impl MapEntry {
    pub fn key(&self) -> &Node {
        &self.key
    }

    pub fn value(&self) -> &Node {
        &self.value
    }
}

#[derive(Debug)]
pub(crate) enum Kind {
    Scalar(Scalar),
    Seq { flow: bool, items: Vec<Rc<Node>> },
    Map { flow: bool, entries: Vec<MapEntry> },
}

/// A scalar's text, the style its token was written in, and the value the
/// core schema resolves it to (a quoted or tagged scalar is a string).
#[derive(Debug, Clone)]
pub(crate) struct Scalar {
    text: Rc<str>,
    pub(crate) style: ScalarStyle,
    resolved: Plain,
}

impl Scalar {
    pub(super) fn new(text: Rc<str>, style: ScalarStyle, resolved: Plain) -> Self {
        Self {
            text,
            style,
            resolved,
        }
    }

    pub(crate) fn text(&self) -> &str {
        &self.text
    }

    pub(crate) fn typed(&self) -> CypherValue {
        match self.resolved {
            Plain::Null => CypherValue::Null,
            Plain::Bool(b) => CypherValue::Bool(b),
            Plain::Int(i) => CypherValue::Int(i),
            Plain::Float(f) => CypherValue::Float(f),
            Plain::Str => CypherValue::Str(self.text.to_string()),
        }
    }
}

#[derive(Debug)]
pub struct Node {
    pub start: usize,
    pub end: usize,
    /// Where the content starts, after the node's anchor and tag.
    pub(crate) body: usize,
    /// Whether the node is written inside a flow collection, where a plain
    /// scalar cannot hold a flow indicator.
    pub(crate) context: Context,
    pub(crate) origin: Origin,
}

/// Where a node's text and content come from, and so what editing it means.
#[derive(Debug)]
pub(crate) enum Origin {
    /// Written here, defining the anchor when it has one.
    Written { anchor: Option<Anchor>, kind: Kind },
    /// An alias token standing for the anchored node.
    Alias { anchor: Anchor, view: View },
    /// Part of what an alias stands for: its text is the anchored node's.
    InsideAlias(View),
}

/// The content of an alias, or of a node inside one: the written original,
/// seen through the alias, built on first read.
#[derive(Debug)]
pub(crate) struct View {
    of: Rc<Node>,
    kind: OnceCell<Kind>,
}

impl View {
    pub(super) fn of(node: &Rc<Node>) -> View {
        View {
            of: node.original(),
            kind: OnceCell::new(),
        }
    }

    fn kind(&self) -> &Kind {
        self.kind.get_or_init(|| self.of.kind().view())
    }
}

/// The anchor a node defines, and how many aliases in the document refer
/// to it.
#[derive(Debug, Clone)]
pub(crate) struct Anchor {
    pub(crate) id: usize,
    pub(crate) name: Rc<str>,
    refs: Rc<Cell<usize>>,
}

impl Anchor {
    pub(super) fn new(id: usize, name: Rc<str>) -> Self {
        Self {
            id,
            name,
            refs: Rc::new(Cell::new(0)),
        }
    }

    pub(super) fn add_ref(&self) {
        self.refs.set(self.refs.get() + 1);
    }

    pub(crate) fn refs(&self) -> usize {
        self.refs.get()
    }
}

impl Kind {
    /// This content as seen through an alias: every child a view.
    fn view(&self) -> Kind {
        let inside = |node: &Rc<Node>| Rc::new(Node::inside(node));
        match self {
            Kind::Scalar(scalar) => Kind::Scalar(scalar.clone()),
            Kind::Seq { flow, items } => Kind::Seq {
                flow: *flow,
                items: items.iter().map(inside).collect(),
            },
            Kind::Map { flow, entries } => Kind::Map {
                flow: *flow,
                entries: entries
                    .iter()
                    .map(|entry| MapEntry {
                        key: inside(&entry.key),
                        value: inside(&entry.value),
                    })
                    .collect(),
            },
        }
    }
}

impl Node {
    fn inside(node: &Rc<Node>) -> Node {
        Node {
            start: node.start,
            end: node.end,
            body: node.body,
            context: node.context,
            origin: Origin::InsideAlias(View::of(node)),
        }
    }

    fn view(&self) -> Option<&View> {
        match &self.origin {
            Origin::Written { .. } => None,
            Origin::Alias { view, .. } | Origin::InsideAlias(view) => Some(view),
        }
    }

    /// The written node this one's content is: itself, or what it views.
    fn original(self: &Rc<Self>) -> Rc<Node> {
        self.view()
            .map_or_else(|| Rc::clone(self), |view| Rc::clone(&view.of))
    }

    pub(crate) fn kind(&self) -> &Kind {
        match &self.origin {
            Origin::Written { kind, .. } => kind,
            Origin::Alias { view, .. } | Origin::InsideAlias(view) => view.kind(),
        }
    }

    pub fn scalar(&self) -> Option<&str> {
        match self.kind() {
            Kind::Scalar(scalar) => Some(scalar.text()),
            _ => None,
        }
    }

    /// The value a scalar holds under the core schema; `None` for a
    /// collection.
    pub fn typed(&self) -> Option<CypherValue> {
        match self.kind() {
            Kind::Scalar(scalar) => Some(scalar.typed()),
            _ => None,
        }
    }

    pub fn entries(&self) -> Option<&[MapEntry]> {
        match self.kind() {
            Kind::Map { entries, .. } => Some(entries),
            _ => None,
        }
    }

    pub fn items(&self) -> Option<impl DoubleEndedIterator<Item = &Node> + ExactSizeIterator> {
        match self.kind() {
            Kind::Seq { items, .. } => Some(items.iter().map(|item| &**item)),
            _ => None,
        }
    }

    pub fn item(&self, index: usize) -> Option<&Node> {
        self.items()?.nth(index)
    }

    pub fn entry(&self, key: &str) -> Option<&MapEntry> {
        self.entries()?
            .iter()
            .find(|entry| entry.key.scalar() == Some(key))
    }

    pub fn get(&self, key: &str) -> Option<&Node> {
        self.entry(key).map(MapEntry::value)
    }

    /// Every child: a sequence's items, a mapping's keys and values.
    pub(crate) fn children(&self) -> impl Iterator<Item = &Node> {
        self.items().into_iter().flatten().chain(
            self.entries()
                .into_iter()
                .flatten()
                .flat_map(|e| [e.key(), e.value()]),
        )
    }

    /// Whether this node is an alias or part of what one stands for: its
    /// text is not its own to edit.
    pub fn aliased(&self) -> bool {
        self.view().is_some()
    }

    pub(crate) fn is_block_scalar(&self) -> bool {
        matches!(
            self.kind(),
            Kind::Scalar(Scalar {
                style: ScalarStyle::Literal | ScalarStyle::Folded,
                ..
            })
        )
    }

    pub fn is_flow(&self) -> bool {
        match self.kind() {
            Kind::Seq { flow, .. } | Kind::Map { flow, .. } => *flow,
            Kind::Scalar(_) => false,
        }
    }

    /// Where a scalar written inside this collection sits.
    pub fn content_context(&self) -> Context {
        context_for_flow(self.is_flow())
    }
}

pub(super) fn context_for_flow(flow: bool) -> Context {
    if flow {
        Context::Flow
    } else {
        Context::Block
    }
}
