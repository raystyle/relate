import Foundation
import Relate

// The bundle-bytes grammars (ADR-0835): open a store from the bytes of a
// .rl bundle with no host file on the source side, then clone those bytes
// into a durable store. The bundle here is written through its path and
// read back — the same bytes a download or an attachment would carry.
let bundleURL = FileManager.default.temporaryDirectory
    .appendingPathComponent("bundle-bytes-\(UUID().uuidString).rl")
let cloneURL = FileManager.default.temporaryDirectory
    .appendingPathComponent("bundle-bytes-clone-\(UUID().uuidString).rl")
defer {
    try? FileManager.default.removeItem(at: bundleURL)
    try? FileManager.default.removeItem(at: cloneURL)
}

// Make the bundle: one write through a .rl path, closed before any
// checkpoint — the commit rides the bundle's WAL, so the bytes open below
// answers it only by replaying the tail.
do {
    let writer = try Database(url: bundleURL)
    try writer.connect().query("CREATE (:Seed {name: 'ada'})")
}
let bytes = try Data(contentsOf: bundleURL)

// The ephemeral grammar: a read-only view with no host file.
let view = try Database(bundleBytes: bytes)
precondition(view.isReadOnly && view.path == Database.bundleBytesPath)
let conn = try view.connect()
let seedCount = try conn.query("MATCH (n:Seed) RETURN count(n)").scalar()
precondition(seedCount == 1)
do {
    try conn.query("CREATE (:Nope)")
    preconditionFailure("a bytes-opened database is read-only")
} catch {
    // No cast: the catch clause's error is statically a RelateError. The
    // refusal rides the statement's result, exactly like a read-only
    // path open.
    precondition(error.engineError?.message.contains("read-only") == true, "\(error)")
}

// The durable-target grammar: the same bytes, a new writable store.
try Database.clone(bundleBytes: bytes, to: cloneURL.path)
let clone = try Database(url: cloneURL)
let cloneConn = try clone.connect()
let clonedSeeds = try cloneConn.query("MATCH (n:Seed) RETURN count(n)").scalar()
precondition(clonedSeeds == 1)
try cloneConn.query("CREATE (:Grown)")

print("bundle bytes: read 1 Seed from \(bytes.count) bytes, cloned a writable store")
