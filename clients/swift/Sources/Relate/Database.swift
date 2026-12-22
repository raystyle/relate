import CRelate
import Foundation

/// An open Relate store: `":memory:"`, a single-file `.rl` store, or a
/// directory holding the WAL and checkpoints (a path ending in `.rl` names
/// the single-file form, anything else a directory). Closed when the last
/// reference (including every ``Connection`` made from it) is released.
///
/// `Database` is `Sendable`: the C ABI documents a `relate_database` as
/// safe to share across threads, so the wrapper adds no lock around it.
///
/// Besides the synchronous ``connect()``, a `Database` offers managed
/// asynchronous access — `read(_:)` and `write(retries:_:)` — over
/// connections it opens and owns itself.
public final class Database: Sendable {
    /// The open store. Connections hold it too, so the store outlives the
    /// `Database` object for as long as any connection does.
    let core: DatabaseCore
    /// The path the store was opened from: `":memory:"` for
    /// ``inMemory()``, a real path for every path and URL open, and
    /// ``bundleBytesPath`` for ``init(bundleBytes:options:)`` — a label,
    /// not a path: bundle bytes never receive a host file (ADR-0835).
    public let path: String
    public let isReadOnly: Bool
    /// The connections behind the managed asynchronous entry points. This
    /// object owns the pool; the pool's connections refer back to it
    /// without owning it, so releasing the last `Database` reference
    /// releases them.
    let pool: ConnectionPool

    /// Settings for the managed asynchronous access.
    public struct Options: Sendable, Hashable {
        /// The most reader connections `Database.read(_:)` opens.
        /// Reads beyond that wait their turn on the least busy reader. At
        /// least 1: opening a database with fewer throws
        /// ``RelateError/invalidParameter(_:)``.
        public var maxReaders: Int

        public init(maxReaders: Int = 2) {
            self.maxReaders = maxReaders
        }
    }

    /// Opens (creating when missing) a writable store at `path`.
    public convenience init(path: String, options: Options = Options()) throws(RelateError) {
        try self.init(path: path, readOnly: false, options: options)
    }

    /// Opens an existing store once, refusing writes and checkpoints (ADR-0136).
    public convenience init(readOnlyPath path: String, options: Options = Options()) throws(RelateError) {
        try self.init(path: path, readOnly: true, options: options)
    }

    /// Opens the store at a file URL: writable (created when missing) by
    /// default, or — with `readOnly` — an existing store opened once,
    /// refusing writes and checkpoints. The engine opens local paths only,
    /// so a URL that is not a `file:` URL, or a `file:` URL naming a host
    /// other than `localhost` (in any letter case, with or without the
    /// trailing dot of a fully qualified name), is refused with
    /// ``RelateError/invalidParameter(_:)`` rather than opened as whatever
    /// local path its path component happens to spell.
    public convenience init(
        url: URL, readOnly: Bool = false, options: Options = Options()
    ) throws(RelateError) {
        try Database.requireLocalFile(url)
        try self.init(path: url.path, readOnly: readOnly, options: options)
    }

    /// The package's rule for a URL that names a store: a `file:` URL with
    /// no host, or `localhost`. Every entry point that takes a store URL
    /// refuses any other through here.
    static func requireLocalFile(_ url: URL) throws(RelateError) {
        guard url.isFileURL else {
            throw RelateError.invalidParameter(
                "a store URL must be a file URL, got scheme \(quotedWire(url.scheme ?? ""))")
        }
        let host = url.host ?? ""
        guard ["", "localhost", "localhost."].contains(host.lowercased()) else {
            throw RelateError.invalidParameter(
                "a store URL must name a local file, got host \(quotedWire(host))")
        }
    }

    /// Refuses `operation` on a database opened read-only: the one place
    /// that refusal is worded.
    func requireWritable(for operation: String) throws(RelateError) {
        guard !isReadOnly else {
            throw RelateError.misuse("\(operation) on a database opened read-only")
        }
    }

    /// A fresh in-memory store.
    public static func inMemory(options: Options = Options()) throws(RelateError) -> Database {
        try Database(path: ":memory:", options: options)
    }

    private convenience init(path: String, readOnly: Bool, options: Options) throws(RelateError) {
        // The one decision produces every fact of the target: the entry,
        // the symbol that names it, and the read-only-ness it installs.
        let (symbol, entry) = readOnly
            ? ("relate_database_open_read_only", relate_database_open_read_only)
            : ("relate_database_open", relate_database_open)
        try self.init(
            path: path, options: options, what: "opening the database at '\(path)'",
            target: OpenTarget(symbol: symbol, isReadOnly: readOnly, open: { (out: UnsafeMutablePointer<OpaquePointer?>, err: UnsafeMutablePointer<UnsafeMutablePointer<CChar>?>)
                throws(RelateError) -> relate_status in
                try withCString(path, what: "path") { uri in entry(uri, out, err) }
            }))
    }

    /// One C ABI entry an open can run, with everything the same decision
    /// picks: the call, the symbol that names it in a contract-violation
    /// report, and the read-only-ness the entry's grammar installs — one
    /// value, so the mode, the label and the entry cannot drift apart.
    struct OpenTarget {
        let symbol: String
        let isReadOnly: Bool
        let open: OpenCrossing
    }

    /// The one designated open every public spelling delegates to (a
    /// path, a URL, `:memory:`, or a `.rl` bundle's bytes —
    /// `Database+BundleBytes.swift`): `target` is the one value of the
    /// entry being opened — the call it runs through the shared
    /// out-handle and error out-param, the symbol that names it, and the
    /// read-only-ness it installs — while this init owns what every open
    /// shares: the checks that precede any engine call, and the state a
    /// successful call installs. `open` is a closure, not a source
    /// value, so the bytes stay inside their buffer's scope for the
    /// call's duration. Internal, not private: the bundle-bytes
    /// extension's shared half delegates here.
    init(
        path: String, options: Options, what: String, target: OpenTarget
    ) throws(RelateError) {
        guard options.maxReaders >= 1 else {
            throw RelateError.invalidParameter(
                "a database needs at least one reader, got maxReaders \(options.maxReaders)")
        }
        // The package links the library at build time, so a v1 library
        // already failed to link; this is the startup assert the v2
        // contract still asks for.
        guard relate_abi_version() == 2 else {
            throw RelateError.decoding(
                "unsupported Relate C ABI version \(relate_abi_version()) (need 2)")
        }
        var out: OpaquePointer?
        var err: UnsafeMutablePointer<CChar>? = nil
        try check(try target.open(&out, &err), err, what)
        self.core = DatabaseCore(handle: try requireHandle(out, target.symbol))
        self.path = path
        self.isReadOnly = target.isReadOnly
        self.pool = ConnectionPool(maxReaders: options.maxReaders)
    }

    /// A new connection on the default namespace, `neo4j`.
    public func connect() throws(RelateError) -> Connection {
        try connect(namespace: .neo4j)
    }

    /// A new connection whose session namespace is `namespace` (ADR-0117):
    /// `.neo4j` or `.system`; a hidden namespace fails as unknown.
    public func connect(namespace: DatabaseNamespace) throws(RelateError) -> Connection {
        try connect(namespaceNamed: namespace.rawValue)
    }

    /// A new connection whose session namespace is named `namespace`
    /// (`nil` is `neo4j`).
    @available(*, deprecated, message: "the namespaces are fixed: pass a DatabaseNamespace to connect(namespace:)")
    public func connect(namespace: String?) throws(RelateError) -> Connection {
        try connect(namespaceNamed: namespace ?? DatabaseNamespace.neo4j.rawValue)
    }

    /// A caller-made connection on the namespace named `name`: it keeps this
    /// database alive.
    func connect(namespaceNamed name: String) throws(RelateError) -> Connection {
        try Connection(handle: try core.openSession(namespaceNamed: name), core: core, database: self, keeping: self)
    }

    /// A connection for the managed pool, on the default namespace. It
    /// refers back to this database without keeping it alive: the database
    /// owns the pool, so a pool connection that owned the database would
    /// keep both alive for ever.
    func connectManaged() throws(RelateError) -> Connection {
        try Connection(
            handle: try core.openSession(namespaceNamed: DatabaseNamespace.neo4j.rawValue), core: core,
            database: self, keeping: nil)
    }

    /// Writes a checkpoint and truncates the WAL.
    public func checkpoint() throws(RelateError) {
        try core.checkpoint(describing: path)
    }
}

/// The open store handle, closed when its last holder — the `Database`
/// object or any ``Connection`` — is released.
///
/// `@unchecked Sendable` because it stores an `OpaquePointer`; the C ABI
/// documents a `relate_database` as safe to share across threads.
final class DatabaseCore: @unchecked Sendable {
    private let handle: OpaquePointer
    /// The trace handler and commit subscribers every connection reports to.
    let hub = ObserverHub()

    init(handle: OpaquePointer) {
        self.handle = handle
    }

    deinit {
        hub.finish()
        // A close failure here has no caller to report to; the handle is
        // freed either way (poisoned handles included).
        _ = relate_database_close(handle)
    }

    /// The one crossing that opens a session, returning its handle. The
    /// engine matches `name` against its fixed namespaces and refuses any
    /// other.
    func openSession(namespaceNamed name: String) throws(RelateError) -> OpaquePointer {
        var out: OpaquePointer?
        var err: UnsafeMutablePointer<CChar>? = nil
        let status = try withCString(name, what: "namespace") {
            relate_connect_namespace(handle, $0, &out, &err)
        }
        try check(status, err, "connecting to namespace '\(name)'")
        return try requireHandle(out, "relate_connect_namespace")
    }

    func checkpoint(describing path: String) throws(RelateError) {
        var err: UnsafeMutablePointer<CChar>? = nil
        try check(relate_checkpoint(handle, &err), err, "checkpointing '\(path)'")
    }
}

/// One session on a ``Database``. Not `Sendable`, matching the C ABI's
/// "do not share a connection across threads": keep each connection inside
/// one actor (or one thread) and open another for concurrent work.
public final class Connection {
    private let handle: OpaquePointer
    /// Keeps the store open for as long as this connection lives.
    let core: DatabaseCore
    /// The database this connection was made from. Holding a connection
    /// from ``Database/connect()`` keeps it open.
    public unowned let database: Database
    /// What keeps `database` alive: the database itself for a caller-made
    /// connection. A connection the managed pool opened holds none: its
    /// database owns it (through the pool) and outlives it, so it only
    /// refers back.
    private let owner: Database?
    /// The counters of the open explicit transaction's statements: what its
    /// commit reports to the database's commit stream. `begin` starts the
    /// total, `commit` and `rollback` end it.
    private var uncommittedStats = QueryStats.zero

    /// Ends the statement running on this connection from any thread
    /// (ADR-0906). A ``Connection`` is not `Sendable`, so the canceller is
    /// the one piece of it another thread may hold: hand it to the code
    /// that decides to stop the statement.
    public let canceller: ConnectionCanceller

    fileprivate init(handle: OpaquePointer, core: DatabaseCore, database: Database, keeping owner: Database?) throws(RelateError) {
        do {
            self.canceller = try ConnectionCanceller(taking: handle)
        } catch {
            _ = relate_disconnect(handle)
            throw error
        }
        self.handle = handle
        self.core = core
        self.database = database
        self.owner = owner
    }

    deinit {
        _ = relate_disconnect(handle)
    }

    /// Changes the session namespace to `.neo4j` or `.system`; only
    /// allowed between transactions.
    public func setNamespace(_ namespace: DatabaseNamespace) throws(RelateError) {
        try setNamespace(named: namespace.rawValue)
    }

    /// Changes the session namespace, by name; only allowed between
    /// transactions.
    @available(*, deprecated, message: "the namespaces are fixed: pass a DatabaseNamespace to setNamespace(_:)")
    public func setNamespace(_ name: String) throws(RelateError) {
        try setNamespace(named: name)
    }

    /// Bounds each following statement on this connection to `timeout`
    /// (ADR-0692). A statement still running past it is cancelled and the
    /// call throws a `RelateError` with the code
    /// `Neo.ClientError.Transaction.TransactionTimedOutClientConfiguration`;
    /// the connection stays usable. `nil` clears the bound (the default: none).
    public func setStatementTimeout(_ timeout: Duration?) throws(RelateError) {
        let ms: UInt64
        if let timeout {
            // Negative durations carry negative components (even with zero
            // seconds), so test the duration, not the seconds field.
            guard timeout >= .zero else {
                throw RelateError.invalidParameter("statement timeout must not be negative")
            }
            let parts = timeout.components
            let fraction = UInt64((parts.attoseconds + 999_999_999_999_999) / 1_000_000_000_000_000)
            let (wholeMs, tooBig) = UInt64(parts.seconds).multipliedReportingOverflow(by: 1000)
            let (total, overflow) = wholeMs.addingReportingOverflow(fraction)
            guard !tooBig, !overflow else {
                throw RelateError.invalidParameter("statement timeout is too large")
            }
            ms = total
        } else {
            ms = 0
        }
        var err: UnsafeMutablePointer<CChar>? = nil
        let status = relate_conn_set_statement_timeout(handle, ms, &err)
        try check(status, err, "setting the statement timeout")
    }

    /// Runs `body` with this connection armed read-only (ADR-0887) and then
    /// restores the mode the connection had, whatever the outcome. Inside
    /// `body` the engine's plan gate refuses every statement that would
    /// change the graph or the catalog at admission: ``query(_:_:)`` throws
    /// a `RelateError` whose engine code is
    /// `Neo.ClientError.Statement.AccessMode` (GQLSTATUS 42N02), nothing is
    /// written and the connection stays usable. Reads, `SHOW` and `EXPLAIN`
    /// of a read run.
    ///
    /// The scope covers a transaction when `begin()` and `commit()` (or
    /// `rollback()`) are both inside `body`. Arming only narrows: a
    /// connection that is already read stays read, the mode restored is
    /// exactly the one read on entry, and a read-only open keeps its own
    /// refusal whatever the mode. The raw access-mode crossings are never
    /// exposed.
    public func withReadOnly<T>(_ body: () throws(RelateError) -> T) throws(RelateError) -> T {
        let previous = relate_conn_access_mode(handle)
        guard previous >= 0 else {
            throw RelateError.misuse("the connection is unusable (access mode unavailable)")
        }
        try setAccessMode(Int32(RELATE_ACCESS_READ.rawValue))
        let result: T
        do {
            result = try body()
        } catch {
            // Restoring must not mask the body's own error.
            try? setAccessMode(previous)
            throw error
        }
        try setAccessMode(previous)
        return result
    }

    private func setAccessMode(_ mode: Int32) throws(RelateError) {
        var err: UnsafeMutablePointer<CChar>? = nil
        let status = relate_conn_set_access_mode(handle, mode, &err)
        try check(status, err, "setting the access mode")
    }

    /// The one crossing that changes the session namespace; the engine
    /// refuses a name outside its fixed namespaces.
    func setNamespace(named name: String) throws(RelateError) {
        var err: UnsafeMutablePointer<CChar>? = nil
        let status = try withCString(name, what: "namespace") {
            relate_conn_set_namespace(handle, $0, &err)
        }
        try check(status, err, "setting the namespace to '\(name)'")
    }

    /// Runs one statement. An empty `parameters` binds none; otherwise each
    /// entry crosses through the typed params builder (ADR-0502 §4) — no
    /// JSON on the way, so temporals, points, vectors, non-finite floats and
    /// full-range integers all bind.
    @discardableResult
    public func query(_ cypher: String, _ parameters: [String: CypherValue] = [:])
        throws(RelateError) -> QueryResult
    {
        try core.hub.observing(cypher, parameters) { () throws(RelateError) in
            let result = try execute(cypher, parameters)
            // Part of the observed step, so an auto-commit statement's
            // commit is published before the trace handler hears of it.
            noteCommitted(result)
            return result
        }
    }

    /// Commit bookkeeping for one successful statement. A bookmark is the
    /// engine saying the statement committed by itself (auto-commit), and
    /// that commit is published; without one, its counters wait for the
    /// commit of the transaction it ran in.
    private func noteCommitted(_ result: QueryResult) {
        if let bookmark = result.bookmark {
            core.hub.publish(Commit(bookmark: bookmark, stats: result.stats, tags: []))
        } else {
            uncommittedStats = uncommittedStats + result.stats
        }
    }

    /// The statement itself, unobserved: bind, cross, check, copy out. The
    /// package's own housekeeping statements (the poison probe) run here,
    /// so they reach neither a trace nor the commit bookkeeping.
    func execute(_ cypher: String, _ parameters: [String: CypherValue] = [:])
        throws(RelateError) -> QueryResult
    {
        try statement(
            relate_query_params, cypher, parameters,
            what: (text: "query", call: "running the statement", symbol: "relate_query_params"))
    }

    /// The one statement crossing (query and classify): the ABI's two
    /// statement entry points share their exact signature, so bind, cross,
    /// check, copy out has one home, parameterized over the entry symbol
    /// and its labels.
    private func statement(
        _ entry: (OpaquePointer?, UnsafePointer<CChar>?, OpaquePointer?,
            UnsafeMutablePointer<OpaquePointer?>?,
            UnsafeMutablePointer<UnsafeMutablePointer<CChar>?>?) -> relate_status,
        _ cypher: String,
        _ parameters: [String: CypherValue],
        what: (text: String, call: String, symbol: String)
    ) throws(RelateError) -> QueryResult {
        let params: OpaquePointer? = try parameters.isEmpty ? nil : bindParameters(parameters)
        defer { if let params { relate_params_free(params) } }
        var out: OpaquePointer?
        var err: UnsafeMutablePointer<CChar>? = nil
        let status = try withCString(cypher, what: what.text) { q in
            entry(handle, q, params, &out, &err)
        }
        try check(status, err, what.call)
        let result = try requireHandle(out, what.symbol)
        defer { relate_destroy_result(result) }
        // A statement failure rides the result (ADR-0502 §2): the call
        // returns OK, so this check is what tells a failing statement from
        // an empty one. The json is result-owned — no free, unlike the
        // out-param channel `takeError` serves.
        if relate_result_is_error(result) != 0 {
            throw engineError(from: relate_result_error_json(result), what: "the error result")
        }
        return try QueryResult.materialize(result)
    }

    /// Classifies a statement without executing it (ADR-0773): the EXPLAIN
    /// run's result shape — the plan-derived ``QueryResult/queryType``, the
    /// structured ``QueryResult/plan`` and the plan-time
    /// ``QueryResult/notifications``, no rows — over the statement as
    /// sent, with `parameters` bound exactly as ``query(_:_:)`` binds
    /// them, so the plan is the run's. A caller-typed `PROFILE`
    /// classifies as the statement it wraps and never runs:
    /// `classify("PROFILE CREATE (n)")` answers ``QueryType/write`` and
    /// leaves the graph untouched. A syntax error throws the same
    /// ``RelateError`` ``query(_:_:)`` reports for it — the caller's own
    /// statement, caret at the caller's own column. Unobserved, like
    /// ``execute(_:_:)``: classification runs no statement, so it
    /// reaches neither a trace nor the commit bookkeeping.
    public func classify(_ cypher: String, _ parameters: [String: CypherValue] = [:])
        throws(RelateError) -> QueryResult
    {
        try statement(
            relate_classify_params, cypher, parameters,
            what: (text: "classify", call: "classifying the statement", symbol: "relate_classify_params"))
    }

    /// Runs one statement with Swift values as parameters: each converts
    /// through ``CypherValueConvertible`` — strings, numbers, optionals
    /// (`nil` is `null`), arrays, string-keyed dictionaries, `Date`, `URL`,
    /// `UUID` and the typed structs.
    ///
    /// Disfavored so that a dictionary of literals keeps resolving to the
    /// `[String: CypherValue]` entry point, with no conversion pass.
    @_disfavoredOverload
    @discardableResult
    public func query(_ cypher: String, _ parameters: [String: any CypherValueConvertible])
        throws(RelateError) -> QueryResult
    {
        try query(cypher, try convertParameters(parameters))
    }

    public func begin() throws(RelateError) {
        var err: UnsafeMutablePointer<CChar>? = nil
        try check(relate_conn_begin(handle, &err), err, "beginning the transaction")
        uncommittedStats = .zero
    }

    /// Commits the explicit transaction and returns its bookmark
    /// (`"relate:<n>"`, the engine's monotonic commit sequence) — `nil`
    /// when the transaction committed nothing (no write ran, or every write
    /// was a no-op); no bookmark is fabricated. A failed commit throws the
    /// typed engine error — e.g. a retryable write conflict (ADR-0439).
    @discardableResult
    public func commit() throws(RelateError) -> String? {
        try commit(tags: [])
    }

    /// `commit()`, with the `tags` its commit carries to the database's
    /// commit stream.
    @discardableResult
    func commit(tags: Set<String>) throws(RelateError) -> String? {
        // The transaction's bookkeeping ends here, whether or not the
        // commit succeeds.
        let stats = uncommittedStats
        uncommittedStats = .zero
        var bookmark: UnsafeMutablePointer<CChar>? = nil
        var err: UnsafeMutablePointer<CChar>? = nil
        try check(
            relate_conn_commit(handle, &bookmark, &err), err, "committing the transaction")
        // OK: a non-NULL *bookmark_out is the caller-owned bookmark; NULL
        // means the transaction committed nothing (ADR-0510).
        guard let bookmark else { return nil }
        defer { relate_free_string(bookmark) }
        let text = try required(bookmark, "the commit's bookmark")
        core.hub.publish(Commit(bookmark: text, stats: stats, tags: tags))
        return text
    }

    public func rollback() throws(RelateError) {
        uncommittedStats = .zero
        var err: UnsafeMutablePointer<CChar>? = nil
        try check(relate_conn_rollback(handle, &err), err, "rolling back the transaction")
    }
}
