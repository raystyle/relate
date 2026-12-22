namespace Relate.Net.Interop;

/// <summary>
/// The connection's native cancel handle (ADR-0906): taken once at connect, kept outside the
/// connection's call gate so <see cref="Cancel"/> reaches a statement that holds it. Its own lock
/// serializes a cancel against the free, so a cancel after disposal is a no-op.
/// </summary>
internal sealed class CancelHandle : IDisposable
{
    /// <summary>The code the engine answers a cancelled statement with.</summary>
    internal const string CancelledCode = "Neo.ClientError.Transaction.TransactionTimedOut";

    private readonly object _lock = new();
    private nint _handle;

    private CancelHandle(nint handle)
    {
        _handle = handle;
    }

    /// <summary>Takes the cancel handle of <paramref name="connection"/>.</summary>
    internal static unsafe CancelHandle Acquire(ConnectionHandle connection)
    {
        nint err = 0;
        RelateStatus status = NativeMethods.relate_conn_cancel_handle(connection, out nint handle, &err);
        Native.Check(status, err, "cancel handle");
        return new CancelHandle(handle);
    }

    /// <summary>Requests the cancel of the statement running now, if any; a no-op once disposed.</summary>
    internal void Cancel()
    {
        lock (_lock)
        {
            if (_handle != 0)
            {
                NativeMethods.relate_cancel_handle_cancel(_handle);
            }
        }
    }

    /// <summary>Frees the native handle; idempotent.</summary>
    public void Dispose()
    {
        lock (_lock)
        {
            if (_handle != 0)
            {
                NativeMethods.relate_cancel_handle_free(_handle);
                _handle = 0;
            }
        }
    }
}
