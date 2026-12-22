package ai.relatedb;

import com.fasterxml.jackson.databind.JsonNode;

import java.util.Locale;

/**
 * The base exception of the Java client, carrying the typed error shape of
 * ABI v2 (ADR-0502 §2, ADR-0745) whole: the Neo4j status {@code code}, the
 * {@code gql_status}, the {@code stage} — the closed {@link Stage} enum:
 * {@code COMPILE}, {@code RUNTIME} or {@code INTERNAL} — the
 * {@code retryable} verdict, the machine {@code kind} and the message. A
 * failure the ABI classified throws one of the subclasses —
 * {@link TransientException} exactly when {@code retryable} is true,
 * {@link ClientException} for {@code Neo.ClientError.*} codes and
 * {@link DatabaseException} for {@code Neo.DatabaseError.*} codes — so a
 * caller never classifies by message text (the classification is the
 * engine's single table, {@code relate::error_info}; the kind is the
 * binding table's, ADR-0745: {@code "StorageError"}, {@code "SyntaxError"},
 * {@code "WriteConflict"}).
 *
 * <p>The message is the engine's own text for every engine error but
 * the engine-internal variant — including the internal stage's storage,
 * locked and IO messages, which name the store the caller itself
 * supplied (ADR-0745; the engine-internal variant and a caught panic
 * keep the fixed {@code "internal error"} text — the same text the
 * Python surface carries). The boundary taxonomy's one canonical
 * statement, including the recorded wasm divergence, lives on
 * {@code relate_error::embedded_message}'s doc.
 *
 * <p>Constructors without the classification fields stay for the client's
 * own non-ABI failures (native loading, a malformed ABI payload): those
 * carry a null code and are never retryable.
 */
public class RelateException extends RuntimeException {
    private static final long serialVersionUID = 1L;

    private final String code;
    private final String gqlStatus;
    private final Stage stage;
    private final boolean retryable;
    private final String kind;
    private final Position position;

    public RelateException(String message) {
        this(message, null);
    }

    // The one spelling of the no-classification shape (a client-side
    // failure the engine never classified): null code, gqlStatus, stage
    // and kind, never retryable — spread exactly once, here.
    public RelateException(String message, Throwable cause) {
        this(message, null, null, null, false, null, null, cause);
    }

    RelateException(String message, String code, String gqlStatus, Stage stage,
                        boolean retryable, String kind, Position position, Throwable cause) {
        super(message, cause);
        this.code = code;
        this.gqlStatus = gqlStatus;
        this.stage = stage;
        this.retryable = retryable;
        this.kind = kind;
        this.position = position;
    }

    /** The Neo4j status code, e.g. {@code Neo.ClientError.Statement.ArithmeticError}; null on a non-ABI failure. */
    public String getCode() { return code; }

    /** The GQLSTATUS, e.g. {@code 22G03}; null on a non-ABI failure. */
    public String getGqlStatus() { return gqlStatus; }

    /** Where the failure arose; null on a non-ABI failure. */
    public Stage getStage() { return stage; }

    /** True exactly when re-running the same work may succeed (the retry verdict). */
    public boolean isRetryable() { return retryable; }

    /** The machine-readable binding kind (ADR-0745), e.g. {@code "StorageError"}; null on a non-ABI failure. */
    public String getKind() { return kind; }

    /**
     * Where the engine located the failure in the statement (ADR-0824);
     * null for an error with no source position (and on a non-ABI
     * failure). Read it instead of parsing the message.
     */
    public Position getPosition() { return position; }

    /**
     * A located error's place in the statement text (ADR-0824): the
     * 1-based {@code line}, the 1-based character {@code column} and the
     * byte {@code offset} of the offending text's start, statement-relative.
     */
    public record Position(long line, long column, long offset) { }

    /**
     * Where a failure arose (ADR-0502 §2), as a closed enum — never an
     * unchecked string: a stage value outside the three is an ABI
     * contract violation and throws at decode, the same refusal the Go
     * and Swift clients make.
     */
    public enum Stage implements WireEnum {
        /** A parse or plan failure. */
        COMPILE,
        /** An execution failure. */
        RUNTIME,
        /** A failure the engine never saw: a NULL or poisoned handle, a
         *  caught panic, an undecodable argument, a params refusal. */
        INTERNAL;

        /**
         * The ABI's wire name — the enum's own name in the ABI's lower
         * case ({@code "compile"} / {@code "runtime"} / {@code
         * "internal"}), derived, never a second literal table.
         */
        @Override
        public String wire() {
            return name().toLowerCase(Locale.ROOT);
        }
    }

    /**
     * Decode the ABI's error shape and throw the classified exception:
     * {@code retryable} drives {@link TransientException}, then the code's
     * classification ({@code Neo.ClientError.*} / {@code Neo.DatabaseError.*})
     * drives the class, exactly as the stock Neo4j drivers classify. A
     * malformed shape — a missing key, a mistyped value, an unknown stage —
     * is an ABI contract violation, never a silent fallback: it throws the
     * base class naming the payload. The {@code kind} is read last
     * (ADR-0745) so a partial shape keeps refusing at its first missing
     * key.
     */
    static RelateException fromErrorJson(String json, String what) {
        JsonNode node;
        try {
            node = Json.STRICT.readTree(json);
        } catch (Exception e) {
            throw new RelateException("malformed error shape from " + what + ": " + json, e);
        }
        node = Json.requireObject(node, "error shape", json);
        return classify(Json.requireText(node, "code", "error shape", json),
                Json.requireText(node, "gql_status", "error shape", json),
                Json.requireWire(Stage.class, node, "stage", "error shape", json),
                Json.requireBool(node, "retryable", "error shape", json),
                Json.requireText(node, "message", "error shape", json),
                Json.requireText(node, "kind", "error shape", json),
                position(node, json));
    }

    /**
     * The optional line/column/offset keys (ADR-0824): all absent is no
     * position, all three present is one, a partial set is an ABI contract
     * violation — never a zero standing in for a missing key.
     */
    private static Position position(JsonNode node, String json) {
        Long line = Json.optionalLong(node, "line", "error shape", json);
        Long column = Json.optionalLong(node, "column", "error shape", json);
        Long offset = Json.optionalLong(node, "offset", "error shape", json);
        if (line == null && column == null && offset == null) {
            return null;
        }
        if (line == null || column == null || offset == null) {
            throw new RelateException("error shape has a partial position (line, column and offset"
                    + " come together): " + Json.safe(json, 200));
        }
        return new Position(line, column, offset);
    }

    /**
     * The status code's classification segment — the class the exception
     * hierarchy mirrors, derived once from the code's
     * {@code Neo.<Classification>.<Category>.<Title>} shape and dispatched
     * on as a type, never re-tested as string prefixes at each use (the
     * same derivation Swift's {@code EngineError.classification} makes).
     */
    private enum Classification {
        CLIENT("ClientError"),
        TRANSIENT("TransientError"),
        DATABASE("DatabaseError");

        private final String wire;

        Classification(String wire) {
            this.wire = wire;
        }

        /** The classification of a four-segment {@code Neo.*} code, else null. */
        static Classification of(String code) {
            String[] segments = code.split("\\.", -1);
            if (segments.length != 4 || !segments[0].equals("Neo")) {
                return null;
            }
            for (Classification c : values()) {
                if (c.wire.equals(segments[1])) {
                    return c;
                }
            }
            return null;
        }
    }

    private static RelateException classify(String code, String gqlStatus,
                                                Stage stage, boolean retryable, String message, String kind,
                                                Position position) {
        if (retryable) {
            return new TransientException(message, code, gqlStatus, stage, kind, position);
        }
        Classification classification = Classification.of(code);
        if (classification == Classification.CLIENT) {
            return new ClientException(message, code, gqlStatus, stage, kind, position);
        }
        if (classification == Classification.DATABASE) {
            return new DatabaseException(message, code, gqlStatus, stage, kind, position);
        }
        // TRANSIENT (a transient code the engine did not mark retryable)
        // and null (a code outside the Neo shape) both keep the base
        // class: the retry verdict, not the code's class, picks
        // TransientException — the engine's table is the source.
        return new RelateException(message, code, gqlStatus, stage, false, kind, position, null);
    }
}
