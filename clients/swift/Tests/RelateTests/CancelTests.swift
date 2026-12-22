import Foundation
import Testing

@testable import Relate

@Suite struct CancelTests {
    static let runaway = "UNWIND range(1, 10000000000) AS i RETURN count(i) AS c"

    /// Cancels from another thread every 10 ms until the statement returns:
    /// a cancel that lands before the statement starts is dropped.
    private func cancelRepeatedly(_ canceller: ConnectionCanceller, until done: @escaping @Sendable () -> Bool) {
        let thread = Thread {
            while !done() {
                canceller.cancel()
                Thread.sleep(forTimeInterval: 0.01)
            }
        }
        thread.start()
    }

    @Test func cancelEndsARunningStatementAndTheConnectionStaysUsable() throws {
        let conn = try Database.inMemory().connect()
        let flag = DoneFlag()
        cancelRepeatedly(conn.canceller) { flag.isSet }
        defer { flag.set() }

        do {
            _ = try conn.query(Self.runaway)
            Issue.record("the runaway statement must be cancelled")
        } catch {
            flag.set()
            #expect(error.engineError?.code == "Neo.ClientError.Transaction.TransactionTimedOut")
            #expect(error.engineError?.message.contains("query cancelled") == true)
        }
        #expect(try conn.query("RETURN 1 AS n").scalar() == 1)
    }

    @Test func aCancelBetweenStatementsIsDropped() throws {
        let conn = try Database.inMemory().connect()
        conn.canceller.cancel()
        #expect(try conn.query("RETURN 2 AS n").scalar() == 2)
    }

    @Test func aCancellerOutlivesItsConnectionAsANoOp() throws {
        let canceller: ConnectionCanceller
        do {
            let conn = try Database.inMemory().connect()
            canceller = conn.canceller
        }
        canceller.cancel()
        canceller.cancel()
    }
}

/// A thread-safe "the statement returned" flag the canceller thread polls.
private final class DoneFlag: @unchecked Sendable {
    private let lock = NSLock()
    private var value = false
    var isSet: Bool { lock.withLock { value } }
    func set() { lock.withLock { value = true } }
}
