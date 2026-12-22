//! The document views' lexical layer: paths (a small invertible subset
//! of JSONPath), the column bindings over them, and path selection over a
//! parsed document.

use relate_codec_yaml::Node;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Step {
    Member(String),
    Item(usize),
    Entries,
    Items,
}

impl Step {
    pub fn is_wild(&self) -> bool {
        matches!(self, Step::Entries | Step::Items)
    }

    /// The one segment a concrete step names; `None` for a wildcard.
    pub fn seg(&self) -> Option<Seg> {
        match self {
            Step::Member(name) => Some(Seg::Member(name.clone())),
            Step::Item(i) => Some(Seg::Item(*i)),
            Step::Entries | Step::Items => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum Seg {
    Member(String),
    Item(usize),
}

/// A column's `custom.relate.path` as written: a path under a document
/// row, the entry name or index the `n`-th wildcard of the row path
/// binds, or the file's path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Binding {
    Path(Vec<Step>),
    Key(usize),
    Index(usize),
    File,
}

impl Binding {
    pub fn parse(text: &str) -> Result<Self, String> {
        if text == "$file" {
            return Ok(Binding::File);
        }
        let bound = |name: &str| {
            text.strip_prefix(name)
                .and_then(|rest| rest.strip_prefix('('))
                .and_then(|rest| rest.strip_suffix(')'))
                .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
                .map(|n| n.parse::<usize>())
        };
        match (bound("$key"), bound("$index")) {
            (Some(n), _) => n.map(Binding::Key).map_err(|e| format!("'{text}': {e}")),
            (_, Some(n)) => n.map(Binding::Index).map_err(|e| format!("'{text}': {e}")),
            _ if text.starts_with('@') => parse_path(text, '@').map(Binding::Path),
            _ => Err(format!(
                "'{text}' is not an @-path, $key(n), $index(n) or $file"
            )),
        }
    }
}

pub(crate) fn parse_path(text: &str, root: char) -> Result<Vec<Step>, String> {
    let mut rest = text
        .strip_prefix(root)
        .ok_or_else(|| format!("'{text}' does not start with '{root}'"))?;
    let mut steps = Vec::new();
    while !rest.is_empty() {
        let bad = || format!("'{text}' has an invalid step at '{rest}'");
        if let Some(after) = rest.strip_prefix(".*") {
            steps.push(Step::Entries);
            rest = after;
        } else if let Some(after) = rest.strip_prefix('.') {
            let len = name_len(after);
            if len == 0 {
                return Err(bad());
            }
            steps.push(Step::Member(after[..len].to_string()));
            rest = &after[len..];
        } else if let Some(after) = rest.strip_prefix("[*]") {
            steps.push(Step::Items);
            rest = after;
        } else if let Some(after) = rest.strip_prefix("['") {
            let (name, after) = quoted(after).ok_or_else(bad)?;
            steps.push(Step::Member(name));
            rest = after;
        } else if let Some(after) = rest.strip_prefix('[') {
            let digits = after.bytes().take_while(u8::is_ascii_digit).count();
            let index = after[..digits].parse().map_err(|_| bad())?;
            rest = after[digits..].strip_prefix(']').ok_or_else(bad)?;
            steps.push(Step::Item(index));
        } else {
            return Err(bad());
        }
    }
    Ok(steps)
}

fn name_len(text: &str) -> usize {
    let mut chars = text.char_indices();
    match chars.next() {
        Some((_, c)) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return 0,
    }
    chars
        .find(|(_, c)| !(c.is_ascii_alphanumeric() || *c == '_' || *c == '-'))
        .map_or(text.len(), |(i, _)| i)
}

fn is_name(text: &str) -> bool {
    !text.is_empty() && name_len(text) == text.len()
}

fn quoted(text: &str) -> Option<(String, &str)> {
    let mut out = String::new();
    let mut chars = text.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '\\' => out.push(chars.next()?.1),
            '\'' => return text[i + 1..].strip_prefix(']').map(|rest| (out, rest)),
            c => out.push(c),
        }
    }
    None
}

/// A selected node, and its concrete path as segments, one per step of
/// the path that selected it.
pub(crate) struct Located<'n> {
    pub node: &'n Node,
    pub segs: Vec<Seg>,
}

impl<'n> Located<'n> {
    fn child(&self, child: &'n Node, seg: Seg) -> Located<'n> {
        let mut segs = self.segs.clone();
        segs.push(seg);
        Located { node: child, segs }
    }
}

pub(crate) fn child<'n>(node: &'n Node, seg: &Seg) -> Option<&'n Node> {
    match seg {
        Seg::Member(name) => node.get(name),
        Seg::Item(i) => node.item(*i),
    }
}

/// The node `segs` names under `node`; `None` when one is absent.
pub(crate) fn descend<'n>(node: &'n Node, segs: &[Seg]) -> Option<&'n Node> {
    segs.iter().try_fold(node, |node, seg| child(node, seg))
}

pub(crate) fn select<'n>(node: &'n Node, steps: &[Step]) -> Result<Vec<Located<'n>>, String> {
    let mut out = Vec::new();
    let start = Located {
        node,
        segs: Vec::new(),
    };
    walk(start, steps, &mut out)?;
    Ok(out)
}

fn walk<'n>(at: Located<'n>, steps: &[Step], out: &mut Vec<Located<'n>>) -> Result<(), String> {
    let Some((step, rest)) = steps.split_first() else {
        out.push(at);
        return Ok(());
    };
    if let Some(seg) = step.seg() {
        if let Some(child) = child(at.node, &seg) {
            walk(at.child(child, seg), rest, out)?;
        }
        return Ok(());
    }
    match (step, at.node.entries(), at.node.items()) {
        (Step::Entries, Some(entries), _) => {
            for entry in entries {
                let name = entry
                    .key()
                    .scalar()
                    .ok_or("a mapping key is not a scalar")?
                    .to_string();
                walk(at.child(entry.value(), Seg::Member(name)), rest, out)?;
            }
        }
        (Step::Items, _, Some(items)) => {
            for (i, child) in items.enumerate() {
                walk(at.child(child, Seg::Item(i)), rest, out)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Appends one segment to a path's spelling: a member as `.name` when it
/// is a plain name and `quote` does not ask for the quoted form.
fn push_seg(out: &mut String, seg: &Seg, quote: bool) {
    match seg {
        Seg::Member(name) if !quote && is_name(name) => {
            out.push('.');
            out.push_str(name);
        }
        Seg::Member(name) => {
            out.push_str("['");
            out.push_str(&name.replace('\\', "\\\\").replace('\'', "\\'"));
            out.push_str("']");
        }
        Seg::Item(i) => out.push_str(&format!("[{i}]")),
    }
}

/// `segs` spelled as the concrete path `pattern` resolves to: a member a
/// wildcard bound is always quoted, so the spelling stays stable.
pub(crate) fn concrete(root: char, pattern: &[Step], segs: &[Seg]) -> String {
    let mut out = root.to_string();
    for (step, seg) in pattern.iter().zip(segs) {
        push_seg(&mut out, seg, step.is_wild());
    }
    out
}

pub(crate) fn spell_segs(root: char, segs: &[Seg]) -> String {
    let mut out = root.to_string();
    for seg in segs {
        push_seg(&mut out, seg, false);
    }
    out
}
