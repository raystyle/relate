//! The one path-glob matcher (ADR-0804, ADR-0837): a `/`-separated
//! pattern whose segments are a whole `**` (zero or more path segments)
//! or one segment's wildcard text — `*` any run of characters within the
//! segment, `?` exactly one character, every other character literal,
//! case-sensitive the way path bytes are. Matching works on characters,
//! never bytes, and never backtracks exponentially: the segment scan
//! restarts only from its last `*`, and the path scan is one forward
//! reachability pass, linear in pattern segments × path segments.
//!
//! The markdown vault's exclusion list and the structured codec's `files`
//! globs both compile through here; a caller adds its own policy (the
//! exclusion list's ancestor rule) over [`PathGlob::match_ends`]. One
//! segment's grammar is also [`TextGlob`], the whole-text wildcard (the
//! structured codec's line `skip` pattern), so the two never drift.

/// One text's wildcard: `*` any run of characters, `?` exactly one
/// character, every other character literal. Over a single text there is
/// no separator, so a `*` spans a `/` like any other character — the
/// same grammar a [`PathGlob`] segment uses within its segment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextGlob {
    chars: Vec<char>,
}

#[derive(Clone, Copy)]
struct StarMark {
    pattern_idx: usize,
    text_idx: usize,
}

impl TextGlob {
    pub fn compile(pattern: &str) -> Self {
        Self {
            chars: pattern.chars().collect(),
        }
    }

    /// Whether the pattern matches the whole `text`. The last `*` seen is
    /// the only restart point, so a failed literal costs a step, never a
    /// search.
    pub fn matches(&self, text: &str) -> bool {
        let pattern = &self.chars;
        let text: Vec<char> = text.chars().collect();
        let (mut pi, mut ti) = (0usize, 0usize);
        let mut star: Option<StarMark> = None;
        while ti < text.len() {
            match pattern.get(pi).copied() {
                Some('*') => {
                    star = Some(StarMark {
                        pattern_idx: pi,
                        text_idx: ti,
                    });
                    pi += 1;
                }
                Some('?') => {
                    pi += 1;
                    ti += 1;
                }
                Some(ch) if ch == text[ti] => {
                    pi += 1;
                    ti += 1;
                }
                _ => match star.as_mut() {
                    Some(mark) => {
                        mark.text_idx += 1;
                        pi = mark.pattern_idx + 1;
                        ti = mark.text_idx;
                    }
                    None => return false,
                },
            }
        }
        while pattern.get(pi).copied() == Some('*') {
            pi += 1;
        }
        pi == pattern.len()
    }

    fn is_literal(&self) -> bool {
        !self.chars.iter().any(|c| matches!(c, '*' | '?'))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Segment {
    AnyDepth,
    Text(TextGlob),
}

/// One compiled path glob. Compiling is total over strings: validation
/// (no leading `/`, no empty pattern) is the caller's grammar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathGlob {
    pattern: String,
    segments: Vec<Segment>,
}

impl PathGlob {
    pub fn compile(pattern: &str) -> Self {
        Self {
            pattern: pattern.to_string(),
            segments: pattern
                .split('/')
                .map(|segment| match segment {
                    "**" => Segment::AnyDepth,
                    text => Segment::Text(TextGlob::compile(text)),
                })
                .collect(),
        }
    }

    /// The one path the glob matches when it holds no wildcard (no `**`
    /// segment, no `*` or `?`): the pattern itself.
    pub fn literal(&self) -> Option<&str> {
        self.segments
            .iter()
            .all(|segment| matches!(segment, Segment::Text(text) if text.is_literal()))
            .then_some(self.pattern.as_str())
    }

    /// Whether the pattern matches the whole `/`-separated `path`.
    pub fn matches(&self, path: &str) -> bool {
        let segments: Vec<&str> = path.split('/').collect();
        self.match_ends(&segments)[segments.len()]
    }

    /// For every position `i` in `0..=path.len()`, whether the whole
    /// pattern matches exactly `path[..i]` — `matches` reads the last
    /// position, a caller's ancestor rule any of them.
    pub fn match_ends(&self, path: &[&str]) -> Vec<bool> {
        let n = path.len();
        // Only position 0 is live before the first pattern segment.
        let mut reachable = vec![false; n + 1];
        reachable[0] = true;
        for segment in &self.segments {
            match segment {
                Segment::AnyDepth => {
                    // Zero or more segments: every position from the
                    // earliest live one onward.
                    let Some(first) = reachable.iter().position(|live| *live) else {
                        break;
                    };
                    for (position, live) in reachable.iter_mut().enumerate() {
                        *live = position >= first;
                    }
                }
                Segment::Text(one) => {
                    let mut next = vec![false; n + 1];
                    for (position, live) in reachable.iter().enumerate() {
                        if *live && position < n && one.matches(path[position]) {
                            next[position + 1] = true;
                        }
                    }
                    reachable = next;
                }
            }
        }
        reachable
    }
}

#[cfg(test)]
mod tests {
    use super::{PathGlob, TextGlob};

    fn matches(pattern: &str, path: &str) -> bool {
        PathGlob::compile(pattern).matches(path)
    }

    #[test]
    fn stars_stay_inside_their_segment() {
        assert!(matches("*.yml", "compose.yml"));
        assert!(!matches("*.yml", "a/compose.yml"));
        assert!(matches("**/*.yml", "compose.yml"));
        assert!(matches("**/*.yml", "a/b/compose.yml"));
        assert!(matches("a/**", "a"));
        assert!(matches("a/**", "a/b/c"));
        assert!(!matches("a/*", "a/b/c"));
        assert!(matches("**", "anything/at/all"));
    }

    #[test]
    fn a_question_mark_is_one_character_not_one_byte() {
        assert!(matches("*?x", "éx"));
        assert!(!matches("*?x", "éy"));
        assert!(matches("?", "é"));
        assert!(!matches("?", "éé"));
        assert!(matches("caf?/*.md", "café/Ada.md"));
        assert!(matches("✓*", "✓done"));
    }

    #[test]
    fn match_ends_reports_every_prefix_the_pattern_matches() {
        let segments = ["inbox", "nested", "Clip.md"];
        assert_eq!(
            PathGlob::compile("inbox").match_ends(&segments),
            [false, true, false, false]
        );
        assert_eq!(
            PathGlob::compile("inbox/**").match_ends(&segments),
            [false, true, true, true]
        );
    }

    /// Pathological patterns answer in time linear in their size: many
    /// `**` over a deep path, and many `*` against a long near-miss.
    #[test]
    fn pathological_patterns_stay_linear() {
        let deep: Vec<String> = (0..2000).map(|i| format!("s{i}")).collect();
        let pattern = format!("{}/x", vec!["**"; 200].join("/"));
        assert!(!matches(&pattern, &deep.join("/")));
        let long = "a".repeat(20_000);
        let stars = format!("{}b", "*a".repeat(200));
        assert!(!matches(&stars, &long));
    }

    #[test]
    fn literal_is_the_wildcard_free_pattern() {
        assert_eq!(PathGlob::compile("a/b.csv").literal(), Some("a/b.csv"));
        assert_eq!(PathGlob::compile(".env").literal(), Some(".env"));
        assert_eq!(PathGlob::compile("a/*.csv").literal(), None);
        assert_eq!(PathGlob::compile("a/?.csv").literal(), None);
        assert_eq!(PathGlob::compile("**/b.csv").literal(), None);
        // `**` only as a whole segment is any-depth; inside one it is two
        // stars, still a wildcard.
        assert_eq!(PathGlob::compile("a**b").literal(), None);
    }

    #[test]
    fn a_text_glob_matches_the_whole_text() {
        let skip = TextGlob::compile("#*");
        assert!(skip.matches("#"));
        assert!(skip.matches("# a comment"));
        assert!(!skip.matches(" #indented"));
        assert!(TextGlob::compile("#*end").matches("# the end"));
        assert!(!TextGlob::compile("#*end").matches("# the end."));
        assert!(TextGlob::compile("exact").matches("exact"));
        assert!(!TextGlob::compile("exact").matches("exactly"));
        assert!(TextGlob::compile("*a*a").matches("aa"));
        assert!(!TextGlob::compile("*a*a").matches("a"));
        // No separator over one text: `*` spans `/`.
        assert!(TextGlob::compile("http*/x").matches("https://a/x"));
        // `?` is exactly one character, never a literal question mark.
        assert!(TextGlob::compile("a?c").matches("abc"));
        assert!(TextGlob::compile("a?c").matches("a?c"));
        assert!(!TextGlob::compile("a?c").matches("ac"));
        assert!(TextGlob::compile("").matches(""));
        assert!(!TextGlob::compile("").matches("x"));
    }

    #[test]
    fn star_mark_backtracking_handles_literal_stars_and_multi_star_restarts() {
        assert!(TextGlob::compile("*b").matches("*ab"));
        assert!(TextGlob::compile("a*b").matches("a*xb"));
        assert!(TextGlob::compile("*").matches("*"));
        assert!(TextGlob::compile("**").matches("*"));
        assert!(TextGlob::compile("a*b*c").matches("axbxbxc"));
        assert!(!TextGlob::compile("a*b*c").matches("axbxbxd"));
        assert!(TextGlob::compile("a*").matches("a"));
        assert!(TextGlob::compile("a***").matches("a"));
    }
}
