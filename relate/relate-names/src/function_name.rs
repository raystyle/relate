//! `FunctionName` — Cypher's case-insensitive function-name identity over
//! [`SmallName`].

use std::fmt;
use std::hash::{Hash, Hasher};

use crate::SmallName;

/// A Cypher function name: carries its authored spelling via [`SmallName`]
/// for display, column headers, and diagnostics while defining ASCII
/// case-insensitive [`PartialEq`], [`Eq`], and [`Hash`] — the one typed home
/// for Cypher's case-insensitive function-name identity shared by the parser
/// AST and the planner IR.
///
/// Values enter only from text ([`FunctionName::from_name`] or [`From<&str>`]),
/// so the inner [`SmallName`] never holds the textless `SmallName::Id` arm.
#[derive(Clone)]
pub struct FunctionName(SmallName);

impl FunctionName {
    /// Classify a function name from text via [`SmallName::from_name`],
    /// preserving the authored spelling.
    pub fn from_name(name: &str) -> Self {
        Self(SmallName::from_name(name))
    }

    /// Visit the authored function-name text without allocating.
    pub fn with_str<R>(&self, f: impl FnOnce(&str) -> R) -> R {
        self.0.with_str(f)
    }

    /// Canonical ASCII-lowercased byte sequence for a function name — the single
    /// case-folding policy shared by equality, hashing, and registry lookup.
    pub fn folded_bytes(text: &str) -> impl Iterator<Item = u8> + '_ {
        text.as_bytes().iter().map(u8::to_ascii_lowercase)
    }

    /// The one text-matching policy behind both `PartialEq<str>` and
    /// `PartialEq<Self>`.
    fn text_matches(&self, other: &str) -> bool {
        self.with_str(|text| Self::folded_bytes(text).eq(Self::folded_bytes(other)))
    }
}

impl PartialEq for FunctionName {
    fn eq(&self, other: &Self) -> bool {
        self.with_str(|a| other.text_matches(a))
    }
}

impl Eq for FunctionName {}

impl Hash for FunctionName {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.with_str(|text| {
            for b in Self::folded_bytes(text) {
                state.write_u8(b);
            }
            // 0xff never appears in valid UTF-8, matching str::hash's
            // prefix-free framing without allocating.
            state.write_u8(0xff);
        });
    }
}

impl PartialEq<str> for FunctionName {
    fn eq(&self, other: &str) -> bool {
        self.text_matches(other)
    }
}

impl PartialEq<&str> for FunctionName {
    fn eq(&self, other: &&str) -> bool {
        self == *other
    }
}

impl PartialEq<FunctionName> for str {
    fn eq(&self, other: &FunctionName) -> bool {
        other == self
    }
}

impl PartialEq<FunctionName> for &str {
    fn eq(&self, other: &FunctionName) -> bool {
        other == *self
    }
}

impl From<&str> for FunctionName {
    fn from(name: &str) -> Self {
        Self::from_name(name)
    }
}

impl fmt::Display for FunctionName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

impl fmt::Debug for FunctionName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.0, f)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    use super::FunctionName;
    use crate::SmallName;

    fn hash_of(name: &FunctionName) -> u64 {
        let mut h = DefaultHasher::new();
        name.hash(&mut h);
        h.finish()
    }

    #[test]
    fn eq_and_hash_are_ascii_case_insensitive_and_preserve_spelling() {
        let pairs = [
            ("abs", "ABS"),
            ("abs", "AbS"),
            ("toLower", "ToLoWeR"),
            ("point.distance", "POINT.DISTANCE"),
        ];
        for (a, b) in pairs {
            let fa = FunctionName::from_name(a);
            let fb = FunctionName::from_name(b);
            assert_eq!(fa, fb);
            assert_eq!(hash_of(&fa), hash_of(&fb));
            assert_eq!(fa, b);
            assert_eq!(b, fa);
            assert_eq!(fa.to_string(), a);
            assert_eq!(fb.to_string(), b);
            assert_eq!(format!("{fb:?}"), b);
        }

        assert_ne!(
            FunctionName::from_name("abs"),
            FunctionName::from_name("sign")
        );
        assert_ne!(
            FunctionName::from_name("abs"),
            FunctionName::from_name("abs_extra")
        );
        assert_eq!(
            std::mem::size_of::<FunctionName>(),
            std::mem::size_of::<SmallName>()
        );
    }
}
