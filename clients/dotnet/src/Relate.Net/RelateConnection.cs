using Relate.Net.Interop;
using static Relate.Net.Interop.NativeMethods;

namespace Relate.Net;

/// <summary>
/// A session on a <see cref="RelateDatabase"/> that runs Cypher statements, optionally inside an
/// explicit <see cref="RelateTransaction"/>.
/// </summary>
/// <remarks>
/// A connection is safe to share between threads: calls are serialized (one statement at a time).
/// For parallelism open one connection per worker. Disposing the connection rolls back an open
/// transaction.
/// </remarks>
public sealed class RelateConnection : IDisposable, IAsyncDisposable
{
    private readonly ConnectionHandle _handle;
    private readonly CancelHandle _cancel;
    private readonly SemaphoreSlim _gate = new(1, 1);
    private string _namespace;
    private volatile RelateTransaction? _transaction;
    private volatile bool _disposed;

    internal RelateConnection(RelateDatabase database, ConnectionHandle handle, CancelHandle cancel, string @namespace)
    {
        Database = database;
        _handle = handle;
        _cancel = cancel;
        _namespace = @namespace;
    }

    /// <summary>The database this connection belongs to.</summary>
    public RelateDatabase Database { get; }

    /// <summary>The session namespace used by statements without a <c>USE</c> clause.</summary>
    public string Namespace => _namespace;

    /// <summary>The open explicit transaction, or <see langword="null"/>.</summary>
    public RelateTransaction? CurrentTransaction => _transaction;

    /// <summary><see langword="true"/> once the connection has been disposed.</summary>
    public bool IsDisposed => _disposed;

    /// <summary>
    /// Runs a Cypher statement and returns its fully materialized result.
    /// </summary>
    /// <param name="cypher">The Cypher statement.</param>
    /// <param name="parameters">
    /// Named parameters (<c>$name</c>): any <c>IDictionary</c> / <c>IReadOnlyDictionary</c> with
    /// string keys, an anonymous object, or any object whose public properties become parameters.
    /// </param>
    /// <exception cref="RelateException">The statement failed (syntax, runtime or engine error).</exception>
    /// <exception cref="ArgumentException">A parameter value cannot be sent to relate.</exception>
    /// <exception cref="InvalidOperationException">The connection's transaction changed before the
    /// call could run (every statement verb enters the same crossing, whose currency check throws it).</exception>
    /// <exception cref="ObjectDisposedException">The connection has been disposed.</exception>
    public QueryResult Query(string cypher, object? parameters = null)
    {
        return StatementPrepared(StatementKind.Query, cypher, parameters, _transaction);
    }

    /// <summary>
    /// Runs a Cypher statement on a thread-pool thread. A cancelled token prevents a queued call and
    /// ends a running statement (ADR-0906): the call throws <see cref="OperationCanceledException"/>
    /// carrying the engine's cancellation <see cref="RelateException"/>.
    /// </summary>
    /// <inheritdoc cref="Query" />
    public Task<QueryResult> QueryAsync(string cypher, object? parameters = null, CancellationToken cancellationToken = default)
    {
        return StatementPreparedAsync(StatementKind.Query, cypher, parameters, _transaction, cancellationToken);
    }

    /// <summary>
    /// Classifies a Cypher statement without executing it (ADR-0773): the EXPLAIN run's result
    /// shape — the plan-derived <see cref="QueryResult.QueryType"/>, the structured
    /// <see cref="QueryResult.PlanJson"/> and the plan-time <see cref="QueryResult.Notifications"/>,
    /// no rows — over the statement as sent, with <paramref name="parameters"/> bound exactly as
    /// <see cref="Query"/> binds them, so the plan is the run's. A caller-typed
    /// <c>PROFILE</c> classifies as the statement it wraps and never runs:
    /// <c>Classify("PROFILE CREATE (n)")</c> answers <see cref="QueryType.Write"/> and leaves the
    /// graph untouched. A syntax error throws the same <see cref="RelateException"/>
    /// <see cref="Query"/> reports for it — the caller's own statement, caret at the caller's
    /// own column.
    /// </summary>
    /// <param name="cypher">The Cypher statement.</param>
    /// <param name="parameters">Named parameters (<c>$name</c>), bound exactly as
    /// <see cref="Query"/> binds them.</param>
    /// <exception cref="RelateException">The statement failed (syntax, planning or engine error).</exception>
    /// <exception cref="ArgumentException">A parameter value cannot be sent to relate.</exception>
    /// <exception cref="InvalidOperationException">The connection's transaction changed before the
    /// call could run (the crossing runs <see cref="StatementCore"/>'s currency check).</exception>
    /// <exception cref="ObjectDisposedException">The connection has been disposed.</exception>
    public QueryResult Classify(string cypher, object? parameters = null)
    {
        return StatementPrepared(StatementKind.Classify, cypher, parameters, _transaction);
    }

    /// <summary>
    /// Classifies a Cypher statement on a thread-pool thread. A cancelled token prevents a queued call
    /// and ends a running classification (ADR-0906): the call throws
    /// <see cref="OperationCanceledException"/> carrying the engine's cancellation
    /// <see cref="RelateException"/>.
    /// </summary>
    /// <inheritdoc cref="Classify" />
    public Task<QueryResult> ClassifyAsync(string cypher, object? parameters = null, CancellationToken cancellationToken = default)
    {
        return StatementPreparedAsync(StatementKind.Classify, cypher, parameters, _transaction, cancellationToken);
    }

    /// <summary>
    /// Changes the session namespace (<c>neo4j</c> or <c>system</c>).
    /// Not allowed while a transaction is open.
    /// </summary>
    /// <exception cref="RelateException">The namespace does not exist or a transaction is open.</exception>
    public unsafe void ChangeNamespace(string? @namespace)
    {
        // Null resolves to the default, as Connect does; an empty string defers to the engine's
        // 42N00 — one resolution and validation policy for both session-namespace writers.
        @namespace ??= RelateDatabase.DefaultNamespace;
        Native.ValidateCString(@namespace, nameof(@namespace));
        Exclusive(() =>
        {
            nint err = 0;
            Native.Check(relate_conn_set_namespace(_handle, @namespace, &err), err, "set namespace");
            _namespace = NormalizeNamespace(@namespace);
        });
    }

    /// <summary>
    /// Bounds each following statement on this connection to <paramref name="timeout"/> (ADR-0692).
    /// A statement still running past it is cancelled and the call throws a <see cref="RelateException"/>
    /// whose code is <c>Neo.ClientError.Transaction.TransactionTimedOutClientConfiguration</c>; the
    /// connection stays usable. <see cref="TimeSpan.Zero"/> clears the bound (the default: none).
    /// </summary>
    /// <exception cref="ArgumentOutOfRangeException">The timeout is negative.</exception>
    public unsafe void SetStatementTimeout(TimeSpan timeout)
    {
        ArgumentOutOfRangeException.ThrowIfLessThan(timeout, TimeSpan.Zero);
        var milliseconds = checked((ulong)Math.Ceiling(timeout.TotalMilliseconds));
        Exclusive(() =>
        {
            nint err = 0;
            Native.Check(relate_conn_set_statement_timeout(_handle, milliseconds, &err), err, "set statement timeout");
        });
    }

    /// <summary>
    /// Ends the statement running on this connection from another thread (ADR-0906). The running
    /// call throws <see cref="RelateException"/> with code
    /// <c>Neo.ClientError.Transaction.TransactionTimedOut</c> and message <c>query cancelled</c>
    /// (never a timeout); the connection stays usable. It never waits for the statement and never
    /// takes the connection's call gate. With no statement running it does nothing — a cancel is
    /// neither queued nor sticky, so a late cancel cannot abort the next statement — and after
    /// disposal it does nothing. A cancelled statement fails like a timed-out one: inside an explicit
    /// transaction it fails the transaction. A <see cref="CancellationToken"/> passed to
    /// <c>QueryAsync</c> (or <c>ClassifyAsync</c>) cancels its statement the same way and surfaces as an
    /// <see cref="OperationCanceledException"/>.
    /// </summary>
    public void Cancel() => _cancel.Cancel();

    /// <summary>
    /// Runs <paramref name="body"/> with this connection armed read-only (ADR-0887) and then restores
    /// the mode the connection had, whatever the outcome. Inside the body the engine's plan gate
    /// refuses every statement that would change the graph or the catalog at admission: the call
    /// throws a <see cref="RelateException"/> whose <see cref="RelateException.Code"/> is
    /// <c>Neo.ClientError.Statement.AccessMode</c> (GQLSTATUS 42N02), nothing is written and the
    /// connection stays usable. Reads, <c>SHOW</c> and <c>EXPLAIN</c> of a read run.
    /// <para>
    /// The scope covers a transaction when <see cref="BeginTransaction"/> and its commit or rollback
    /// are both inside the body. Arming only narrows: a connection that is already read stays read,
    /// the mode restored is exactly the one read on entry, and a read-only open keeps its own refusal
    /// whatever the mode. A failure to restore never replaces the body's own exception; it is thrown only when the body succeeded.
    /// Overlapping scopes keep the mode armed until the last one ends, so every statement on the connection is
    /// read-only while any scope is open. The raw access-mode setter is never exposed.
    /// </para>
    /// </summary>
    public T ReadOnly<T>(Func<T> body)
    {
        ArgumentNullException.ThrowIfNull(body);
        EnterReadOnly();
        T result;
        try
        {
            result = body();
        }
        catch
        {
            // Restoring must not mask the body's own failure.
            try
            {
                ExitReadOnly();
            }
            catch (Exception)
            {
                // The body's exception wins.
            }
            throw;
        }
        ExitReadOnly();
        return result;
    }

    /// <summary>The <see cref="ReadOnly{T}(Func{T})"/> scope for a body with no result.</summary>
    public void ReadOnly(Action body)
    {
        ArgumentNullException.ThrowIfNull(body);
        ReadOnly(() =>
        {
            body();
            return true;
        });
    }

    /// <summary><c>RELATE_ACCESS_READ</c> of the C ABI's <c>relate_access_mode</c> (ADR-0887).</summary>
    private const int AccessRead = 1;

    // The mode is connection-wide, so overlapping scopes (nested, or on threads sharing the
    // connection) share one arm: the first scope in arms read and remembers the mode it found, the
    // last scope out restores it, and a scope that ends while another runs never lifts the other's
    // refusal.
    private readonly object _scopeLock = new();
    private int _scopeDepth;
    private int _scopePrevious;

    private void EnterReadOnly()
    {
        lock (_scopeLock)
        {
            if (_scopeDepth == 0)
            {
                var previous = ReadAccessMode();
                SetAccessMode(AccessRead);
                _scopePrevious = previous;
            }
            _scopeDepth++;
        }
    }

    private void ExitReadOnly()
    {
        lock (_scopeLock)
        {
            _scopeDepth--;
            if (_scopeDepth == 0) SetAccessMode(_scopePrevious);
        }
    }

    private int ReadAccessMode() => Exclusive(() =>
    {
        var mode = relate_conn_access_mode(_handle);
        return mode >= 0
            ? mode
            : throw new InvalidOperationException("The connection is unusable (access mode unavailable).");
    });

    private unsafe void SetAccessMode(int mode) => Exclusive(() =>
    {
        nint err = 0;
        Native.Check(relate_conn_set_access_mode(_handle, mode, &err), err, "set access mode");
    });

    /// <summary>The session namespace in its stored form (lowercase); the one normalization home.</summary>
    internal static string NormalizeNamespace(string @namespace) => @namespace.ToLowerInvariant();

    /// <summary>
    /// Begins an explicit transaction. Statements run on this connection (or through the returned
    /// transaction) belong to it until it is committed, rolled back or disposed.
    /// </summary>
    /// <exception cref="InvalidOperationException">A transaction is already open on this connection.</exception>
    public RelateTransaction BeginTransaction() => Exclusive(BeginCore);

    /// <inheritdoc cref="BeginTransaction" />
    public Task<RelateTransaction> BeginTransactionAsync(CancellationToken cancellationToken = default) =>
        ExclusiveAsync(BeginCore, cancellationToken);

    /// <summary>Closes the connection, rolling back any open transaction.</summary>
    public void Dispose()
    {
        if (_disposed)
        {
            return;
        }

        _gate.Wait();
        try
        {
            if (_disposed)
            {
                return;
            }

            _disposed = true;
            _transaction = null;
            _cancel.Dispose();
            _handle.Dispose();
        }
        finally
        {
            _gate.Release();
            // The registry removal always runs, so a throwing teardown does not leave a disposed
            // connection registered against its database.
            Database.Forget(this);
        }
    }

    /// <inheritdoc cref="Dispose" />
    public async ValueTask DisposeAsync()
    {
        await Task.Run(Dispose).ConfigureAwait(false);
    }

    /// <inheritdoc />
    public override string ToString() => $"RelateConnection({Database.Location}, {Namespace})";

    internal QueryResult QueryTransaction(RelateTransaction transaction, string cypher, object? parameters)
    {
        return StatementPrepared(StatementKind.Query, cypher, parameters, transaction);
    }

    internal Task<QueryResult> QueryTransactionAsync(RelateTransaction transaction, string cypher, object? parameters, CancellationToken cancellationToken)
    {
        return StatementPreparedAsync(StatementKind.Query, cypher, parameters, transaction, cancellationToken);
    }

    internal Bookmark? Commit(RelateTransaction transaction) => Exclusive(() => CommitCore(transaction));

    private unsafe Bookmark? CommitCore(RelateTransaction transaction)
    {
        EnsureCurrent(transaction);
        nint bookmark = 0;
        nint err = 0;
        RelateStatus status = relate_conn_commit(_handle, &bookmark, &err);
        string? text = Native.TakeString(bookmark);
        RelateException? commitFailure = Native.Error(status, err, "commit");
        if (commitFailure is null)
        {
            _transaction = null;
            return ResultMetadataReader.ReadBookmark(text);
        }

        // The commit failed: compensate with a rollback so no half-open native transaction
        // survives, then surface both failures. The reference is held until both statuses are
        // known, so a failed rollback is reported instead of silently forgotten.
        nint rollbackErr = 0;
        RelateStatus rollbackStatus = relate_conn_rollback(_handle, &rollbackErr);
        RelateException? rollbackFailure = Native.Error(rollbackStatus, rollbackErr, "rollback after a failed commit");
        if (rollbackFailure is not null)
        {
            // Same policy as RollbackCore: the reference stays set when the rollback did not
            // complete, so Dispose or a retry can address the still-open native transaction.
            throw new RelateException(
                $"{commitFailure.Message} The compensating rollback failed as well: {rollbackFailure.Message}",
                commitFailure.Code, commitFailure.GqlStatus, commitFailure.Stage, commitFailure.IsRetryable,
                innerException: commitFailure);
        }

        _transaction = null;
        throw commitFailure;
    }

    internal Task<Bookmark?> CommitAsync(RelateTransaction transaction, CancellationToken cancellationToken) =>
        ExclusiveAsync(() => CommitCore(transaction), cancellationToken);

    internal void Rollback(RelateTransaction transaction) => Exclusive(() => RollbackCore(transaction));

    private unsafe void RollbackCore(RelateTransaction transaction)
    {
        EnsureCurrent(transaction);
        nint err = 0;
        RelateStatus status = relate_conn_rollback(_handle, &err);
        RelateException? failure = Native.Error(status, err, "rollback");
        if (failure is not null)
        {
            // The reference stays set when the rollback fails, so Dispose or a retry can still
            // address the open native transaction (mirrors CommitCore's ordering).
            throw failure;
        }

        _transaction = null;
    }

    internal Task RollbackAsync(RelateTransaction transaction, CancellationToken cancellationToken) =>
        ExclusiveAsync(() => RollbackCore(transaction), cancellationToken);

    private unsafe RelateTransaction BeginCore()
    {
        if (_transaction is not null)
        {
            throw new InvalidOperationException("A transaction is already open on this connection; commit or roll it back first.");
        }

        nint err = 0;
        Native.Check(relate_conn_begin(_handle, &err), err, "begin");
        _transaction = new RelateTransaction(this);
        return _transaction;
    }

    private QueryResult StatementPrepared(StatementKind kind, string cypher, object? parameters, RelateTransaction? transaction)
    {
        // The one statement guard: text validation first (today's exception
        // precedence), then the disposed check.
        Native.ValidateCString(cypher, nameof(cypher));
        ObjectDisposedException.ThrowIf(_disposed, this);
        // Getters and enumerators are user code: never run them under the connection gate.
        using var builder = ParameterWriter.Build(parameters);
        return Exclusive(() => StatementCore(kind, cypher, builder, transaction));
    }

    private async Task<QueryResult> StatementPreparedAsync(StatementKind kind, string cypher, object? parameters, RelateTransaction? transaction, CancellationToken cancellationToken)
    {
        // Synchronous validation, as the sync form's (the async verb still
        // throws a bad statement synchronously).
        Native.ValidateCString(cypher, nameof(cypher));
        ObjectDisposedException.ThrowIf(_disposed, this);
        using var builder = await Task.Run(() => ParameterWriter.Build(parameters), cancellationToken).ConfigureAwait(false);
        return await ExclusiveAsync(() => StatementCore(kind, cypher, builder, transaction, cancellationToken), cancellationToken).ConfigureAwait(false);
    }

    /// <summary>The ABI's two statement entry points share their exact signature; this enum
    /// selects one, and <see cref="Label"/> owns each kind's error-channel label, so
    /// the entry and its label can never be paired wrong.</summary>
    private enum StatementKind { Query, Classify }

    /// <summary>
    /// The one statement crossing (Query and Classify): the transaction check / call / status
    /// check / result read has one home, parameterized over the entry <paramref name="kind"/>
    /// (whose label it derives, so the pairing is stated once).
    /// </summary>
    private unsafe QueryResult StatementCore(StatementKind kind, string cypher, ParametersHandle builder, RelateTransaction? transaction, CancellationToken cancellationToken = default)
    {
        EnsureCurrent(transaction);
        nint err = 0;
        nint result = 0;
        RelateStatus status;
        // The watcher lives exactly as long as the native call, with the gate held (ADR-0906): a
        // cancelled token ends this statement and no other.
        using (new CancelWatcher(_cancel, cancellationToken))
        {
            status = kind == StatementKind.Query
                ? relate_query_params(_handle, cypher, builder, out result, &err)
                : relate_classify_params(_handle, cypher, builder, out result, &err);
        }

        try
        {
            Native.Check(status, err, Label(kind));
            return ResultReader.Read(result, Label(kind));
        }
        catch (RelateException failure) when (cancellationToken.IsCancellationRequested && failure.Code == CancelHandle.CancelledCode)
        {
            throw new OperationCanceledException(failure.Message, failure, cancellationToken);
        }
    }

    private static string Label(StatementKind kind) => kind == StatementKind.Query ? "query" : "classify";

    private void EnsureCurrent(RelateTransaction? transaction)
    {
        if (!ReferenceEquals(_transaction, transaction))
        {
            throw new InvalidOperationException("The connection transaction changed before this operation could run.");
        }
    }

    private void Exclusive(Action action) => Exclusive(() =>
    {
        action();
        return true;
    });

    private T Exclusive<T>(Func<T> action)
    {
        ObjectDisposedException.ThrowIf(_disposed, this);
        _gate.Wait();
        try
        {
            ObjectDisposedException.ThrowIf(_disposed, this);
            return action();
        }
        finally
        {
            _gate.Release();
        }
    }

    private Task ExclusiveAsync(Action action, CancellationToken cancellationToken) =>
        ExclusiveAsync(
            () =>
            {
                action();
                return true;
            },
            cancellationToken);

    private async Task<T> ExclusiveAsync<T>(Func<T> action, CancellationToken cancellationToken)
    {
        ObjectDisposedException.ThrowIf(_disposed, this);
        await _gate.WaitAsync(cancellationToken).ConfigureAwait(false);
        try
        {
            ObjectDisposedException.ThrowIf(_disposed, this);
            cancellationToken.ThrowIfCancellationRequested();
            return await Task.Run(action, cancellationToken).ConfigureAwait(false);
        }
        finally
        {
            _gate.Release();
        }
    }
}
