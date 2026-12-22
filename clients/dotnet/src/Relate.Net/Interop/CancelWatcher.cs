namespace Relate.Net.Interop;

/// <summary>
/// Binds a <see cref="CancellationToken"/> to one statement's native call (ADR-0906): once the token
/// is cancelled it requests the cancel every few milliseconds until disposed, because a cancel that
/// lands before the statement starts is dropped. Created and disposed around the native call with the
/// connection's gate held, so no cancel can outlive the statement or reach the next one.
/// </summary>
internal sealed class CancelWatcher : IDisposable
{
    private static readonly TimeSpan s_poll = TimeSpan.FromMilliseconds(10);

    private readonly CancelHandle _handle;
    private readonly CancellationTokenSource _done = new();
    private readonly object _lock = new();
    private readonly CancellationTokenRegistration _registration;
    private Task? _loop;
    private bool _stopped;

    internal CancelWatcher(CancelHandle handle, CancellationToken token)
    {
        _handle = handle;
        if (token.CanBeCanceled)
        {
            _registration = token.Register(Start);
        }
    }

    private void Start()
    {
        lock (_lock)
        {
            if (_stopped || _loop is not null)
            {
                return;
            }

            _loop = Task.Run(Repeat);
        }
    }

    private void Repeat()
    {
        while (!_done.IsCancellationRequested)
        {
            _handle.Cancel();
            _done.Token.WaitHandle.WaitOne(s_poll);
        }
    }

    /// <summary>Stops the repeating cancel and waits for it to end.</summary>
    public void Dispose()
    {
        Task? loop;
        lock (_lock)
        {
            _stopped = true;
            loop = _loop;
        }

        _registration.Dispose();
        _done.Cancel();
        loop?.Wait();
        _done.Dispose();
    }
}
