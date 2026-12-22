package ai.relatedb;

/**
 * A statement's resolved namespace (ADR-0117), a closed enum: {@link #NEO4J}
 * or {@link #SYSTEM}.
 */
public enum Namespace implements WireEnum {
    /** The user database ({@code "neo4j"}). */
    NEO4J("neo4j"),
    /** The system database ({@code "system"}). */
    SYSTEM("system");

    private final String wire;

    Namespace(String wire) {
        this.wire = wire;
    }

    @Override
    public String wire() { return wire; }
}
