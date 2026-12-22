package ai.relatedb;

import com.sun.jna.Pointer;
import com.sun.jna.ptr.PointerByReference;

import java.util.List;
import java.util.Map;

/**
 * An open Relate database over the typed C ABI v2 (ADR-0502), bound
 * through JNA. Lifecycle: {@link #open(String)} / {@link #openReadOnly(String)}
 * / {@link #openBytes(byte[])} a {@link Database},
 * {@link #connect()} a {@link Connection}, and close
 * both — {@link Database} and {@link Connection} are
 * {@link AutoCloseable}, so try-with-resources works; without
 * {@code close()} a file store cannot be reopened in the same JVM.
 *
 * <p>Every String a caller types into this client crosses through one
 * strict UTF-8 policy: a lone surrogate, an interior NUL or a null
 * refuses with {@link IllegalArgumentException} before any native call
 * — a parameter string value still binds its interior NULs whole, and
 * a null clone destination keeps the engine's own documented refusal.
 */
public class Database implements AutoCloseable {

    private Pointer handle;

    private Database(Pointer handle) {
        this.handle = handle;
    }

    public static Database open(String uri) {
        PointerByReference out = new PointerByReference();
        PointerByReference err = new PointerByReference();
        NativeLib.check(NativeLib.open(uri, out, err), "relate_database_open", err);
        return new Database(out.getValue());
    }

    /** Load once and refuse writes and checkpoints (ADR-0136). A missing store is not created. */
    public static Database openReadOnly(String uri) {
        PointerByReference out = new PointerByReference();
        PointerByReference err = new PointerByReference();
        NativeLib.check(NativeLib.openReadOnly(uri, out, err), "relate_database_open_read_only", err);
        return new Database(out.getValue());
    }

    /**
     * Open the store a {@code .rl} bundle's bytes carry as a read-only
     * view (ADR-0835): no host file, no lock, no filesystem touch on
     * the source side — a downloaded artifact, an attachment, an
     * in-process buffer. The snapshot loads, any in-bundle WAL past the
     * checkpoint replays, and the buffer is released once the load
     * completes. Reads succeed; writes and checkpoints fail with the
     * engine's read-only refusal (kind {@code WriteOnReadOnlyAccessDatabase}),
     * exactly like {@link #openReadOnly(String)}.
     * A writable store from the same bytes is
     * {@link #cloneFromBytes(byte[], String)}. A null or empty bundle is
     * the empty buffer — the engine refuses it as a store.
     */
    public static Database openBytes(byte[] bundle) {
        long len = bundleLength(bundle);
        PointerByReference out = new PointerByReference();
        PointerByReference err = new PointerByReference();
        NativeLib.check(NativeLib.lib().relate_database_open_bytes(bundle, len, out, err),
                "relate_database_open_bytes", err);
        return new Database(out.getValue());
    }

    /**
     * Publish the store a {@code .rl} bundle's bytes carry into a new
     * writable store at {@code dest} (ADR-0835) — the same bytes
     * {@link #openBytes(byte[])} reads, cloned through the engine's
     * clone machinery. {@code dest}'s suffix picks the format ({@code .rl}
     * / legacy {@code .cl} bundle, anything else a Native directory);
     * {@code dest} must not already exist — an existing destination is
     * refused, not adopted — and a failure after {@code dest} is created
     * removes it. The source bytes validate before the destination is
     * created: a refused source never leaves a destination behind. The
     * clone is a writable store; open it with {@link #open(String)}. A
     * null bundle is the empty buffer (refused as a store); a null
     * {@code dest} is a refused call.
     */
    public static void cloneFromBytes(byte[] bundle, String dest) {
        long len = bundleLength(bundle);
        // A null dest is the documented engine-owned refusal of the
        // clone contract — everything else crosses strictly.
        String checked = dest == null ? null : NativeLib.crossing(dest, "clone destination");
        PointerByReference err = new PointerByReference();
        NativeLib.check(NativeLib.lib().relate_database_clone_from_bytes(bundle, len, checked, err),
                "relate_database_clone_from_bytes", err);
    }

    /** The bundle's byte length — a null bundle is the empty buffer's (NULL, 0) spelling. */
    private static long bundleLength(byte[] bundle) {
        return bundle == null ? 0 : bundle.length;
    }

    public Connection connect() {
        // Canonical entry point (ADR-0220): the documented default
        // namespace, spelled here — the crossing layer refuses null.
        return connect("neo4j");
    }

    /**
     * Connect with a session namespace (ADR-0117): "neo4j" or "system",
     * matched case-insensitively. The namespace is the
     * session default for statements that carry no USE clause.
     * connect() is equivalent to connect("neo4j").
     */
    // synchronized like every handle-reading method: close() nulls the
    // handle under the same monitor, so no caller hands a stale handle to
    // the native call.
    public synchronized Connection connect(String namespace) {
        ensureOpen();
        PointerByReference out = new PointerByReference();
        PointerByReference err = new PointerByReference();
        NativeLib.check(NativeLib.connectNamespace(handle, namespace, out, err),
                "relate_connect_namespace", err);
        Pointer connection = out.getValue();
        PointerByReference cancel = new PointerByReference();
        PointerByReference cancelErr = new PointerByReference();
        try {
            NativeLib.check(NativeLib.lib().relate_conn_cancel_handle(connection, cancel, cancelErr),
                    "relate_conn_cancel_handle", cancelErr);
        } catch (RuntimeException e) {
            NativeLib.lib().relate_disconnect(connection);
            throw e;
        }
        return new Connection(connection, cancel.getValue());
    }

    /** Fold the WAL into a checkpoint (refused on a read-only database). */
    public synchronized void checkpoint() {
        ensureOpen();
        PointerByReference err = new PointerByReference();
        NativeLib.check(NativeLib.lib().relate_checkpoint(handle, err),
                "relate_checkpoint", err);
    }

    /**
     * Close the database. Idempotent — the second and later calls are
     * no-ops — and the only way a file store becomes reopenable in this
     * JVM. Connections opened from it should be closed first; closing the
     * database with live connections is the caller's error to make.
     */
    @Override
    public synchronized void close() {
        Pointer open = handle;
        if (open == null) {
            return;
        }
        handle = null;
        NativeLib.lib().relate_database_close(open);
    }

    private synchronized void ensureOpen() {
        if (handle == null) {
            throw new RelateException("database is closed");
        }
    }

    /**
     * One session on the database. A connection serves one thread at a
     * time (the ABI's contract); every method but {@link #cancel} is
     * synchronized on the connection to keep that true, and {@link #cancel}
     * alone takes the separate {@code cancelLock}, which guards only the
     * cancel handle, so it can run while a statement holds the monitor.
     * Because every failure travels with its call (ADR-0502
     * §2), a query on any executor thread reports its own error.
     */
    public static class Connection implements AutoCloseable {
        private Pointer handle;
        /**
         * The C cancel handle (ADR-0906), under its own lock: every other
         * method here is synchronized and a statement holds the monitor for
         * its whole run, so {@link #cancel} must not use it.
         */
        private final Object cancelLock = new Object();
        private Pointer cancelHandle;

        Connection(Pointer handle, Pointer cancelHandle) {
            this.handle = handle;
            this.cancelHandle = cancelHandle;
        }

        /**
         * End the statement running on this connection from another thread
         * (ADR-0906): the running {@link #query} throws a
         * {@link RelateException} whose message is {@code query cancelled}
         * (never a timeout), and the connection stays usable. Safe to call
         * from any thread; it never waits for the statement and never takes
         * the connection's monitor. With no statement running it does
         * nothing — a cancel is neither queued nor sticky, so a late one
         * never aborts the next statement — and after {@link #close} it does
         * nothing. A cancelled statement fails like a timed-out one: inside
         * an explicit transaction it fails the transaction ({@link #rollback}).
         */
        public void cancel() {
            synchronized (cancelLock) {
                if (cancelHandle != null) {
                    NativeLib.lib().relate_cancel_handle_cancel(cancelHandle);
                }
            }
        }

        /** Run a statement with no parameters (auto-commit outside an explicit transaction). */
        public Result query(String cypher) {
            return query(cypher, null);
        }

        /**
         * Run a statement with named parameters (the typed params builder,
         * ADR-0502 §4): one putter per Java type, no JSON on the way.
         * Values bind as their natural Cypher types — {@code Byte} /
         * {@code Short} / {@code Integer} / {@code Long} (all INTEGER),
         * {@code Float} / {@code Double} (FLOAT), {@code Boolean},
         * {@code String}, {@code null}, {@code List}, {@code Map},
         * {@code java.time.LocalDate} / {@code LocalTime} /
         * {@code OffsetTime} / {@code LocalDateTime} /
         * {@code OffsetDateTime} / {@code ZonedDateTime},
         * {@link DurationValue} and {@code java.time.Duration} (zero
         * months/days), {@link Point}, {@link VectorValue}. A
         * Java type outside that set throws
         * {@link IllegalArgumentException} naming it — never a silent
         * coercion. A {@code String} carrying a lone surrogate — a value,
         * a name, a nested map key, or the query text — refuses the same
         * way, before anything crosses.
         */
        public synchronized Result query(String cypher, Map<String, ?> params) {
            return call(NativeLib::queryParams, "relate_query_params", cypher, params);
        }

        /** Classify a statement with no parameters; see {@link #classify(String, Map)}. */
        public Result classify(String cypher) {
            return classify(cypher, null);
        }

        /**
         * Classify a statement without executing it (ADR-0773): the EXPLAIN
         * run's result shape — the plan-derived {@link Result#getQueryType()},
         * the structured plan and the plan-time notifications, no rows —
         * over the statement as sent, with {@code params} bound exactly as
         * {@link #query(String, Map)} binds them, so the plan is the run's.
         * A caller-typed PROFILE classifies as the statement it wraps and
         * never runs: {@code classify("PROFILE CREATE (n)")} answers
         * {@link QueryType#WRITE} and leaves the graph untouched. A syntax
         * error throws the same text {@link #query} reports for it — the
         * caller's own statement, caret at the caller's own column.
         */
        public synchronized Result classify(String cypher, Map<String, ?> params) {
            return call(NativeLib::classifyParams, "relate_classify_params", cypher, params);
        }

        /**
         * The one statement crossing (query and classify): the ABI's two
         * statement entry points share their exact signature, so the params
         * build / status check / finally-free / result read has one home.
         */
        private synchronized Result call(StatementCall entry, String what, String cypher,
                Map<String, ?> params) {
            ensureOpen();
            NativeLib.CLib lib = NativeLib.lib();
            Pointer root = params == null ? null : Params.build(params);
            PointerByReference out = new PointerByReference();
            PointerByReference err = new PointerByReference();
            try {
                NativeLib.check(entry.invoke(handle, cypher, root, out, err), what, err);
            } finally {
                if (root != null) {
                    lib.relate_params_free(root);
                }
            }
            return ResultReader.read(out.getValue());
        }

        /** The shared signature of the ABI's two statement entry points. */
        private interface StatementCall {
            int invoke(Pointer conn, String cypher, Pointer params,
                    PointerByReference out, PointerByReference errorJson);
        }

        /**
         * Change the session namespace of this connection (ADR-0117). Names
         * match case-insensitively. Refused while an explicit transaction is
         * open ("Cannot change the namespace while a transaction is open.").
         */
        public synchronized void setNamespace(String namespace) {
            ensureOpen();
            PointerByReference err = new PointerByReference();
            NativeLib.check(NativeLib.setNamespace(handle, namespace, err),
                    "relate_conn_set_namespace", err);
        }

        /**
         * Bound each following statement on this connection to {@code timeout}
         * (ADR-0692). A statement still running past it is cancelled and
         * {@link #query} throws a {@link RelateException} whose message is
         * {@code query timed out after <N>s|<N>ms} (code
         * {@code Neo.ClientError.Transaction.TransactionTimedOutClientConfiguration});
         * the connection stays usable. {@link java.time.Duration#ZERO} clears the
         * bound (the default: none). A negative duration is rejected.
         */
        public synchronized void setStatementTimeout(java.time.Duration timeout) {
            ensureOpen();
            if (timeout.isNegative()) {
                throw new IllegalArgumentException("statement timeout must not be negative");
            }
            PointerByReference err = new PointerByReference();
            NativeLib.check(NativeLib.lib().relate_conn_set_statement_timeout(handle, (timeout.toNanos() + 999_999L) / 1_000_000L, err),
                    "relate_conn_set_statement_timeout", err);
        }

        /**
         * Run {@code body} with this connection armed read-only (ADR-0887) and
         * restore the mode the connection had afterwards, whatever the
         * outcome. Inside the body the engine's plan gate refuses every
         * statement that would change the graph or the catalog at admission:
         * {@link #query} throws a {@link RelateException} whose code is
         * {@code Neo.ClientError.Statement.AccessMode} (GQLSTATUS 42N02),
         * nothing is written and the connection stays usable. Reads, SHOW and
         * EXPLAIN of a read run.
         *
         * <p>The scope covers a transaction when {@link #begin} and
         * {@link #commit} (or {@link #rollback}) are both inside the body.
         * Arming only narrows: a connection that is already read stays read,
         * the mode restored is exactly the one read on entry, and a read-only
         * open keeps its own refusal whatever the mode. A failure to restore
         * the mode never replaces the body's own exception (it is attached as
         * suppressed); it is thrown only when the body succeeded. The mode is
         * connection-wide: overlapping scopes keep it armed until the last one
         * ends, so every statement on the connection is read-only while any
         * scope is open.
         */
        public <T> T readOnly(java.util.function.Supplier<T> body) {
            enterReadOnly();
            T result;
            try {
                result = body.get();
            } catch (Throwable thrown) {
                // Restoring must not mask the body's own failure.
                try {
                    exitReadOnly();
                } catch (RuntimeException restoreFailure) {
                    thrown.addSuppressed(restoreFailure);
                }
                throw thrown;
            }
            exitReadOnly();
            return result;
        }

        // The mode is connection-wide, so overlapping scopes (nested, or on
        // threads sharing the connection) share one arm: the first scope in
        // arms read and remembers the mode it found, the last scope out
        // restores it, and a scope that ends while another runs never lifts
        // the other's refusal.
        private int readScopeDepth;
        private int readScopePrevious;

        private synchronized void enterReadOnly() {
            if (readScopeDepth == 0) {
                int previous = accessMode();
                setAccessMode(NativeLib.ACCESS_READ);
                readScopePrevious = previous;
            }
            readScopeDepth++;
        }

        private synchronized void exitReadOnly() {
            readScopeDepth--;
            if (readScopeDepth == 0) {
                setAccessMode(readScopePrevious);
            }
        }

        private synchronized int accessMode() {
            ensureOpen();
            int mode = NativeLib.lib().relate_conn_access_mode(handle);
            if (mode < 0) {
                throw new IllegalStateException("connection is unusable (access mode unavailable)");
            }
            return mode;
        }

        private synchronized void setAccessMode(int mode) {
            ensureOpen();
            PointerByReference err = new PointerByReference();
            NativeLib.check(NativeLib.lib().relate_conn_set_access_mode(handle, mode, err),
                    "relate_conn_set_access_mode", err);
        }

        /** Open an explicit transaction (statements run inside it until commit/rollback). */
        public synchronized void begin() {
            ensureOpen();
            PointerByReference err = new PointerByReference();
            NativeLib.check(NativeLib.lib().relate_conn_begin(handle, err),
                    "relate_conn_begin", err);
        }

        /**
         * Commit the explicit transaction and return its bookmark — the
         * engine's commit sequence in the {@code "relate:<n>"} form
         * (ADR-0310), monotonically increasing across every connection of
         * the store — or {@code null} when the transaction committed
         * nothing (no write ran, or every write was a no-op): no bookmark
         * is fabricated. A failed commit (a retryable write-write conflict
         * among them) throws the typed exception instead.
         */
        public synchronized String commit() {
            ensureOpen();
            PointerByReference bookmarkOut = new PointerByReference();
            PointerByReference err = new PointerByReference();
            // status alone discriminates failure from an empty commit (ADR-0510)
            NativeLib.check(NativeLib.lib().relate_conn_commit(handle, bookmarkOut, err),
                    "relate_conn_commit", err);
            // caller-owned out-param value: copy, then free — a String mapping would leak it
            Pointer bookmark = bookmarkOut.getValue();
            if (bookmark == null) {
                return null; // committed, nothing to bookmark
            }
            String value = bookmark.getString(0, "UTF-8");
            NativeLib.lib().relate_free_string(bookmark);
            return value;
        }

        /** Roll back the explicit transaction. */
        public synchronized void rollback() {
            ensureOpen();
            PointerByReference err = new PointerByReference();
            NativeLib.check(NativeLib.lib().relate_conn_rollback(handle, err),
                    "relate_conn_rollback", err);
        }

        /** Disconnect the session. Idempotent; the second and later calls are no-ops. */
        @Override
        public synchronized void close() {
            Pointer open = handle;
            if (open == null) {
                return;
            }
            handle = null;
            synchronized (cancelLock) {
                NativeLib.lib().relate_cancel_handle_free(cancelHandle);
                cancelHandle = null;
            }
            NativeLib.lib().relate_disconnect(open);
        }

        private void ensureOpen() {
            if (handle == null) {
                throw new RelateException("connection is closed");
            }
        }
    }

    /**
     * One statement's whole result, read off the native handle into Java
     * values while the handle was alive. Cells are decoded through the
     * typed value walker (ADR-0502 §1) — see the value classes'
     * documentation for the Java type of each Cypher kind.
     */
    public static class Result {
        private final List<String> columns;
        private final List<List<Object>> rows;
        private final QueryType queryType;
        private final boolean writeRouted;
        private final Namespace namespace;
        private final String bookmark;
        private final List<Notification> notifications;
        private final PlanDocument plan;

        /**
         * The one constructor, bookmark included. Package-private: the
         * only builder is {@link ResultReader}, which reads the handle —
         * results come from query calls, never from user code. The
         * positional parameters are the accepted trade-off of a single
         * caller passing named locals; a second builder would force a
         * key-addressed form.
         */
        Result(List<String> columns, List<List<Object>> rows, QueryType queryType,
               boolean writeRouted, Namespace namespace, String bookmark,
               List<Notification> notifications, PlanDocument plan) {
            this.columns = columns;
            this.rows = rows;
            this.queryType = queryType;
            this.writeRouted = writeRouted;
            this.namespace = namespace;
            this.bookmark = bookmark;
            this.notifications = notifications;
            this.plan = plan;
        }

        public List<String> columns() { return columns; }
        public List<List<Object>> rows() { return rows; }
        /**
         * The statement's plan-time query type (ADR-0162, ADR-0285):
         * {@code READ}, {@code WRITE} (no returned columns), {@code
         * READ_WRITE} (returned columns) or {@code SCHEMA}, the split per
         * ADR-0332. EXPLAIN and PROFILE report the wrapped statement's
         * type.
         */
        public QueryType getQueryType() { return queryType; }
        /**
         * Whether the statement routes through the write engine (ADR-0937):
         * {@code true} for writes, schema statements, constant-false dead
         * writes and read-only {@code LOAD CSV} statements (even when
         * {@link #getQueryType()} is {@code READ}). Check alongside
         * {@link #getQueryType()} when enforcing read-only gates.
         */
        public boolean isWriteRouted() { return writeRouted; }
        /**
         * The statement's resolved namespace (ADR-0117, ADR-0285):
         * {@code NEO4J} or {@code SYSTEM}. This is the USE target
         * when the statement carries a USE clause, otherwise the session
         * namespace.
         */
        public Namespace getNamespace() { return namespace; }
        /**
         * The auto-commit statement's bookmark — the engine's commit
         * sequence in the {@code "relate:<n>"} form (ADR-0310) — or
         * {@code null} when the statement committed nothing: a read, a
         * write whose row pipeline was empty, an EXPLAIN, any statement
         * inside an explicit transaction (its {@link Connection#commit()}
         * bookmark is the one that counts), or an error result.
         */
        public String getBookmark() { return bookmark; }
        /**
         * The statement's query notifications (ADR-0363) in engine-native
         * shape: populated by EXPLAIN (and PROFILE), empty on a plain run
         * because derivation is opt-in with the plan tree. The list keeps
         * the engine's deterministic order (operator-scoped entries in plan
         * pre-order, then statement-scoped ones) and never carries a
         * {@code position}.
         */
        public List<Notification> getNotifications() { return notifications; }

        /**
         * The statement's structured plan (LABS-418, ADR-0381) as a
         * {@code relate.plan/v1} document — the operator tree with
         * per-node estimates, PROFILE metrics and each operator's
         * remedy-bearing warnings (ADR-0363) joined by operator id — or
         * {@code null} on a plain run. The typed classes are
         * {@code PlanDocument} ({@code schema}, {@code profiled},
         * {@code statement}, {@code root}), {@code PlanNode},
         * {@code PlanActual} and {@code PlanStart}.
         */
        public PlanDocument getPlan() { return plan; }
    }
}
