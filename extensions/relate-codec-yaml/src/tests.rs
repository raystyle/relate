use relate_model::folder_codec::CodecError;
use relate_model::CypherValue;

use crate::{inline, parse, Edits, Node, Syntax};

mod anchors;
mod block;
mod flow;
mod parse;
mod splice;

fn str(s: &str) -> CypherValue {
    CypherValue::Str(s.to_string())
}

/// Rewrites the scalar under `key` in `map`.
fn set(e: &mut Edits, map: &Node, key: &str, value: &CypherValue) -> Result<(), CodecError> {
    let node = map.get(key).expect("the map holds the key");
    e.set_scalar(node, &format!("'{key}'"), value)
}

/// One `key: value` entry for `map`, rendered in `syntax`.
fn entry(map: &Node, key: &str, value: &CypherValue, syntax: Syntax) -> String {
    let context = map.content_context();
    format!(
        "{}: {}",
        inline(&str(key), context, syntax).unwrap(),
        inline(value, context, syntax).unwrap()
    )
}

fn edit(text: &str, syntax: Syntax, f: impl FnOnce(&mut Edits, &Node)) -> String {
    let root = parse("f", text).unwrap();
    let mut edits = Edits::new("f", text, syntax);
    f(&mut edits, &root);
    let out = edits.apply().unwrap();
    parse("f", &out).unwrap_or_else(|e| panic!("{out:?} reparses: {e}"));
    out
}

fn items(node: &Node) -> Vec<&Node> {
    node.items().expect("a sequence").collect()
}

/// The typed scalar at `path` in `text`, read through any alias.
fn scalar(text: &str, path: &[&str]) -> CypherValue {
    let root = parse("f", text).unwrap();
    let node = path.iter().fold(&root, |node, key| node.get(key).unwrap());
    node.typed()
        .unwrap_or_else(|| panic!("a scalar at {path:?}"))
}

fn scalars(text: &str, key: &str) -> Vec<CypherValue> {
    let root = parse("f", text).unwrap();
    items(root.get(key).unwrap())
        .into_iter()
        .map(|n| n.typed().expect("a scalar item"))
        .collect()
}
