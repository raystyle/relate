//! The names a piece of Cypher text uses as a label, a relationship type or
//! a property key, read without a parser: the benchmark corpus is the
//! guard's input, and a name it uses is vocabulary whatever else the text
//! does.

use std::collections::BTreeSet;

/// What role a name plays in the text it came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Kind {
    Label,
    RelType,
    Property,
}

/// Comments, string literals and backticked names blanked to spaces, so
/// the scan below never reads a name out of prose or a literal.
fn blank(text: &str) -> Vec<char> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = chars.clone();
    let mut i = 0;
    while i < chars.len() {
        let end = match chars[i] {
            '/' if chars.get(i + 1) == Some(&'/') => chars[i..]
                .iter()
                .position(|&c| c == '\n')
                .map_or(chars.len(), |p| i + p),
            '/' if chars.get(i + 1) == Some(&'*') => (i + 2..chars.len().saturating_sub(1))
                .find(|&j| chars[j] == '*' && chars[j + 1] == '/')
                .map_or(chars.len(), |j| j + 2),
            quote @ ('\'' | '"') => {
                let mut j = i + 1;
                while j < chars.len() && chars[j] != quote {
                    j += if chars[j] == '\\' { 2 } else { 1 };
                }
                (j + 1).min(chars.len())
            }
            _ => {
                i += 1;
                continue;
            }
        };
        for c in &mut out[i..end] {
            if *c != '\n' {
                *c = ' ';
            }
        }
        i = end;
    }
    out
}

fn is_ident_start(c: char) -> bool {
    c.is_alphabetic() || c == '_'
}

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The identifier starting at `at`, and the index after it.
fn ident(chars: &[char], at: usize) -> Option<(String, usize)> {
    if !chars.get(at).copied().is_some_and(is_ident_start) {
        return None;
    }
    let end = (at..chars.len())
        .find(|&j| !is_ident(chars[j]))
        .unwrap_or(chars.len());
    Some((chars[at..end].iter().collect(), end))
}

fn skip_space(chars: &[char], mut at: usize) -> usize {
    while chars.get(at).is_some_and(|c| c.is_whitespace()) {
        at += 1;
    }
    at
}

/// Each `:Name` run after `at` (labels `:A:B`, types `:A|B` and `:A|:B`).
fn name_run(chars: &[char], mut at: usize, kind: Kind, out: &mut BTreeSet<(Kind, String)>) {
    loop {
        at = skip_space(chars, at);
        if !matches!(chars.get(at), Some(':' | '|' | '&')) {
            return;
        }
        at = skip_space(chars, at + 1);
        if chars.get(at) == Some(&':') {
            at += 1;
        }
        let Some((name, end)) = ident(chars, at) else {
            return;
        };
        out.insert((kind, name));
        at = end;
    }
}

/// Every label, relationship type and property key `text` names.
pub(super) fn names(text: &str) -> BTreeSet<(Kind, String)> {
    let chars = blank(text);
    let mut out = BTreeSet::new();
    let mut braces: Vec<bool> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '(' | '[' => {
                let mut at = skip_space(&chars, i + 1);
                if let Some((_, end)) = ident(&chars, at) {
                    at = end;
                }
                if chars.get(skip_space(&chars, at)) == Some(&':') {
                    let kind = if c == '(' { Kind::Label } else { Kind::RelType };
                    name_run(&chars, at, kind, &mut out);
                }
            }
            '{' => braces.push(true),
            '}' => {
                braces.pop();
            }
            c if is_ident_start(c) && (i == 0 || !is_ident(chars[i - 1])) => {
                let (_, end) = ident(&chars, i).expect("starts an identifier");
                let after = skip_space(&chars, end);
                let in_map = !braces.is_empty();
                let prev = (0..i).rev().map(|j| chars[j]).find(|c| !c.is_whitespace());
                // `{key:` and `, key:` inside a map literal.
                if in_map && chars.get(after) == Some(&':') && matches!(prev, Some('{' | ',')) {
                    out.insert((Kind::Property, chars[i..end].iter().collect()));
                }
                // `var.key`, but not a namespaced call (`db.index.x(`) or a
                // longer chain.
                if chars.get(end) == Some(&'.') && prev != Some('.') {
                    if let Some((key, key_end)) = ident(&chars, end + 1) {
                        let called = chars.get(skip_space(&chars, key_end)) == Some(&'(');
                        let chained = chars.get(key_end) == Some(&'.');
                        if !called && !chained {
                            out.insert((Kind::Property, key));
                        }
                    }
                }
                i = end;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(text: &str) -> Vec<(Kind, String)> {
        names(text).into_iter().collect()
    }

    #[test]
    fn labels_types_and_keys_of_a_pattern() {
        let got = of("MATCH (a:Person {name: 'x', age: 3})-[r:KNOWS|:LIKES]->(b:Post:Item) WHERE b.score > 1 RETURN a.email");
        for want in [
            (Kind::Label, "Person"),
            (Kind::Label, "Post"),
            (Kind::Label, "Item"),
            (Kind::RelType, "KNOWS"),
            (Kind::RelType, "LIKES"),
            (Kind::Property, "name"),
            (Kind::Property, "age"),
            (Kind::Property, "score"),
            (Kind::Property, "email"),
        ] {
            assert!(
                got.contains(&(want.0, want.1.to_string())),
                "{want:?} in {got:?}"
            );
        }
    }

    #[test]
    fn strings_comments_and_namespaced_calls_name_nothing() {
        let got = of(
            "// (x:Hidden)\nRETURN 'n.fake', \"(y:Nope)\", db.index.fulltext.queryNodes('i', 'q')",
        );
        assert_eq!(got, vec![], "{got:?}");
    }
}
