import Foundation
import Testing

@testable import Relate

/// The bundle-bytes grammars on the client (ADR-0835), driven through
/// the public API against the C ABI: the ephemeral read-only open and
/// the durable-target clone — the path a downloaded `.rl` takes.
@Suite struct BundleBytesTests {
    /// Bytes of a `.rl` bundle holding one `:Seed` node with its commit
    /// still in the WAL (closing never checkpoints): an open from these
    /// bytes answers the node only by replaying the tail, exactly as a
    /// `.rl` path open does.
    private func seedBundleBytes() async throws -> Data {
        try await withTemporaryStoreFile { url -> Data in
            do {
                let writer = try Database(url: url)
                try writer.connect().query("CREATE (:Seed {name: 'ada'})")
            }
            return try Data(contentsOf: url)
        }
    }

    /// One open of a cloned destination: the rows the bytes carry answer
    /// through it, and it takes a write — every destination form is a
    /// writable store.
    private func assertsAWritableClone(at path: String) throws {
        let clone = try Database(path: path)
        #expect(!clone.isReadOnly)
        let conn = try clone.connect()
        #expect(try countNodes("Seed", in: conn) == 1)
        try conn.query("CREATE (:Grown)")
        #expect(try countNodes("Seed", in: conn) == 1)
    }

    @Test func theBytesOpenAnswersTheBundlesWalTailAndRefusesWrites() async throws {
        let bytes = try await seedBundleBytes()
        let db = try Database(bundleBytes: bytes)
        #expect(db.isReadOnly)
        #expect(db.path == Database.bundleBytesPath)
        let conn = try db.connect()
        #expect(try countNodes("Seed", in: conn) == 1)
        // The read-only refusal rides the statement's result, and the
        // checkpoint's on its own call's channel — exactly like a
        // readOnlyPath open.
        #expect(try engineMessage { try conn.query("CREATE (:Nope)") }.contains("read-only"))
        #expect(try engineMessage { try db.checkpoint() }.contains("read-only"))
    }

    @Test func anArrayOpensTheSameStoreAsData() async throws {
        let bytes = try await seedBundleBytes()
        let db = try Database(bundleBytes: [UInt8](bytes))
        #expect(try countNodes("Seed", in: try db.connect()) == 1)
    }

    @Test func malformedBytesRefuseInsteadOfOpeningEmpty() throws {
        #expect(try engineMessage { _ = try Database(bundleBytes: Data()) }
            .contains("existing database"))
        #expect(try engineMessage { _ = try Database(bundleBytes: [UInt8]()) }
            .contains("existing database"))
        #expect(try engineMessage { _ = try Database(bundleBytes: Data("not a bundle".utf8)) }
            .contains("bundle"))
    }

    @Test func theBytesOpenChecksThePoolOptionsBeforeTheEngine() async throws {
        let bytes = try await seedBundleBytes()
        #expect(try invalidParameterMessage {
            _ = try Database(bundleBytes: bytes, options: Database.Options(maxReaders: 0))
        }.contains("maxReaders"))
    }

    @Test func theClonePublishesAWritableStoreInEveryDestinationForm() async throws {
        let bytes = try await seedBundleBytes()
        // A `.rl` suffix names a single-file bundle; no suffix, a Native
        // directory (the suffix rule of every store destination).
        try withTemporaryStoreFile { cloneURL in
            try Database.clone(bundleBytes: bytes, to: cloneURL.path)
            try self.assertsAWritableClone(at: cloneURL.path)
        }
        try withTemporaryStore { clonePath in
            try Database.clone(bundleBytes: [UInt8](bytes), to: clonePath)
            try self.assertsAWritableClone(at: clonePath)
        }
    }

    @Test func refusedClonesNeverLeaveADestinationBehind() async throws {
        let bytes = try await seedBundleBytes()
        try await withTemporaryDirectory { dir in
            let fresh = dir.appendingPathComponent("fresh").path
            let taken = dir.appendingPathComponent("taken")
            try "taken".write(to: taken, atomically: true, encoding: .utf8)
            // A malformed source refuses before the destination exists.
            #expect(try engineMessage {
                try Database.clone(bundleBytes: Data("not a bundle".utf8), to: fresh)
            }.contains("bundle"))
            #expect(!FileManager.default.fileExists(atPath: fresh))
            // An existing destination is refused, not adopted.
            #expect(try engineMessage {
                try Database.clone(bundleBytes: bytes, to: taken.path)
            }.contains("already exists"))
            #expect(try String(contentsOf: taken, encoding: .utf8) == "taken")
            // A memory destination has no place to publish to.
            #expect(try engineMessage {
                try Database.clone(bundleBytes: bytes, to: ":memory:")
            }.contains("clone destination"))
        }
    }
}
