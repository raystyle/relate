//! The one UTF-8 byte-order-mark rule, shared by every text input that may
//! arrive from a Windows tool: script input and `LOAD CSV` sources.

/// The UTF-8 encoding of the byte-order mark (U+FEFF), for readers that see
/// bytes before text.
pub const UTF8_BOM: &[u8] = "\u{feff}".as_bytes();

/// `text` without a single leading UTF-8 byte-order mark (U+FEFF).
///
/// Windows PowerShell prepends one when piping UTF-8 text to a program and
/// Windows editors write `.cypher` and `.csv` files with one. Exactly one is
/// stripped, only at the very start: a mark anywhere else (after leading
/// whitespace, mid-text, doubled) is left in place — for script input the
/// parser rejects it as `InvalidUnicodeCharacter`, for `LOAD CSV` it is data.
pub fn strip_leading_bom(text: &str) -> &str {
    text.strip_prefix('\u{feff}').unwrap_or(text)
}

#[cfg(test)]
mod tests {
    use super::{strip_leading_bom, UTF8_BOM};

    #[test]
    fn the_byte_form_is_the_encoded_mark() {
        assert_eq!(UTF8_BOM, [0xEF, 0xBB, 0xBF]);
    }

    #[test]
    fn only_one_leading_mark_is_stripped() {
        for (raw, kept) in [
            ("\u{feff}id", "id"),
            ("\u{feff}", ""),
            ("\u{feff}\u{feff}id", "\u{feff}id"),
            (" \u{feff}id", " \u{feff}id"),
            ("id\u{feff}", "id\u{feff}"),
            ("", ""),
        ] {
            assert_eq!(strip_leading_bom(raw), kept, "{raw:?}");
        }
    }
}
