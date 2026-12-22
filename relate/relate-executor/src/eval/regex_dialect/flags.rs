//! Java's inline flags as the dialect walk tracks them: which of the
//! flags the rewrite reads are on where the walk stands, the state
//! each open group's `)` restores, and the engine spelling of a flag
//! group.
//!
//! Java reads `(?u)` as Unicode case folding and `(?U)` as Unicode
//! character classes (which implies `(?u)`); the engines read `u` as
//! their own Unicode mode and `U` as swapped greediness. Java's `(?x)`
//! strips whitespace and `#` comments inside character classes too,
//! where the engines disagree with it and with each other. So none of
//! `u`, `U` and `x` ever reaches an engine: the walk keeps their effect
//! in [`Flags`] (stripping comments itself), and the engine's own
//! case-insensitivity is on only where Java folds case by Unicode
//! rules. Java's ASCII-only folding is the rewrite's own work (a
//! literal letter becomes its two-case class).

/// The inline flags the dialect reads, at one point of the walk.
#[derive(Clone, Copy, Default)]
#[expect(clippy::struct_excessive_bools, reason = "predates the lint")]
pub(super) struct Flags {
    /// `i`: case-insensitive matching (also widens case properties such
    /// as `\p{Lower}` and `\p{Lu}` under either folding).
    pub(super) case_insensitive: bool,
    /// `s`: a bare `.` matches every character.
    pub(super) dot_all: bool,
    /// `x`: whitespace and `#` comments are ignored.
    pub(super) comments: bool,
    /// `u`: case folding follows Unicode rules, not ASCII's.
    unicode_case: bool,
    /// `U`: the class escapes, `\b` and the POSIX classes are Unicode.
    pub(super) unicode_class: bool,
}

/// Whether a flag letter is handled by the dialect itself or passed
/// through to the underlying engines.
#[derive(Clone, Copy, PartialEq, Eq)]
enum FlagApply {
    /// Owned by the dialect (`i`, `u`, `U`, `x`) — never passed through
    /// as written.
    Owned,
    /// Passed through to the engine (e.g., `m`, `s`).
    PassThrough,
}

impl Flags {
    /// Whether case-insensitivity is on and limited to ASCII letters —
    /// Java's reading of `(?i)` without `(?u)`, the case the rewrite
    /// spells itself.
    pub(super) fn ascii_case(self) -> bool {
        self.case_insensitive && !self.unicode_case
    }

    /// Whether the engine's own case-insensitivity is on: Java folds by
    /// Unicode rules only under `i` with `u` (or `U`).
    pub(super) fn engine_case(self) -> bool {
        self.case_insensitive && self.unicode_case
    }

    /// Updates the dialect's tracked flag state for one flag letter and
    /// reports whether the dialect owns it or passes it through.
    fn apply(&mut self, letter: char, on: bool) -> FlagApply {
        match letter {
            'i' => {
                self.case_insensitive = on;
                FlagApply::Owned
            }
            'u' => {
                self.unicode_case = on;
                FlagApply::Owned
            }
            // Java `Pattern.java` stores two flag bits where `(?U)` sets
            // `UNICODE_CHARACTER_CLASS | UNICODE_CASE`, `(?-U)` clears both
            // bits (`(?iuU)(?-U)` clears `u`), and `(?-u)` clears only
            // `UNICODE_CASE` (`(?iU)(?-u)` keeps Unicode `\w` while falling
            // back to ASCII case folding).
            'U' => {
                self.unicode_class = on;
                self.unicode_case = on;
                FlagApply::Owned
            }
            'x' => {
                self.comments = on;
                FlagApply::Owned
            }
            's' => {
                self.dot_all = on;
                FlagApply::PassThrough
            }
            _ => FlagApply::PassThrough,
        }
    }
}

/// How a flag group ends: `(?flags)` sets the flags for the rest of
/// the enclosing group, `(?flags:` opens a group scoping them.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum FlagTerminator {
    /// `(?flags)`.
    Set,
    /// `(?flags:…)`.
    Scoped,
}

/// One flag group: the letters between `(?` and its `)` or `:`.
pub(super) struct FlagGroup<'a> {
    pub(super) letters: &'a str,
    pub(super) terminator: FlagTerminator,
}

impl FlagGroup<'_> {
    /// The group's text length from its `(` through the terminator.
    pub(super) fn len(&self) -> usize {
        "(?".len() + self.letters.len() + 1
    }
}

/// The flags where the walk stands, and the state each open group's
/// `)` restores: every group but a bare flag setting opens a scope, so
/// flags set in its body end with it, as in Java.
#[derive(Default)]
pub(super) struct FlagScope {
    current: Flags,
    open: Vec<Flags>,
}

impl FlagScope {
    pub(super) fn current(&self) -> Flags {
        self.current
    }

    /// Opens a group that sets no flags.
    pub(super) fn enter(&mut self) {
        self.open.push(self.current);
    }

    /// Applies a flag group and returns its engine spelling: the
    /// letters the engines share with Java passed through, the
    /// dialect's own dropped, and `i` stated only where the engine's
    /// case-insensitivity changes — on only under Unicode folding. A
    /// bare setting left with no letters is dropped whole; a scoped
    /// one stays a group.
    pub(super) fn apply(&mut self, group: &FlagGroup<'_>) -> String {
        if group.terminator == FlagTerminator::Scoped {
            self.open.push(self.current);
        }
        let engine_case = self.current.engine_case();
        let mut on = String::new();
        let mut off = String::new();
        let mut negated = false;
        for letter in group.letters.chars() {
            if letter == '-' {
                negated = true;
                continue;
            }
            if self.current.apply(letter, !negated) == FlagApply::PassThrough {
                if negated { &mut off } else { &mut on }.push(letter);
            }
        }
        match (engine_case, self.current.engine_case()) {
            (false, true) => on.push('i'),
            (true, false) => off.push('i'),
            _ => {}
        }
        let letters = if off.is_empty() {
            on
        } else {
            format!("{on}-{off}")
        };
        match group.terminator {
            FlagTerminator::Set if letters.is_empty() => String::new(),
            FlagTerminator::Set => format!("(?{letters})"),
            FlagTerminator::Scoped => format!("(?{letters}:"),
        }
    }

    /// An unbalanced `)` is left to the engines' own rejection.
    pub(super) fn leave(&mut self) {
        if let Some(restored) = self.open.pop() {
            self.current = restored;
        }
    }
}
