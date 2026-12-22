//! Shared markdown-vault fixture builders for storage, engine, and CLI tests.

use std::path::{Path, PathBuf};

/// `Person/Ada.md` note written by [`seed_markdown_wikilink_vault`].
pub const ADA_NOTE: &str =
    "---\ntype: Person\nname: Ada\nKNOWS:\n  - \"[[Grace]]\"\n---\n\nAnalytical engine pioneer.\n";

/// `Person/Grace.md` note written by [`seed_markdown_wikilink_vault`].
pub const GRACE_NOTE: &str = "---\ntype: Person\nname: Grace\n---\n\nCompiler pioneer.\n";

/// Seed a two-note unbootstrapped markdown vault at `<root>/vault`:
/// `Person/Ada.md` links to `Grace` via `KNOWS` and carries a body;
/// `Person/Grace.md` carries a body too. Returns `<root>/vault`.
///
/// # Panics
///
/// Panics if creating `<root>/vault/Person` or writing either note fails.
pub fn seed_markdown_wikilink_vault(root: &Path) -> PathBuf {
    let vault = root.join("vault");
    let people = vault.join("Person");
    crate::write_file(&people.join("Ada.md"), ADA_NOTE.as_bytes());
    crate::write_file(&people.join("Grace.md"), GRACE_NOTE.as_bytes());
    vault
}
