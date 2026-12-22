//! Group opener classification outside character classes: whether a `(`
//! opens a backtracking-only group (lookaround or atomic), a flag group
//! whose letters the walk re-spells, or a plain/named group that opens a
//! flag scope.

use super::flags::{FlagGroup, FlagTerminator};

/// What a `(` outside a character class opens, carrying the byte length
/// of its opening delimiter.
pub(super) enum GroupOpen<'a> {
    /// A group opener that routes to the backtracking engine: lookaround
    /// (`(?=`, `(?!`, `(?<=`, `(?<!`) or an atomic group (`(?>`).
    Backtracking(usize),
    /// A flag group with at least one letter (`(?flags)` or `(?flags:`).
    Flags(FlagGroup<'a>),
    /// Any other group opener that enters a flag scope: a capturing `(`,
    /// the flagless `(?:`, or a named group (`(?<name>`, `(?P<name>`,
    /// `(?'name'`).
    Scope(usize),
}

/// Scans forward from the start of a named group (`(?<name>`, `(?P<name>`,
/// `(?'name'`) or named backreference (`\k<name>`) to its closing ASCII
/// delimiter `close`, stopping at the first byte that cannot appear in a
/// group name.
///
/// Stopping at the first non-name byte guarantees O(n) total work across the
/// whole pattern even on repeated unterminated openers (`(?<(?<…`, `\k<\k<…`),
/// since neither `(` nor `\` is a name byte.
pub(super) fn group_name_end(rest: &str, close: u8) -> Option<usize> {
    for (idx, byte) in rest.bytes().enumerate() {
        if byte == close {
            return Some(idx);
        }
        if !(byte.is_ascii_alphanumeric() || byte == b'_') {
            return None;
        }
    }
    None
}

/// Reads the group a `(` at the start of `rest` opens, without
/// consuming anything.
pub(super) fn group_open(rest: &str) -> GroupOpen<'_> {
    let Some(body) = rest.strip_prefix("(?") else {
        return GroupOpen::Scope("(".len());
    };
    for prefix in ["<=", "<!", "=", "!", ">"] {
        if body.starts_with(prefix) {
            return GroupOpen::Backtracking("(?".len() + prefix.len());
        }
    }
    for (open, close) in [("<", b'>'), ("P<", b'>'), ("'", b'\'')] {
        if let Some(name) = body.strip_prefix(open) {
            return match group_name_end(name, close) {
                Some(end) => GroupOpen::Scope("(?".len() + open.len() + end + 1),
                None => GroupOpen::Scope("(".len()),
            };
        }
    }
    let end = body
        .find(|c: char| !(c.is_ascii_alphabetic() || c == '-'))
        .unwrap_or(body.len());
    let terminator = match body[end..].chars().next() {
        Some(')') => FlagTerminator::Set,
        Some(':') => FlagTerminator::Scoped,
        _ => return GroupOpen::Scope("(".len()),
    };
    if end == 0 {
        return GroupOpen::Scope(match terminator {
            FlagTerminator::Scoped => "(?:".len(),
            FlagTerminator::Set => "(".len(),
        });
    }
    GroupOpen::Flags(FlagGroup {
        letters: &body[..end],
        terminator,
    })
}
