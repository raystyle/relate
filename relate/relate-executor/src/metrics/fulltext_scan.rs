//! The fulltext-scan PROFILE group (ADR-0897 §9, ADR-0930): the counters a
//! clause's fulltext scans accumulate, split out of the metric vocabulary
//! so that file stays under the size rule.

delta_counters! {
    merge
    /// The fulltext scans one clause ran (ADR-0897 §9, ADR-0930): the
    /// posting entries the scan read, the documents it scored, its corpus
    /// resolves by outcome (served warm from the shared cache or the clause
    /// memo, or built cold, rebuilt after a write, or built by the
    /// statement) and the work those builds did. The production form of the
    /// differential suite's scored-documents pin, counted at the scan so a
    /// COMBINE's fulltext source is as observable as its vector ones.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct FulltextScanCounters: u64 {
        /// Posting entries the scan's resolved clauses carried — the
        /// posting-scan work (ADR-0778), summed over the query's clauses.
        postings_read,
        /// Documents the boolean combination admitted and the scan scored.
        docs_scored,
        /// Corpus resolves a cache or memo hit served (no build ran).
        corpus_warm,
        /// Corpus resolves that built the corpus in the shared graph cache
        /// from an empty slot.
        corpus_cold,
        /// Corpus resolves that rebuilt a shared-cache corpus a write had
        /// outdated.
        corpus_rebuilt,
        /// Corpus resolves the graph cache did not serve, so the statement
        /// built its own (a memo miss, an at-ceiling memo's uncached build).
        corpus_statement_built,
        /// Corpus resolves a stale cached corpus served with an overlay of
        /// the edited documents (ADR-0973): no build ran, and the answer is
        /// the one a rebuild gives.
        corpus_delta,
        /// Documents the builds above processed.
        corpus_documents,
        /// Nanoseconds the builds spent enumerating the population. A phase
        /// that ran reports at least one, so `0` always means "no build".
        build_enumerate_ns,
        /// Nanoseconds the builds spent reading properties and tokenizing,
        /// the whole chunk pass timed once by the build's caller.
        build_read_tokenize_ns,
        /// Nanoseconds the builds spent assembling the corpus.
        build_assemble_ns,
    }
}

impl FulltextScanCounters {
    /// Whether any fulltext scan ran — the group's one presence rule (the
    /// vector group's twin): the wire emits its keys only when it holds.
    /// A scan that resolved a corpus, read a posting, or scored a
    /// document reports; a query that parsed to no clauses did no work
    /// and reports nothing. Documents and phase times only accompany a
    /// build, so they never lead.
    pub fn ran(&self) -> bool {
        self.postings_read
            + self.docs_scored
            + self.corpus_warm
            + self.corpus_delta
            + self.corpus_builds()
            > 0
    }

    /// Corpus resolves that built, of any kind — the total the removed
    /// `corpus_built` field stored beside its parts (ADR-0930).
    pub fn corpus_builds(&self) -> u64 {
        self.corpus_cold + self.corpus_rebuilt + self.corpus_statement_built
    }

    /// The group's counts in `plan_keys::FULLTEXT_SCAN_GROUP_KEYS` order
    /// (`corpus_builds()` fills the derived `FulltextScanCorpusBuilt` slot) —
    /// the values the wire emitter pairs with that one key table.
    pub fn counters(&self) -> [u64; 12] {
        [
            self.postings_read,
            self.docs_scored,
            self.corpus_warm,
            self.corpus_builds(),
            self.corpus_cold,
            self.corpus_rebuilt,
            self.corpus_statement_built,
            self.corpus_delta,
            self.corpus_documents,
            self.build_enumerate_ns,
            self.build_read_tokenize_ns,
            self.build_assemble_ns,
        ]
    }
}
