import CRelate
import Foundation

/// Ends the statement running on one ``Connection`` from any thread
/// (ADR-0906), obtained from ``Connection/canceller``.
///
/// `cancel()` takes no connection lock and never waits for the statement:
/// the running call throws a `RelateError` whose engine code is
/// `Neo.ClientError.Transaction.TransactionTimedOut` and message
/// `query cancelled` (never a timeout), and the connection stays usable.
/// A cancel with no statement running is dropped, neither queued nor
/// sticky, so a late cancel never aborts the next statement — a caller that
/// must be sure repeats it until the statement returns. After the
/// connection is gone it does nothing. A cancelled statement fails like a
/// timed-out one: inside an explicit transaction it fails the transaction.
///
/// `@unchecked Sendable` because it stores an `OpaquePointer`; the C ABI
/// documents `relate_cancel_handle_cancel` as callable from any thread, and
/// the handle is freed only when the last reference to this object goes.
public final class ConnectionCanceller: @unchecked Sendable {
    private let handle: OpaquePointer

    /// Takes the cancel handle of the session `connection`.
    init(taking connection: OpaquePointer) throws(RelateError) {
        var out: OpaquePointer?
        var err: UnsafeMutablePointer<CChar>? = nil
        let status = relate_conn_cancel_handle(connection, &out, &err)
        try check(status, err, "taking the cancel handle")
        self.handle = try requireHandle(out, "relate_conn_cancel_handle")
    }

    deinit {
        relate_cancel_handle_free(handle)
    }

    /// Requests the cancel of the statement running now, if any.
    public func cancel() {
        relate_cancel_handle_cancel(handle)
    }
}
