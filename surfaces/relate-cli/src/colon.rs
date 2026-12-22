//! ADR-0946: a statement-initial `:` line is a shell command, the dot command
//! of the same name. This module owns the colon spelling and nothing else:
//! it maps a colon line onto the dot table's spelling before dispatch looks
//! the command up, and refuses the cypher-shell commands that have no dot
//! twin, so no second command table exists.

use std::borrow::Cow;

/// cypher-shell commands with no dot twin, each with why it is refused.
const UNSUPPORTED: &[(&str, &str)] = &[
    (
        ":use",
        "switching the session namespace is not a shell command here; use USE or --namespace",
    ),
    (
        ":source",
        "including a file is not a shell command here; pipe the file to relate instead",
    ),
    (":connect", "an embedded database has no remote session"),
    (":disconnect", "an embedded database has no remote session"),
    (
        ":impersonate",
        "an embedded database has no users to impersonate",
    ),
    (
        ":access-mode",
        "the access mode is fixed when the database opens; use --read-only",
    ),
    (
        ":sysinfo",
        "there is no server to describe; use .info for store metadata",
    ),
];

/// A statement ready to dispatch: the line (the dot spelling of the command
/// for a colon line) and the command word as the user typed it, for errors.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Resolved<'a> {
    pub(crate) line: Cow<'a, str>,
    pub(crate) typed: &'a str,
}

/// Classify a trimmed, non-blank statement: the line to dispatch (borrowed when
/// it is not a colon line, rewritten to the dot spelling of the same command
/// when it is), or the error for a cypher-shell command this shell declines,
/// which names the command. Only a leading `:` is a colon line; the command
/// word is case-sensitive, as the dot commands are.
pub(crate) fn resolve(stmt: &str) -> Result<Resolved<'_>, String> {
    let typed = stmt
        .split_whitespace()
        .next()
        .expect("a statement handed to dispatch is not blank");
    let Some(rest) = stmt.strip_prefix(':') else {
        return Ok(Resolved {
            line: Cow::Borrowed(stmt),
            typed,
        });
    };
    match UNSUPPORTED.iter().find(|(name, _)| *name == typed) {
        Some((name, why)) => Err(format!("Error: {name}: {why}")),
        None => Ok(Resolved {
            line: Cow::Owned(format!(".{rest}")),
            typed,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dot_or_cypher_line_is_dispatched_as_written() {
        assert_eq!(resolve(".begin").unwrap().line, ".begin");
        assert_eq!(resolve("RETURN 1").unwrap().line, "RETURN 1");
    }

    #[test]
    fn a_colon_line_becomes_its_dot_twin_with_its_arguments() {
        assert_eq!(resolve(":begin").unwrap().line, ".begin");
        assert_eq!(resolve(":param x => 1").unwrap().line, ".param x => 1");
    }

    #[test]
    fn every_unsupported_command_is_refused_by_name() {
        for (name, _) in UNSUPPORTED {
            let m = resolve(&format!("{name} arg")).unwrap_err();
            assert!(m.starts_with(&format!("Error: {name}: ")), "{m}");
        }
    }

    #[test]
    fn the_typed_word_keeps_its_colon_spelling() {
        assert_eq!(resolve(":frob x").unwrap().typed, ":frob");
    }

    #[test]
    fn a_longer_word_sharing_a_prefix_is_not_refused() {
        assert_eq!(resolve(":users").unwrap().line, ".users");
    }
}
