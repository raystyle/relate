namespace Relate.Net.Tests;

/// <summary>Statement classification without execution (ADR-0773): the three invariants
/// every client surface pins, over <see cref="RelateConnection.Classify"/> / <see cref="RelateConnection.ClassifyAsync"/>.</summary>
public class ClassifyTests
{
    [Fact]
    public void Classify_AnswersTheTypeAsSentAndExecutesNothing()
    {
        // ADR-0773's first invariant: a PROFILE-wrapped write classifies
        // `w` and leaves the graph untouched — the bare write too.
        using var t = new TestDb();
        foreach (var src in new[] { "CREATE (n:Person)", "PROFILE CREATE (n:Person)" })
        {
            var classified = t.Connection.Classify(src);
            Assert.Equal(QueryType.Write, classified.QueryType);
            Assert.True(classified.WriteRouted);
            Assert.NotNull(classified.PlanJson);
            Assert.Empty(classified);
        }
        Assert.Equal(0L, t.Connection.Query("MATCH (n:Person) RETURN count(n) AS c").Scalar<long>());
        // ADR-0937: dead writes and read-only LOAD CSV report QueryType.Read
        // with WriteRouted == true; pure reads keep WriteRouted == false.
        foreach (var src in new[] { "MATCH (n) WHERE false CREATE (:Zed)", "LOAD CSV FROM 'file:///x.csv' AS r RETURN r" })
        {
            var classified = t.Connection.Classify(src);
            Assert.Equal(QueryType.Read, classified.QueryType);
            Assert.True(classified.WriteRouted);
        }
        var pureRead = t.Connection.Classify("MATCH (n) RETURN n");
        Assert.Equal(QueryType.Read, pureRead.QueryType);
        Assert.False(pureRead.WriteRouted);
    }

    [Fact]
    public async Task ClassifyAsync_AnswersTheSameClassification()
    {
        using var t = new TestDb();
        var classified = await t.Connection.ClassifyAsync("MATCH (a:Person), (b:City) RETURN a, b");
        Assert.Equal(QueryType.Read, classified.QueryType);
        Assert.Contains(classified.Notifications, n => n.Code == "Neo.ClientNotification.Statement.CartesianProduct");
    }

    [Fact]
    public void Classify_SyntaxErrorEchoesTheStatementAsSent()
    {
        // ADR-0773's second invariant: the caller's own echo,
        // byte-identical to the plain run's report, no injected prefix.
        using var t = new TestDb();
        var classified = Assert.Throws<RelateException>(() => t.Connection.Classify("MATCH (n RETURN n"));
        var ran = Assert.Throws<RelateException>(() => t.Connection.Query("MATCH (n RETURN n"));
        Assert.Equal(ran.Message, classified.Message);
        Assert.DoesNotContain("EXPLAIN", classified.Message);
    }

    [Fact]
    public void Classify_BindsParameters()
    {
        // ADR-0773's third invariant: parameters bound, so the
        // classification's plan is exactly the run's.
        using var t = new TestDb();
        var parameters = new Dictionary<string, object?> { ["name"] = "Ada" };
        var classified = t.Connection.Classify("MATCH (n:Person {name: $name}) RETURN n", parameters);
        Assert.Equal(QueryType.Read, classified.QueryType);
        var ran = t.Connection.Query("EXPLAIN MATCH (n:Person {name: $name}) RETURN n", parameters);
        // NotNull first: a missing plan must fail as a missing plan, never
        // as an Equal(null, null) pass.
        Assert.NotNull(classified.PlanJson);
        Assert.Equal(ran.PlanJson, classified.PlanJson);
    }
}
