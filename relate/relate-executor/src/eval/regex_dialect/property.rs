//! Java's `\p{…}` and `\P{…}` names in the engines' spelling. Java
//! resolves a name in its own order — `In` a block, `Is` a Unicode
//! property, POSIX class, category or script, and a bare name as a
//! category, an ASCII POSIX class or a `java.lang.Character` predicate
//! (a POSIX name reads as Unicode first under `(?U)`) — and the engines
//! know some of the names under other meanings (`\p{Alpha}` is Unicode
//! there, ASCII in Java) and the rest not at all. Each resolution is a
//! set spelled as one class atom, so it splices the same way inside a
//! character class as outside one; a name Java does not know resolves
//! to nothing, and the caller rejects it as Java does.

use std::borrow::Cow;

use super::blocks::{block_range, BlockRange};
use super::flags::Flags;
use super::literal::push_hex;

/// Java's ASCII letter class, shared by `\p{Alpha}` and the `(?i)`
/// widening of `\p{Lower}` / `\p{Upper}`.
const ASCII_ALPHA: &str = "[A-Za-z]";

/// Every cased letter: what Java's Unicode lower-, upper- and titlecase
/// predicates widen to under `(?i)`.
const ANY_CASE: &str = r"[\p{Lowercase}\p{Uppercase}\p{Lt}]";

/// A compile-time character-class spelling whose final string depends
/// at most on whether `(?i)` widens a cased-letter predicate.
#[derive(Clone, Copy)]
enum Fixed {
    Plain(&'static str),
    Cased {
        exact: &'static str,
        widened: &'static str,
    },
}

impl Fixed {
    fn spell(self, case_insensitive: bool) -> &'static str {
        match self {
            Fixed::Plain(set) => set,
            Fixed::Cased { exact, widened } => {
                if case_insensitive {
                    widened
                } else {
                    exact
                }
            }
        }
    }
}

/// One resolved property before `(?i)` widening is materialized.
enum Resolved {
    Fixed(Fixed),
    Owned(String),
}

const UNICODE_LOWER: Fixed = Fixed::Cased {
    exact: r"\p{Lowercase}",
    widened: ANY_CASE,
};
const UNICODE_UPPER: Fixed = Fixed::Cased {
    exact: r"\p{Uppercase}",
    widened: ANY_CASE,
};
const UNICODE_TITLE: Fixed = Fixed::Cased {
    exact: r"\p{Lt}",
    widened: ANY_CASE,
};

struct PosixEntry {
    name: &'static str,
    ascii: Fixed,
    unicode: Option<Fixed>,
}

/// Java's POSIX classes in one table: bare names without `(?U)` read
/// the case-sensitive ASCII entry (`java.util.regex.ASCII`), while
/// `(?U)` and `\p{Is…}` read the case-insensitive Unicode entry when
/// one exists (`ASCII` has no Unicode counterpart and falls back to
/// its ASCII entry via [`for_property`]).
const POSIX: [PosixEntry; 13] = [
    PosixEntry {
        name: "ASCII",
        ascii: Fixed::Plain(r"[\x00-\x7F]"),
        unicode: None,
    },
    PosixEntry {
        name: "Alnum",
        ascii: Fixed::Plain("[0-9A-Za-z]"),
        unicode: Some(Fixed::Plain(r"[\p{Alphabetic}\p{Nd}]")),
    },
    PosixEntry {
        name: "Alpha",
        ascii: Fixed::Plain(ASCII_ALPHA),
        unicode: Some(Fixed::Plain(r"\p{Alphabetic}")),
    },
    PosixEntry {
        name: "Blank",
        ascii: Fixed::Plain(r"[\t\x20]"),
        unicode: Some(Fixed::Plain(r"[\t\p{Zs}]")),
    },
    PosixEntry {
        name: "Cntrl",
        ascii: Fixed::Plain(r"[\x00-\x1F\x7F]"),
        unicode: Some(Fixed::Plain(r"\p{Cc}")),
    },
    PosixEntry {
        name: "Digit",
        ascii: Fixed::Plain("[0-9]"),
        unicode: Some(Fixed::Plain(r"\p{Nd}")),
    },
    PosixEntry {
        name: "Graph",
        ascii: Fixed::Plain(r"[\x21-\x7E]"),
        unicode: Some(Fixed::Plain(r"[^\p{Z}\p{Cc}\p{Cn}]")),
    },
    PosixEntry {
        name: "Lower",
        ascii: Fixed::Cased {
            exact: "[a-z]",
            widened: ASCII_ALPHA,
        },
        unicode: Some(UNICODE_LOWER),
    },
    PosixEntry {
        name: "Print",
        ascii: Fixed::Plain(r"[\x20-\x7E]"),
        unicode: Some(Fixed::Plain(r"[^\p{Zl}\p{Zp}\p{Cc}\p{Cn}]")),
    },
    PosixEntry {
        name: "Punct",
        ascii: Fixed::Plain(r"[\x21-\x2F\x3A-\x40\x5B-\x60\x7B-\x7E]"),
        unicode: Some(Fixed::Plain(r"\p{P}")),
    },
    PosixEntry {
        name: "Space",
        ascii: Fixed::Plain(r"[\t-\r\x20]"),
        unicode: Some(Fixed::Plain(r"\p{White_Space}")),
    },
    PosixEntry {
        name: "Upper",
        ascii: Fixed::Cased {
            exact: "[A-Z]",
            widened: ASCII_ALPHA,
        },
        unicode: Some(UNICODE_UPPER),
    },
    PosixEntry {
        name: "XDigit",
        ascii: Fixed::Plain("[0-9A-Fa-f]"),
        unicode: Some(Fixed::Plain(r"[\p{Nd}\p{Hex_Digit}]")),
    },
];

/// The characters `Character.isIdentifierIgnorable` accepts.
macro_rules! ignorable {
    () => {
        r"\x00-\x08\x0E-\x1B\x7F-\x9F\p{Cf}"
    };
}

/// The case-invariant general categories Java names directly
/// (`\p{L}`, `\p{IsL}`, …), spelled the same by the engines. The three
/// cased-letter categories (`Lu`, `Ll`, `Lt`) resolve in
/// [`for_property`].
const CATEGORIES: [&str; 33] = [
    "Cn", "Lm", "Lo", "Mn", "Me", "Mc", "Nd", "Nl", "No", "Zs", "Zl", "Zp", "Cc", "Cf", "Co", "Pd",
    "Ps", "Pe", "Pc", "Po", "Sm", "Sc", "Sk", "So", "Pi", "Pf", "L", "M", "N", "Z", "C", "P", "S",
];

/// An empty set, the surrogate category's and a surrogate block's
/// spelling: a string holds no surrogate code point.
const EMPTY: &str = r"[^\x{0}-\x{10FFFF}]";

/// Normalizes a case-insensitive Java property key, predicate name, or
/// `Character.UnicodeBlock` name to ASCII uppercase for table lookup
/// (every name in Java's tables is ASCII).
fn fold_key(name: &str) -> String {
    name.to_ascii_uppercase()
}

/// The set `name` (the text between the braces, or the one letter of
/// `\pL`) stands for in Java under `flags`, or `None` for a name Java
/// rejects.
pub(super) fn resolve(name: &str, flags: Flags) -> Option<Cow<'static, str>> {
    let resolved = if let Some((key, value)) = name.split_once('=') {
        match fold_key(key).as_str() {
            "SC" | "SCRIPT" => script(value),
            "BLK" | "BLOCK" => block(value),
            "GC" | "GENERAL_CATEGORY" => for_property(value),
            _ => None,
        }
    } else if let Some(block_name) = name.strip_prefix("In") {
        block(block_name)
    } else if let Some(short) = name.strip_prefix("Is") {
        unicode_predicate(&fold_key(short))
            .map(Resolved::Fixed)
            .or_else(|| for_property(short))
            .or_else(|| script(short))
    } else {
        flags
            .unicode_class
            .then(|| posix(name, true))
            .flatten()
            .map(Resolved::Fixed)
            .or_else(|| for_property(name))
    };
    resolved.map(|resolved| match resolved {
        Resolved::Fixed(fixed) => Cow::Borrowed(fixed.spell(flags.case_insensitive)),
        Resolved::Owned(owned) => Cow::Owned(owned),
    })
}

/// Looks up one POSIX class name in [`POSIX`], selecting either its
/// Unicode reading (case-insensitive) or its ASCII reading
/// (case-sensitive).
fn posix(name: &str, unicode_class: bool) -> Option<Fixed> {
    if unicode_class {
        POSIX
            .iter()
            .find(|entry| entry.name.eq_ignore_ascii_case(name))
            .and_then(|entry| entry.unicode)
    } else {
        POSIX
            .iter()
            .find(|entry| entry.name == name)
            .map(|entry| entry.ascii)
    }
}

/// A script, by any name Java's `UnicodeScript.forName` accepts — the
/// engines read the same names and aliases case-insensitively.
fn script(name: &str) -> Option<Resolved> {
    (!name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
        .then(|| Resolved::Owned(format!(r"\p{{Script={name}}}")))
}

/// A block's range, by any name Java's `UnicodeBlock.forName` accepts.
fn block(name: &str) -> Option<Resolved> {
    let (first, last) = match block_range(&fold_key(name))? {
        BlockRange::Surrogate => return Some(Resolved::Fixed(Fixed::Plain(EMPTY))),
        BlockRange::Scalars(first, last) => (first, last),
    };
    let mut spelled = String::from("[");
    push_hex(&mut spelled, first);
    spelled.push('-');
    push_hex(&mut spelled, last);
    spelled.push(']');
    Some(Resolved::Owned(spelled))
}

/// Java's Unicode predicate table, by upper-case name: the binary
/// properties `\p{IsAlphabetic}` names, then the Unicode POSIX entries.
fn unicode_predicate(upper: &str) -> Option<Fixed> {
    Some(match upper {
        "ALPHABETIC" => Fixed::Plain(r"\p{Alphabetic}"),
        "ASSIGNED" => Fixed::Plain(r"\P{Cn}"),
        "CONTROL" => Fixed::Plain(r"\p{Cc}"),
        "EMOJI" => Fixed::Plain(r"\p{Emoji}"),
        "EMOJI_PRESENTATION" => Fixed::Plain(r"\p{Emoji_Presentation}"),
        "EMOJI_MODIFIER" => Fixed::Plain(r"\p{Emoji_Modifier}"),
        "EMOJI_MODIFIER_BASE" => Fixed::Plain(r"\p{Emoji_Modifier_Base}"),
        "EMOJI_COMPONENT" => Fixed::Plain(r"\p{Emoji_Component}"),
        "EXTENDED_PICTOGRAPHIC" => Fixed::Plain(r"\p{Extended_Pictographic}"),
        "HEXDIGIT" | "HEX_DIGIT" => Fixed::Plain(r"[\p{Nd}\p{Hex_Digit}]"),
        "IDEOGRAPHIC" => Fixed::Plain(r"\p{Ideographic}"),
        "JOINCONTROL" | "JOIN_CONTROL" => Fixed::Plain(r"[\x{200C}\x{200D}]"),
        "LETTER" => Fixed::Plain(r"\p{L}"),
        "LOWERCASE" => UNICODE_LOWER,
        "UPPERCASE" => UNICODE_UPPER,
        "TITLECASE" => UNICODE_TITLE,
        "NONCHARACTERCODEPOINT" | "NONCHARACTER_CODE_POINT" => {
            Fixed::Plain(r"\p{Noncharacter_Code_Point}")
        }
        "PUNCTUATION" => Fixed::Plain(r"\p{P}"),
        "WHITESPACE" | "WHITE_SPACE" => Fixed::Plain(r"\p{White_Space}"),
        "WORD" => Fixed::Plain(r"[\p{Alphabetic}\p{M}\p{Nd}\p{Pc}\p{Join_Control}]"),
        _ => return posix(upper, true),
    })
}

/// Java's `forProperty` table, by case-sensitive name: the categories,
/// the ASCII POSIX classes, the aggregate names and the
/// `java.lang.Character` predicates.
fn for_property(name: &str) -> Option<Resolved> {
    let cased_category = match name {
        "Ll" => Some(Fixed::Cased {
            exact: r"\p{Ll}",
            widened: r"\p{LC}",
        }),
        "Lu" => Some(Fixed::Cased {
            exact: r"\p{Lu}",
            widened: r"\p{LC}",
        }),
        "Lt" => Some(Fixed::Cased {
            exact: r"\p{Lt}",
            widened: r"\p{LC}",
        }),
        _ => None,
    };
    if let Some(fixed) = cased_category.or_else(|| posix(name, false)) {
        return Some(Resolved::Fixed(fixed));
    }
    if let Some(method) = name.strip_prefix("java") {
        return java_predicate(method).map(Resolved::Fixed);
    }
    if CATEGORIES.contains(&name) {
        return Some(Resolved::Owned(format!(r"\p{{{name}}}")));
    }
    let set = match name {
        "Cs" => EMPTY,
        "LC" => r"\p{LC}",
        "LD" => r"[\p{L}\p{Nd}]",
        "L1" => r"[\x00-\xFF]",
        "all" => r"[\x{0}-\x{10FFFF}]",
        _ => return None,
    };
    Some(Resolved::Fixed(Fixed::Plain(set)))
}

/// The `java.lang.Character` predicate `\p{java<method>}` names, by the
/// method's name after `is`.
fn java_predicate(method: &str) -> Option<Fixed> {
    Some(match method {
        "LowerCase" => UNICODE_LOWER,
        "UpperCase" => UNICODE_UPPER,
        "TitleCase" => UNICODE_TITLE,
        "Alphabetic" => Fixed::Plain(r"\p{Alphabetic}"),
        "Ideographic" => Fixed::Plain(r"\p{Ideographic}"),
        "Digit" => Fixed::Plain(r"\p{Nd}"),
        "Defined" => Fixed::Plain(r"\P{Cn}"),
        "Letter" => Fixed::Plain(r"\p{L}"),
        "LetterOrDigit" => Fixed::Plain(r"[\p{L}\p{Nd}]"),
        "JavaIdentifierStart" => Fixed::Plain(r"[\p{L}\p{Nl}\p{Sc}\p{Pc}]"),
        "JavaIdentifierPart" => Fixed::Plain(concat!(
            r"[\p{L}\p{Nl}\p{Sc}\p{Pc}\p{Nd}\p{Mc}\p{Mn}",
            ignorable!(),
            "]",
        )),
        "UnicodeIdentifierStart" => Fixed::Plain(r"[\p{ID_Start}\x{2E2F}]"),
        "UnicodeIdentifierPart" => {
            Fixed::Plain(concat!(r"[\p{ID_Continue}\x{2E2F}", ignorable!(), "]",))
        }
        "IdentifierIgnorable" => Fixed::Plain(concat!("[", ignorable!(), "]")),
        "SpaceChar" => Fixed::Plain(r"\p{Z}"),
        "Whitespace" => Fixed::Plain(r"[\t-\r\x1C-\x1F[\p{Z}--[\xA0\x{2007}\x{202F}]]]"),
        "ISOControl" => Fixed::Plain(r"[\x00-\x1F\x7F-\x9F]"),
        "Mirrored" => Fixed::Plain(r"\p{Bidi_Mirrored}"),
        _ => return None,
    })
}
