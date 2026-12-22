using System.Collections.Concurrent;
using Relate.Net.Interop;
using static Relate.Net.Interop.NativeMethods;

namespace Relate.Net;

/// <summary>
/// An open relate database: an in-memory store (<see cref="InMemory"/>), a native store directory,
/// a <c>file://</c> URI, or a read-only view opened from a <c>.rl</c> bundle's bytes
/// (<see cref="OpenBytes(ReadOnlySpan{byte})"/>). The database is thread-safe; open
/// <see cref="RelateConnection"/>s from it to run Cypher. Disposing the database disposes every
/// connection opened from it.
/// </summary>
/// <example>
/// <code>
/// using var db = RelateDatabase.OpenInMemory();
/// using var conn = db.Connect();
/// var result = conn.Query("RETURN $a + $b AS sum", new { a = 1, b = 2 });
/// long sum = result.Scalar&lt;long&gt;();
/// </code>
/// </example>
public sealed class RelateDatabase : IDisposable, IAsyncDisposable
{
    /// <summary>The location string that opens a fresh in-memory database.</summary>
    public const string InMemory = ":memory:";

    /// <summary>The default session namespace.</summary>
    public const string DefaultNamespace = "neo4j";

    /// <summary>The <see cref="Location"/> a bundle-bytes open reports; the view has no host file to name.</summary>
    internal const string BundleBytesLocation = "<bundle bytes>";

    private readonly DatabaseHandle _handle;
    private readonly ConcurrentDictionary<RelateConnection, byte> _connections = new();
    private int _disposed;
    private readonly object _lifecycle = new();

    private RelateDatabase(DatabaseHandle handle, string location, bool isReadOnly)
    {
        _handle = handle;
        Location = location;
        IsReadOnly = isReadOnly;
    }

    /// <summary>The C ABI version of the loaded relate native library.</summary>
    /// <exception cref="DllNotFoundException">The native library could not be loaded.</exception>
    public static int NativeAbiVersion => Native.AbiVersion;

    /// <summary>The location the database was opened from — <c>&lt;bundle bytes&gt;</c> for a bundle-bytes open, which has no host file.</summary>
    public string Location { get; }

    /// <summary><see langword="true"/> when opened with <see cref="OpenReadOnly"/> or <see cref="OpenBytes(ReadOnlySpan{byte})"/>.</summary>
    public bool IsReadOnly { get; }

    /// <summary><see langword="true"/> once the database has been disposed.</summary>
    public bool IsDisposed => Volatile.Read(ref _disposed) != 0;

    /// <summary>
    /// Opens (creating if needed) a database at <paramref name="location"/>: <see cref="InMemory"/>,
    /// a native store directory, or a <c>file://…</c> / <c>*.cl</c> URI.
    /// </summary>
    /// <exception cref="RelateException">The database could not be opened.</exception>
    public static RelateDatabase Open(string location) => OpenCore(location, isReadOnly: false);

    /// <summary>Opens a fresh, empty in-memory database.</summary>
    public static RelateDatabase OpenInMemory() => Open(InMemory);

    /// <summary>
    /// Opens an existing database without writing, checkpointing or creating a missing store.
    /// Reads succeed; writes and <see cref="Checkpoint"/> fail with a <see cref="RelateException"/>.
    /// </summary>
    /// <exception cref="RelateException">The database could not be opened (e.g. it does not exist).</exception>
    public static RelateDatabase OpenReadOnly(string location) => OpenCore(location, isReadOnly: true);

    /// <summary>
    /// Opens the store a <c>.rl</c> bundle's bytes carry (ADR-0835) as a read-only view — no host
    /// file, no lock, no filesystem touch on the source side. The snapshot loads and any in-bundle
    /// WAL past the checkpoint replays; the bytes are read only while the load runs. Reads succeed;
    /// writes and <see cref="Checkpoint"/> fail exactly like <see cref="OpenReadOnly"/>. A writable
    /// store from the same bytes is <see cref="CloneFromBytes(ReadOnlySpan{byte}, string)"/>.
    /// </summary>
    /// <exception cref="RelateException">The bytes are not a valid <c>.rl</c> bundle — a typed
    /// storage error, never an empty database.</exception>
    public static RelateDatabase OpenBytes(ReadOnlySpan<byte> bundleBytes) => OpenBytesCore(bundleBytes);

    /// <summary>Array form of <see cref="OpenBytes(ReadOnlySpan{byte})"/>.</summary>
    /// <exception cref="ArgumentNullException"><paramref name="bundleBytes"/> is <see langword="null"/>.</exception>
    public static RelateDatabase OpenBytes(byte[] bundleBytes)
    {
        ArgumentNullException.ThrowIfNull(bundleBytes);
        return OpenBytesCore(bundleBytes);
    }

    /// <summary>The one location open path: validate, load, call the read-only or read-write native entry point.</summary>
    private static unsafe RelateDatabase OpenCore(string location, bool isReadOnly)
    {
        ValidateStorePath(location, nameof(location));
        Native.EnsureLoaded();
        nint err = 0;
        RelateStatus status;
        DatabaseHandle handle;
        if (isReadOnly)
        {
            status = relate_database_open_read_only(location, out handle, &err);
        }
        else
        {
            status = relate_database_open(location, out handle, &err);
        }

        return Opened(status, handle, err, location, isReadOnly);
    }

    private static unsafe RelateDatabase OpenBytesCore(ReadOnlySpan<byte> bundleBytes)
    {
        Native.EnsureLoaded();
        nint err = 0;
        DatabaseHandle handle;
        RelateStatus status;
        fixed (byte* p = bundleBytes)
        {
            status = relate_database_open_bytes(bundleBytes.Length == 0 ? null : p, (nuint)bundleBytes.Length, out handle, &err);
        }

        return Opened(status, handle, err, BundleBytesLocation, isReadOnly: true);
    }

    private static unsafe void CloneFromBytesCore(ReadOnlySpan<byte> bundleBytes, string destination)
    {
        ValidateStorePath(destination, nameof(destination));
        Native.EnsureLoaded();
        nint err = 0;
        RelateStatus status;
        fixed (byte* p = bundleBytes)
        {
            status = relate_database_clone_from_bytes(bundleBytes.Length == 0 ? null : p, (nuint)bundleBytes.Length, destination, &err);
        }

        Native.Check(status, err, "clone from bundle bytes");
    }

    /// <summary>The one store-path argument validation: null, empty and embedded-NUL refusal.</summary>
    private static void ValidateStorePath(string path, string paramName)
    {
        ArgumentException.ThrowIfNullOrEmpty(path, paramName);
        Native.ValidateCString(path, paramName);
    }

    /// <summary>Opens a database on a thread-pool thread; see <see cref="Open"/>.</summary>
    public static Task<RelateDatabase> OpenAsync(string location, CancellationToken cancellationToken = default)
    {
        ValidateStorePath(location, nameof(location));
        return Task.Run(() => Open(location), cancellationToken);
    }

    /// <summary>Opens a bundle-bytes database on a thread-pool thread; see <see cref="OpenBytes(ReadOnlySpan{byte})"/>.</summary>
    public static Task<RelateDatabase> OpenBytesAsync(ReadOnlyMemory<byte> bundleBytes, CancellationToken cancellationToken = default)
        => Task.Run(() => OpenBytes(bundleBytes.Span), cancellationToken);

    /// <summary>Array form of <see cref="OpenBytesAsync(ReadOnlyMemory{byte}, CancellationToken)"/>.</summary>
    /// <exception cref="ArgumentNullException"><paramref name="bundleBytes"/> is <see langword="null"/>.</exception>
    public static Task<RelateDatabase> OpenBytesAsync(byte[] bundleBytes, CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(bundleBytes);
        return OpenBytesAsync((ReadOnlyMemory<byte>)bundleBytes, cancellationToken);
    }

    /// <summary>
    /// Publishes the store a <c>.rl</c> bundle's bytes carry (ADR-0835) into a new writable store
    /// at <paramref name="destination"/> — the same bytes <see cref="OpenBytes(ReadOnlySpan{byte})"/>
    /// reads, cloned by the engine. The destination's suffix picks the format (<c>.rl</c> or legacy
    /// <c>.cl</c> bundle, anything else a native directory); it must not already exist, and a failure
    /// after it is created removes it. The bytes are validated first: a refused source never leaves
    /// a destination behind. Nothing is opened — call <see cref="Open(string)"/> on the destination
    /// for the writable store.
    /// </summary>
    /// <exception cref="RelateException">The bytes are not a valid <c>.rl</c> bundle, or the destination exists.</exception>
    public static void CloneFromBytes(ReadOnlySpan<byte> bundleBytes, string destination) => CloneFromBytesCore(bundleBytes, destination);

    /// <summary>Array form of <see cref="CloneFromBytes(ReadOnlySpan{byte}, string)"/>.</summary>
    /// <exception cref="ArgumentNullException"><paramref name="bundleBytes"/> is <see langword="null"/>.</exception>
    public static void CloneFromBytes(byte[] bundleBytes, string destination)
    {
        ArgumentNullException.ThrowIfNull(bundleBytes);
        CloneFromBytesCore(bundleBytes, destination);
    }

    /// <summary>Clones bundle bytes on a thread-pool thread; see <see cref="CloneFromBytes(ReadOnlySpan{byte}, string)"/>.</summary>
    public static Task CloneFromBytesAsync(ReadOnlyMemory<byte> bundleBytes, string destination, CancellationToken cancellationToken = default)
    {
        ValidateStorePath(destination, nameof(destination));
        return Task.Run(() => CloneFromBytes(bundleBytes.Span, destination), cancellationToken);
    }

    /// <summary>Array form of <see cref="CloneFromBytesAsync(ReadOnlyMemory{byte}, string, CancellationToken)"/>.</summary>
    /// <exception cref="ArgumentNullException"><paramref name="bundleBytes"/> is <see langword="null"/>.</exception>
    public static Task CloneFromBytesAsync(byte[] bundleBytes, string destination, CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(bundleBytes);
        return CloneFromBytesAsync((ReadOnlyMemory<byte>)bundleBytes, destination, cancellationToken);
    }

    /// <summary>
    /// Opens a connection. <paramref name="namespace"/> is the session namespace for statements
    /// without a <c>USE</c> clause: <c>neo4j</c> (default) or <c>system</c>, matched
    /// case-insensitively.
    /// </summary>
    /// <exception cref="RelateException">The namespace does not exist.</exception>
    /// <exception cref="ObjectDisposedException">The database has been disposed.</exception>
    public unsafe RelateConnection Connect(string? @namespace = null)
    {
        // One resolution decides both the engine's session namespace and the reported one.
        string resolved = @namespace ?? DefaultNamespace;
        Native.ValidateCString(resolved, nameof(@namespace));

        lock (_lifecycle)
        {
            ThrowIfDisposed();
            nint err = 0;
            RelateStatus status = relate_connect_namespace(_handle, resolved, out ConnectionHandle handle, &err);
            CancelHandle? cancel = null;
            try
            {
                Native.Check(status, err, "connect");
                handle.AttachTo(_handle);
                cancel = CancelHandle.Acquire(handle);
                var connection = new RelateConnection(this, handle, cancel, RelateConnection.NormalizeNamespace(resolved));
                _connections.TryAdd(connection, 0);
                return connection;
            }
            catch
            {
                cancel?.Dispose();
                handle.Dispose();
                throw;
            }
        }
    }

    /// <summary>Flushes the database to its store (a no-op for in-memory databases).</summary>
    /// <exception cref="RelateException">The checkpoint failed, e.g. because the database is read-only.</exception>
    public unsafe void Checkpoint()
    {
        ThrowIfDisposed();
        nint err = 0;
        RelateStatus status = relate_checkpoint(_handle, &err);
        Native.Check(status, err, "checkpoint");
    }

    /// <summary>Runs <see cref="Checkpoint"/> on a thread-pool thread.</summary>
    public Task CheckpointAsync(CancellationToken cancellationToken = default) => Task.Run(Checkpoint, cancellationToken);

    /// <summary>Disposes every open connection, then closes the database.</summary>
    public void Dispose()
    {
        lock (_lifecycle)
        {
            if (Interlocked.Exchange(ref _disposed, 1) != 0)
            {
                return;
            }
        }

        // The flag is already published: the teardown must complete (close the database handle)
        // even when a connection release throws, so a failure never leaves a half-open database.
        try
        {
            foreach (RelateConnection connection in _connections.Keys)
            {
                connection.Dispose();
            }
        }
        finally
        {
            _handle.Dispose();
        }
    }

    /// <inheritdoc cref="Dispose" />
    public async ValueTask DisposeAsync() => await Task.Run(Dispose).ConfigureAwait(false);

    /// <inheritdoc />
    public override string ToString() => $"RelateDatabase({Location}{(IsReadOnly ? ", read-only" : string.Empty)})";

    internal void Forget(RelateConnection connection) => _connections.TryRemove(connection, out _);

    private static RelateDatabase Opened(RelateStatus status, DatabaseHandle handle, nint err, string location, bool isReadOnly)
    {
        if (status != RelateStatus.Ok)
        {
            handle.Dispose();
        }

        Native.Check(status, err, "open");
        return new RelateDatabase(handle, location, isReadOnly);
    }

    private void ThrowIfDisposed() => ObjectDisposedException.ThrowIf(IsDisposed, this);
}
