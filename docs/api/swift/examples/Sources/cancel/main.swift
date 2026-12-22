import Foundation
import Relate

let db = try Database.inMemory()
let conn = try db.connect()

// Stop a running statement from another thread (ADR-0906). A Connection is
// not Sendable, so its canceller is what the other thread holds. A cancel
// before the statement starts is dropped, so repeat it until the statement
// returns.
final class Done: @unchecked Sendable {
    private let lock = NSLock()
    private var value = false
    var isSet: Bool { lock.withLock { value } }
    func set() { lock.withLock { value = true } }
}

let done = Done()
let canceller = conn.canceller
let thread = Thread {
    while !done.isSet {
        canceller.cancel()
        Thread.sleep(forTimeInterval: 0.01)
    }
}
thread.start()
do {
    _ = try conn.query("UNWIND range(1, 10000000000) AS i RETURN count(i) AS c")
    preconditionFailure("expected the statement to be cancelled")
} catch {
    done.set()
    precondition(error.engineError?.code == "Neo.ClientError.Transaction.TransactionTimedOut")
}

// The connection stays usable.
let one = try conn.query("RETURN 1 AS n").scalar()
precondition(one == 1)
print("cancelled from another thread; the connection stays usable")
