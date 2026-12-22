import CRelate
import Foundation

// MARK: - Bundle bytes (ADR-0835)

/// The bundle-bytes grammars on the `Database` type: the ephemeral
/// read-only open from a `.rl` bundle's bytes, and the durable-target
/// clone that publishes those bytes as a new writable store. Both input
/// kinds — `Data` and `[UInt8]` — cross through `withBytes`, each under
/// its own storage; the shared half of the open is one private
/// convenience init, and of the clone one private crossing.
extension Database {
    /// The `path` of a database opened from bundle bytes: a label, not a
    /// path — the bytes never receive a host file (ADR-0835). It stands
    /// in for one where a store's identity is spelled out (a checkpoint
    /// refusal, a log line).
    public static let bundleBytesPath = "<bundle-bytes>"

    /// Opens the store a `.rl` bundle's bytes carry (ADR-0835) — the
    /// exact contents of a bundle: a downloaded file, an attachment, an
    /// in-process buffer — as a read-only view with no host file, no
    /// lock and no filesystem touch on the source side. The snapshot
    /// loads, any in-bundle WAL past the checkpoint replays, and the
    /// bytes are read-only input, released once the load completes.
    /// Reads succeed; writes and checkpoints refuse exactly like
    /// ``init(readOnlyPath:options:)``. A writable store from the same
    /// bytes is ``clone(bundleBytes:to:)``.
    public convenience init(bundleBytes: Data, options: Options = Options()) throws(RelateError) {
        try self.init(
            openBytes: { (out: UnsafeMutablePointer<OpaquePointer?>, err: UnsafeMutablePointer<UnsafeMutablePointer<CChar>?>)
                throws(RelateError) -> relate_status in
                try withBytes(bundleBytes) { base, count in
                    relate_database_open_bytes(base, count, out, err)
                }
            },
            options: options)
    }

    /// The ephemeral bytes grammar over an array's storage — the same
    /// open as ``init(bundleBytes:options:)``, without the `Data` copy an
    /// array would otherwise pay.
    public convenience init(bundleBytes: [UInt8], options: Options = Options()) throws(RelateError) {
        try self.init(
            openBytes: { (out: UnsafeMutablePointer<OpaquePointer?>, err: UnsafeMutablePointer<UnsafeMutablePointer<CChar>?>)
                throws(RelateError) -> relate_status in
                try withBytes(bundleBytes) { base, count in
                    relate_database_open_bytes(base, count, out, err)
                }
            },
            options: options)
    }

    /// Publishes the store a `.rl` bundle's bytes carry into a new store
    /// at `path` (ADR-0835) — the durable-target grammar: the same bytes
    /// ``init(bundleBytes:options:)`` reads, through the engine's clone
    /// machinery. `path` follows the suffix rule of every store
    /// destination: `.rl` (or the legacy `.cl`) is a single-file bundle,
    /// anything else a Native directory. The destination must not already
    /// exist — an existing one is refused, not adopted — and the source
    /// bytes validate before it is created: a refused source never leaves
    /// a destination behind, and a failure after it is created removes
    /// it. The clone is a writable store; open it with
    /// ``init(path:options:)``.
    public static func clone(bundleBytes: Data, to path: String) throws(RelateError) {
        try withBytes(bundleBytes) { (base: UnsafePointer<UInt8>?, count: Int) throws(RelateError) in
            try cloneFromBytes(base, count, path)
        }
    }

    /// The durable-target grammar over an array's storage — the same
    /// clone as ``clone(bundleBytes:to:)``, without the `Data` copy.
    public static func clone(bundleBytes: [UInt8], to path: String) throws(RelateError) {
        try withBytes(bundleBytes) { (base: UnsafePointer<UInt8>?, count: Int) throws(RelateError) in
            try cloneFromBytes(base, count, path)
        }
    }

    /// The bytes opens' shared half: the bytes target — one entry, one
    /// symbol, read-only by construction, chosen together as one value —
    /// over a crossing that holds the caller's buffer.
    private convenience init(openBytes: @escaping OpenCrossing, options: Options) throws(RelateError) {
        try self.init(
            path: Database.bundleBytesPath, options: options,
            what: "opening the database from bundle bytes",
            target: OpenTarget(symbol: "relate_database_open_bytes", isReadOnly: true, open: openBytes))
    }

    /// The clone's one crossing, under a public overload's buffer scope:
    /// the bytes and the destination path into
    /// `relate_database_clone_from_bytes`.
    private static func cloneFromBytes(
        _ bytes: UnsafePointer<UInt8>?, _ count: Int, _ path: String
    ) throws(RelateError) {
        var err: UnsafeMutablePointer<CChar>? = nil
        let status = try withCString(path, what: "path") { dest in
            relate_database_clone_from_bytes(bytes, count, dest, &err)
        }
        try check(status, err, "cloning the bundle bytes to '\(path)'")
    }
}
