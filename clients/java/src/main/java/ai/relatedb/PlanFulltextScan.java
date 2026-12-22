package ai.relatedb;

import com.fasterxml.jackson.annotation.JsonProperty;

/**
 * The fulltext scans one operator ran, by their work facts (ADR-0897,
 * ADR-0930): the posting entries the scan read, the documents it scored, its
 * corpus resolves served warm (a cache or memo hit) or built cold, rebuilt
 * after a write, or built by the statement, and the work those builds did
 * (documents processed, milliseconds per build phase; zero when no build
 * ran). Present on
 * {@link PlanActual#fulltextScan} and on a {@link PlanCombineSource}
 * of kind {@code fulltext}.
 */
public class PlanFulltextScan {
    @JsonProperty("postings_read")
    public long postingsRead;
    @JsonProperty("docs_scored")
    public long docsScored;
    @JsonProperty("corpus_warm")
    public long corpusWarm;
    /** Derived: the sum of the three build outcomes below (ADR-0930). */
    @JsonProperty("corpus_built")
    public long corpusBuilt;
    @JsonProperty("corpus_cold")
    public long corpusCold;
    @JsonProperty("corpus_rebuilt")
    public long corpusRebuilt;
    @JsonProperty("corpus_statement_built")
    public long corpusStatementBuilt;
    /** Exact-term hits ranked from a stale cached corpus plus the edited documents (ADR-0973). */
    @JsonProperty("corpus_delta")
    public long corpusDelta;
    @JsonProperty("corpus_documents")
    public long corpusDocuments;
    @JsonProperty("build_enumerate_ms")
    public double buildEnumerateMs;
    @JsonProperty("build_read_tokenize_ms")
    public double buildReadTokenizeMs;
    @JsonProperty("build_assemble_ms")
    public double buildAssembleMs;
}
