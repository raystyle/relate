//! The walk-admission exclusion set (ADR-0804, ADR-0877): the one
//! compiled form of the store's declared `exclude` patterns, consulted by
//! every walk role — the load's parse, the guards, the checkpoint's
//! census and plan, the journal, and the pruning. The patterns arrive
//! validated and canonicalized from the store config's one reader (or
//! from the engine-authored sidecar, which records the load's resolved
//! list); compiling is total over strings, so no consumer has a failure
//! mode to fall back from — a pattern that would not validate simply
//! matches nothing (walked paths carry no `..` or backslash bytes).
//!
//! The set is an open-level fact (ADR-0804: compiled once per open,
//! whatever the codec), so it lives at the codec layer beside the open
//! tail that carries it; the folder host's walks consume it.

use super::paths::fold_path;
use relate_core::glob::PathGlob;

/// One compiled `folder.exclude` pattern: its declared canonical
/// spelling (the manifest's record, the frozen publication value)
/// beside both compilations of it — the byte-exact form the walk
/// matches and the case-folded form the write gate consults — so the
/// three facts of one pattern can never desync; the set is one list
/// of these, never three index-parallel lists.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CompiledPattern {
    declared: String,
    exact: PathGlob,
    /// The same pattern under the codec's identity fold — compiled
    /// once here, never re-folded per gate check.
    folded: PathGlob,
}

/// The exclusion set — the compiled form of the store's
/// `folder.exclude` list (alias `markdown.exclude`, ADR-0804, ADR-0877),
/// and the open's **resolved
/// admission carrier**: one compile per open (the load's walk and the
/// dirty-WAL guard share the one value, never a re-compile per role),
/// one `CompiledPattern` per declared pattern. [`Self::none`] is every
/// walk over engine-owned state (the checkpoint journal's own
/// directory, through the engine-owned-tree enumeration) and the
/// empty half of every store that declares no list; it is the one
/// spelling of the empty set (no `Default` — one constructor per
/// fact, and [`Self::of`] short-circuits an empty input to it). The
/// write gate's [`Self::excludes_case_folded`] consults each
/// pattern's folded half; the walk's [`Self::excludes`] stays
/// byte-exact, the matching semantics ADR-0804 §2 documents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VaultExclusions {
    patterns: Vec<CompiledPattern>,
}

impl VaultExclusions {
    /// The empty set: nothing excluded, the pre-ADR-0804 walk exactly.
    pub(crate) const fn none() -> Self {
        Self {
            patterns: Vec::new(),
        }
    }

    /// The empty set as a shared value — the engine-owned tree's
    /// enumeration: [`Self::none`] once, never a per-call allocation.
    pub(in crate::codec) const fn empty() -> &'static Self {
        static EMPTY: VaultExclusions = VaultExclusions::none();
        &EMPTY
    }

    /// Compile the declared patterns — the canonical spellings the
    /// config reader (or the sidecar that recorded a load's resolution)
    /// produced, never a re-derived form. An empty input list is the
    /// empty set: short-circuited to [`Self::none`], so the empty fact
    /// has exactly one constructor.
    pub(crate) fn of(patterns: &[String]) -> Self {
        if patterns.is_empty() {
            return Self::none();
        }
        Self {
            patterns: patterns
                .iter()
                .map(|declared| CompiledPattern {
                    declared: declared.clone(),
                    exact: PathGlob::compile(declared),
                    folded: PathGlob::compile(&fold_path(declared)),
                })
                .collect(),
        }
    }

    /// The declared spellings, canonical form — the manifest's record
    /// and the frozen publication value (what the file said, never a
    /// re-derivation from the compiled segments). A projection that
    /// materializes the list the two record shapes consume (the
    /// manifest's `exclude` vector, the publication cut's slice).
    pub(crate) fn declared(&self) -> Vec<String> {
        self.patterns
            .iter()
            .map(|pattern| pattern.declared.clone())
            .collect()
    }

    /// Whether `path` — a walked vault-relative path — is excluded:
    /// some pattern matches the path or one of its ancestor
    /// directories, so a pattern naming a directory keeps its whole
    /// subtree out of the walk (ADR-0804 decision 2).
    pub(in crate::codec) fn excludes(&self, path: &str) -> bool {
        self.matches_in(|pattern| &pattern.exact, path)
    }

    /// The write gate's fold-aware safety match (ADR-0804 decision 5,
    /// the filesystem-reality half): a case-insensitive — or
    /// normalizing — filesystem makes a case- or normalization-variant
    /// planned path land **inside** the excluded subtree physically,
    /// where the next open's walk enumerates it under the excluded
    /// spelling and drops it, the silent loss the gate exists to
    /// refuse. So the gate also tests the codec's identity fold
    /// ([`fold_path`], ADR-0647) of the planned path against each
    /// pattern's folded half. Fail-closed direction: it may refuse a
    /// case-variant write a case-sensitive filesystem would have kept —
    /// never pass one any filesystem drops. The walk's
    /// [`Self::excludes`] stays byte-exact, the matching semantics
    /// ADR-0804 §2 documents.
    pub(in crate::codec) fn excludes_case_folded(&self, path: &str) -> bool {
        self.matches_in(|pattern| &pattern.folded, &fold_path(path))
    }

    /// The one match body both spellings share, over the compiled half
    /// each caller selects (the empty compiled set excludes nothing
    /// before the path pays segmentation; the common store — no
    /// `folder.exclude` at all — never reaches it).
    fn matches_in(&self, compiled: fn(&CompiledPattern) -> &PathGlob, path: &str) -> bool {
        if self.patterns.is_empty() {
            return false;
        }
        let segments: Vec<&str> = path.split('/').collect();
        // The ancestor rule (ADR-0804 decision 2): the pattern matching
        // the whole path or any prefix of it — a directory it names keeps
        // its whole subtree out of the walk.
        self.patterns.iter().any(|pattern| {
            compiled(pattern)
                .match_ends(&segments)
                .into_iter()
                .any(|matched| matched)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn excludes(patterns: &[&str], path: &str) -> bool {
        let owned: Vec<String> = patterns.iter().map(|p| p.to_string()).collect();
        VaultExclusions::of(&owned).excludes(path)
    }

    #[test]
    fn an_exact_path_matches_itself_and_nothing_else() {
        assert!(excludes(&["Person/Ada.md"], "Person/Ada.md"));
        assert!(!excludes(&["Person/Ada.md"], "Person/Grace.md"));
        assert!(!excludes(&["Person/Ada.md"], "Person/Ada/Note.md"));
    }

    #[test]
    fn a_bare_directory_name_excludes_its_whole_subtree() {
        assert!(excludes(&["inbox"], "inbox/Clip.md"));
        assert!(excludes(&["inbox"], "inbox/nested/Clip.md"));
        assert!(!excludes(&["inbox"], "inboxy/Clip.md"));
        assert!(!excludes(&["inbox"], "Person/Ada.md"));
        // The same subtree, spelled with an explicit `**`.
        assert!(excludes(&["inbox/**"], "inbox/Clip.md"));
        assert!(excludes(&["inbox/**"], "inbox/nested/Clip.md"));
        assert!(!excludes(&["inbox/**"], "Person/Ada.md"));
    }

    #[test]
    fn a_star_stays_inside_its_segment() {
        // `*.md` matches root files only: `*` never crosses a `/`, and
        // the prefix rule never reaches a deeper file through a
        // shorter path.
        assert!(excludes(&["*.md"], "Notes.md"));
        assert!(!excludes(&["*.md"], "Person/Ada.md"));
        // `**/*.md` reaches every depth, root included: a `**` segment
        // may consume zero segments.
        assert!(excludes(&["**/*.md"], "Notes.md"));
        assert!(excludes(&["**/*.md"], "Person/Ada.md"));
        assert!(excludes(&["**/*.md"], "a/b/c/Ada.md"));
        // `drafts/*.md` admits the subtree below its matched segment:
        // it does not match `drafts/sub/Note.md` at any depth.
        assert!(excludes(&["drafts/*.md"], "drafts/Note.md"));
        assert!(!excludes(&["drafts/*.md"], "drafts/sub/Note.md"));
    }

    #[test]
    fn a_directory_wildcard_excludes_the_subtree_under_what_it_matched() {
        // `Person/*` matches the ancestor `Person/sub`, so the whole
        // subtree under every direct child goes too — exclusion is
        // hereditary downward (ADR-0804 decision 2).
        assert!(excludes(&["Person/*"], "Person/Ada.md"));
        assert!(excludes(&["Person/*"], "Person/sub/Ada.md"));
        assert!(!excludes(&["Person/*"], "Team/Ada.md"));
    }

    #[test]
    fn a_question_mark_matches_exactly_one_character() {
        assert!(excludes(&["Person/Ad?.md"], "Person/Ada.md"));
        assert!(excludes(&["Person/Ad?.md"], "Person/Add.md"));
        // Exactly one: a segment one char longer does not match.
        assert!(!excludes(&["Person/Ad?.md"], "Person/Adddd.md"));
        assert!(!excludes(&["Person/Ad?.md"], "Person/Ad.md"));
    }

    /// The write gate's fold-aware half (ADR-0804 decision 5): a
    /// case-variant — or normalization-variant — planned path matches
    /// the folded patterns, because a case-insensitive filesystem
    /// lands it inside the excluded subtree physically. The walk's
    /// `excludes` stays byte-exact beside it.
    #[test]
    fn the_fold_aware_match_catches_case_and_normalization_variants() {
        let owned = vec!["inbox/**".to_string()];
        let exclusions = VaultExclusions::of(&owned);
        // The walk's byte-exact half: the variant is NOT excluded.
        assert!(!exclusions.excludes("INBOX/Clip.md"));
        // The gate's folded half: it IS caught.
        assert!(exclusions.excludes_case_folded("INBOX/Clip.md"));
        assert!(exclusions.excludes_case_folded("Inbox/Clip.md"));
        // A normalization variant (composed vs decomposed) folds equal.
        let owned = vec!["caf\u{e9}/**".to_string()];
        let exclusions = VaultExclusions::of(&owned);
        assert!(!exclusions.excludes("cafe\u{301}/Clip.md"));
        assert!(exclusions.excludes_case_folded("cafe\u{301}/Clip.md"));
        // A path no spelling of the patterns reaches matches neither.
        let owned = vec!["inbox/**".to_string()];
        let exclusions = VaultExclusions::of(&owned);
        assert!(!exclusions.excludes("Person/Ada.md"));
        assert!(!exclusions.excludes_case_folded("Person/Ada.md"));
    }

    #[test]
    fn wildcards_match_characters_not_bytes() {
        assert!(excludes(&["*?x"], "éx"));
        assert!(!excludes(&["*?x"], "éy"));
        assert!(excludes(&["caf?/**"], "café/Clip.md"));
    }

    #[test]
    fn matching_is_case_sensitive_the_way_path_bytes_are() {
        assert!(!excludes(&["Inbox/**"], "inbox/Clip.md"));
        assert!(excludes(&["Inbox/**"], "Inbox/Clip.md"));
    }

    #[test]
    fn a_lone_double_star_excludes_everything() {
        for path in ["Notes.md", "Person/Ada.md", "a/b/c/Ada.md"] {
            assert!(excludes(&["**"], path), "{path}");
        }
    }

    /// A pathological pattern — many `**` segments over a deep path —
    /// answers in linear time: the matcher is a reachability pass, not
    /// the exponential split enumeration recursion would cost (the
    /// security review's resource-exhaustion finding). Ten `**` over a
    /// sixty-segment path is instant either way; the pin is that it
    /// terminates and answers at all, where the recursive form's step
    /// count was C(n+k, k).
    #[test]
    fn a_many_double_star_pattern_matches_a_deep_path_in_linear_time() {
        let pattern = "**/**/**/**/**/**/**/**/**/*.md".to_string();
        let mut deep: Vec<&str> = (0..59)
            .map(|i| Box::leak(format!("seg{i}").into_boxed_str()) as &str)
            .collect();
        deep.push("note.md");
        let path = deep.join("/");
        let owned = vec![pattern];
        // Excludes: the `**` ladder swallows any depth and `*.md` needs
        // the last segment — both halves of the answer are the pin.
        assert!(VaultExclusions::of(&owned).excludes(&path));
        let flat = "note.md";
        assert!(VaultExclusions::of(&owned).excludes(flat));
    }

    #[test]
    fn the_empty_set_excludes_nothing() {
        assert!(!VaultExclusions::none().excludes("Person/Ada.md"));
        assert!(!VaultExclusions::of(&[]).excludes("Person/Ada.md"));
        // The one-constructor rule, pinned: `of` over an empty input
        // list and `none` build the same value, never two spellings
        // of the empty fact callers could pick between.
        assert_eq!(VaultExclusions::of(&[]), VaultExclusions::none());
    }

    #[test]
    fn several_patterns_are_one_union() {
        let patterns = ["inbox", "drafts/*.md", "**/tmp/**"];
        assert!(excludes(&patterns, "inbox/Clip.md"));
        assert!(excludes(&patterns, "drafts/Note.md"));
        assert!(excludes(&patterns, "Person/tmp/x.md"));
        assert!(!excludes(&patterns, "Person/Ada.md"));
    }
}
