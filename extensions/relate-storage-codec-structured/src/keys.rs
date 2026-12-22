//! Element keys, `<file>#<rest>`. A text row's rest is its key values,
//! each with `\` escaping `\`, `,` and `$`, joined by `,`. A document
//! row's rest is its concrete rows path, which starts with an unescaped
//! `$`, so no text key spells a document key and no two value lists
//! spell one key.

use crate::path::{concrete, Seg, Step};

/// One value of a node key.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum KeyValue {
    Str(String),
    Int(i64),
}

impl KeyValue {
    fn escaped(&self) -> String {
        match self {
            KeyValue::Str(s) => s
                .replace('\\', "\\\\")
                .replace(',', "\\,")
                .replace('$', "\\$"),
            KeyValue::Int(i) => i.to_string(),
        }
    }
}

/// Key values as a message shows them: `('a', 1)`.
pub(crate) fn show(values: &[KeyValue]) -> String {
    let shown: Vec<String> = values
        .iter()
        .map(|v| match v {
            KeyValue::Str(s) => format!("'{s}'"),
            KeyValue::Int(i) => i.to_string(),
        })
        .collect();
    format!("({})", shown.join(", "))
}

/// A CSV or line row's key: its file and its key values.
pub(crate) fn text_key(path: &str, values: &[KeyValue]) -> String {
    let values: Vec<String> = values.iter().map(KeyValue::escaped).collect();
    format!("{path}#{}", values.join(","))
}

/// A document row's key: its file and concrete rows path.
pub(crate) fn doc_key(path: &str, rows: &[Step], segs: &[Seg]) -> String {
    format!("{path}#{}", concrete('$', rows, segs))
}
