//! Vault file-name sanitization (ADR-0406 §2, composed per the
//! normalization ADR).
//!
//! One canonical replacement rule shared by labels (directory names)
//! and name paths (file names): the characters illegal in Obsidian
//! wikilinks (`[ ] # ^ |`, the lpgfs set) plus the characters illegal
//! on common filesystems (`/ \ : * ? " < >`) and control bytes become
//! `_`, leading dots are prefixed away (a vault must not grow hidden
//! files), trailing dots and spaces are trimmed, and Windows device
//! names are defused. The output composes to NFC — the engine's one
//! canonical on-disk spelling — and never exceeds the filesystem
//! component cap ([`MAX_COMPONENT_BYTES`]): a segment that would is an
//! authored refusal, never a truncated or hashed name. Sanitization is
//! lossy: a name that
//! needed it no longer equals its property value, and the reverse
//! mapping is not attempted (the lpgfs import tool's documented
//! stance).

use relate_core::Result;
use relate_model::folder_codec::MAX_COMPONENT_BYTES;

use crate::vault_error;

/// Compose to NFC — the engine's one canonical spelling of a name.
/// The identity fold composes too ([`fold_case`]), so a name a copy
/// tool left decomposed still resolves; this spelling is what the
/// codec derives and the checkpoint writes, healing such a vault to
/// the composed form.
pub fn compose(raw: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    raw.nfc().collect()
}

/// The vault's one identity relation spelled as a function: the
/// Unicode case fold, composed to NFC — never an ASCII-only shortcut,
/// which would silently re-attribute non-ASCII names' sections. The
/// composition is load-bearing, not polish: two spellings that differ
/// only in Unicode normalization (composed `ö` against `o` + combining
/// diaeresis) are the same name — a copy through a normalizing tool
/// (macOS `tar` writes decomposed filenames; the engine writes
/// composed) must not turn a vault unopenable — and canonical
/// equivalence is name equality everywhere the fold decides identity:
/// key matching, case-only duplicate detection, label and short-form
/// link resolution.
pub fn fold_case(value: &str) -> String {
    compose(&value.to_lowercase())
}

/// The one replacement character (a constant, not a policy knob).
const REPLACEMENT: char = '_';

/// Sanitize a single path segment (a label directory name or one
/// `/`-separated piece of a name path). Fails closed on an input that
/// sanitizes to nothing. The output is composed to NFC — the engine's
/// one canonical on-disk spelling — so a value that arrives decomposed
/// (a normalizing copy tool, a decomposing editor) plans its file
/// under the composed name and heals the vault at the next checkpoint,
/// the same delete-before-write rename a case-only spelling takes.
pub fn sanitize_label(raw: &str) -> Result<String> {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if is_illegal(ch) {
            out.push(REPLACEMENT);
        } else {
            out.push(ch);
        }
    }
    let trimmed = out.trim_end_matches(['.', ' ']);
    if trimmed.is_empty() {
        return Err(vault_error(format!(
            "name '{raw}' has no representable characters"
        )));
    }
    let mut name = trimmed.to_string();
    // One guard over the pre-insert state: a '_'-prefixed name is
    // never a Windows device name, so the two hazards can never both
    // fire — and both are defused by the same single prefix.
    if name.starts_with('.') || is_windows_device_name(&name) {
        name.insert(0, REPLACEMENT);
    }
    let composed = compose(&name);
    if composed.len() > MAX_COMPONENT_BYTES {
        return Err(vault_error(format!(
            "a name segment composes to {} bytes, over the {MAX_COMPONENT_BYTES}-byte \
             filesystem component cap",
            composed.len()
        )));
    }
    Ok(composed)
}

/// Sanitize a whole name path (`a/b` stays two segments); every segment
/// goes through [`sanitize_label`].
pub fn sanitize_name_path(raw: &str) -> Result<String> {
    let sanitized = raw
        .split('/')
        .map(sanitize_label)
        .collect::<Result<Vec<_>>>()?;
    Ok(sanitized.join("/"))
}

fn is_illegal(ch: char) -> bool {
    matches!(
        ch,
        '[' | ']' | '#' | '^' | '|' | '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>'
    ) || ch.is_ascii_control()
}

fn is_windows_device_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces_the_lpgfs_and_filesystem_illegal_sets() {
        assert_eq!(sanitize_label("a[b]c#d^e|f").unwrap(), "a_b_c_d_e_f");
        assert_eq!(
            sanitize_label("a/b\\c:d*e?f\"g<h>i").unwrap(),
            "a_b_c_d_e_f_g_h_i"
        );
    }

    #[test]
    fn del_is_replaced_like_the_c0_controls() {
        // DEL is part of the one control set — std's
        // `is_ascii_control` spans U+0000–U+001F and U+007F.
        assert_eq!(sanitize_label("a\u{7f}b").unwrap(), "a_b");
        assert_eq!(sanitize_label("a\u{1}b").unwrap(), "a_b");
    }

    #[test]
    fn dot_and_space_hygiene() {
        assert_eq!(sanitize_label(".hidden").unwrap(), "_.hidden");
        assert_eq!(sanitize_label("name. ").unwrap(), "name");
        assert!(sanitize_label("...").is_err());
    }

    #[test]
    fn windows_device_names_are_defused() {
        assert_eq!(sanitize_label("con").unwrap(), "_con");
        assert_eq!(sanitize_label("AUX").unwrap(), "_AUX");
        assert_eq!(sanitize_label("console").unwrap(), "console");
    }

    #[test]
    fn empty_results_fail_closed() {
        assert!(sanitize_label("").is_err());
        assert!(sanitize_label(" . ").is_err());
        // Each illegal character is replaced, so this survives as a name.
        assert_eq!(sanitize_label("///").unwrap(), "___");
    }

    #[test]
    fn name_paths_keep_segment_structure() {
        assert_eq!(sanitize_name_path("a b/c:d").unwrap(), "a b/c_d");
        assert!(sanitize_name_path("a//b").is_err());
        assert!(sanitize_name_path("/lead").is_err());
    }

    #[test]
    fn sanitized_names_compose_to_the_canonical_spelling() {
        // A decomposed input (the copy-tool spelling) sanitizes to the
        // composed output — the engine's one on-disk form, so the
        // checkpoint's plan renames a decomposed file to it through
        // the same delete-before-write order a case-only spelling
        // takes.
        assert_eq!(sanitize_label("Ado\u{0308}e").unwrap(), "Ad\u{00F6}e");
        assert_eq!(
            sanitize_name_path("Pla\u{0308}tze/Ado\u{0308}e").unwrap(),
            "Pl\u{00E4}tze/Ad\u{00F6}e"
        );
        // Already-composed input is unchanged.
        assert_eq!(sanitize_label("Ad\u{00F6}e").unwrap(), "Ad\u{00F6}e");
    }

    #[test]
    fn a_segment_over_the_component_cap_fails_closed() {
        assert_eq!(sanitize_label(&"a".repeat(255)).unwrap().len(), 255);
        let err = sanitize_label(&"a".repeat(256)).unwrap_err();
        assert!(
            err.to_string().contains("filesystem component cap"),
            "{err}"
        );
        assert!(sanitize_label(&"ö".repeat(128)).is_err());
        assert_eq!(sanitize_label(&"ö".repeat(127)).unwrap().len(), 254);
        assert!(sanitize_name_path(&format!("ok/{}", "a".repeat(256))).is_err());
        assert!(sanitize_label(&format!(".{}", "a".repeat(254))).is_err());
    }
}
