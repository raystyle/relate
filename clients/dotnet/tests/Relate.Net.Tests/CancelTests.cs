namespace Relate.Net.Tests;

public class CancelTests
{
    private const string Runaway = "UNWIND range(1, 10000000000) AS i RETURN count(i) AS c";

    private static async Task<Exception?> RunCancelledAsync(RelateConnection connection, Action<RelateConnection> canceller)
    {
        using var done = new CancellationTokenSource();
        Task statement = Task.Run(() => connection.Query(Runaway));
        Task repeater = Task.Run(async () =>
        {
            while (!done.IsCancellationRequested)
            {
                canceller(connection);
                await Task.Delay(10);
            }
        });

        Exception? failure = null;
        try
        {
            await statement.WaitAsync(TimeSpan.FromSeconds(30));
        }
        catch (Exception e)
        {
            failure = e;
        }

        await done.CancelAsync();
        await repeater;
        return failure;
    }

    [Fact]
    public async Task Cancel_EndsARunningStatement_AndTheConnectionStaysUsable()
    {
        using var t = new TestDb();

        Exception? failure = await RunCancelledAsync(t.Connection, c => c.Cancel());

        var error = Assert.IsType<RelateException>(failure);
        Assert.Equal("Neo.ClientError.Transaction.TransactionTimedOut", error.Code);
        Assert.Contains("query cancelled", error.Message);
        Assert.Equal(1L, t.Connection.Query("RETURN 1 AS n").Scalar<long>());
    }

    [Fact]
    public void Cancel_BetweenStatements_IsDropped()
    {
        using var t = new TestDb();

        t.Connection.Cancel();

        Assert.Equal(2L, t.Connection.Query("RETURN 2 AS n").Scalar<long>());
    }

    [Fact]
    public async Task QueryAsync_CancellationToken_EndsARunningStatement()
    {
        using var t = new TestDb();

        // A token that ends before the native call starts is a plain cancellation with no engine
        // error (the statement never ran): correct, but not what this test is about. A slow runner
        // (cold thread pool, first native load) can burn a short delay before the call begins, so
        // an attempt that ended unstarted retries with a longer delay. Every attempt is bounded.
        OperationCanceledException? failure = null;
        for (var delay = TimeSpan.FromMilliseconds(100); delay <= TimeSpan.FromSeconds(7); delay *= 4)
        {
            using var cts = new CancellationTokenSource(delay);
            failure = await Assert.ThrowsAnyAsync<OperationCanceledException>(
                () => t.Connection.QueryAsync(Runaway, cancellationToken: cts.Token).WaitAsync(TimeSpan.FromSeconds(30)));
            if (failure.InnerException is not null)
            {
                break;
            }
        }

        var inner = Assert.IsType<RelateException>(failure!.InnerException);
        Assert.Equal("Neo.ClientError.Transaction.TransactionTimedOut", inner.Code);
        Assert.Equal(3L, t.Connection.Query("RETURN 3 AS n").Scalar<long>());
    }

    [Fact]
    public async Task QueryAsync_ACancelledQueuedCall_DoesNotCancelTheRunningStatement()
    {
        using var t = new TestDb();
        Task<QueryResult> first = Task.Run(() => t.Connection.Query("UNWIND range(1, 2000000) AS x RETURN count(x) AS n"));
        await Task.Delay(20);
        using var cts = new CancellationTokenSource(TimeSpan.FromMilliseconds(30));

        await Assert.ThrowsAnyAsync<OperationCanceledException>(
            () => t.Connection.QueryAsync("RETURN 1 AS one", cancellationToken: cts.Token));

        Assert.Equal(2000000L, (await first.WaitAsync(TimeSpan.FromSeconds(30))).Scalar<long>());
    }

    [Fact]
    public void Cancel_AfterDispose_IsANoOp()
    {
        using var t = new TestDb();
        t.Connection.Dispose();

        t.Connection.Cancel();
        t.Connection.Cancel();
    }
}
