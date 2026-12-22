namespace Relate.Net.Tests;

/// <summary>Boundary validation (embedded NUL, paths, keys) and value round-trips through the engine.</summary>
public class IntegrationTests
{
    public static TheoryData<string> StatementsRejectedBeforeExecution => new()
    {
        "CREATE (:Truncated)\0 invalid",
        "CREATE (:Truncated)\udcff invalid",
    };

    [Theory]
    [MemberData(nameof(StatementsRejectedBeforeExecution))]
    public void Query_RejectsInvalidTextInsteadOfExecutingPrefix(string cypher)
    {
        using var t = new TestDb();
        Assert.Throws<ArgumentException>(() => t.Connection.Query(cypher));
        Assert.Equal(0L, t.Connection.Query("MATCH (n:Truncated) RETURN count(n)").Scalar<long>());
    }

    [Fact]
    public void DatabasePath_RejectsEmbeddedNul()
    {
        Assert.Throws<ArgumentException>(() => RelateDatabase.Open(":memory:\0ignored"));
        Assert.Throws<ArgumentException>(() => RelateDatabase.OpenReadOnly(":memory:\0ignored"));
    }

    [Fact]
    public void Namespace_RejectsEmbeddedNul()
    {
        using var t = new TestDb();
        Assert.Throws<ArgumentException>(() => t.Database.Connect("neo4j\0ignored"));
        Assert.Throws<ArgumentException>(() => t.Connection.ChangeNamespace("system\0ignored"));
        Assert.Equal("neo4j", t.Connection.Namespace);
    }

    [Fact]
    public void ParameterKey_RejectsEmbeddedNul()
    {
        using var t = new TestDb();
        Assert.Throws<ArgumentException>(() => t.Connection.Query("RETURN $v", new Dictionary<string, object?> { ["v\0ignored"] = 42 }));
        Assert.Throws<ArgumentException>(() => t.RoundTrip(new Dictionary<string, object?> { ["v\0ignored"] = 42 }));
    }

    [Fact]
    public void WriteWithLoneSurrogateParameter_IsRejectedWithoutMutatingTheDatabase()
    {
        using var t = new TestDb();
        var ex = Assert.Throws<ArgumentException>(() => t.Connection.Query("CREATE (:X {v: $v})", new { v = "a\udcffb" }));
        Assert.Equal("v", ex.ParamName);
        Assert.Equal(0L, t.Connection.Query("MATCH (n:X) RETURN count(n)").Scalar<long>());
    }

    [Fact]
    public void QueryText_WithValidSurrogatePair_RunsUnreplaced()
    {
        using var t = new TestDb();
        Assert.Equal("a\ud83d\ude00b", t.Connection.Query("RETURN 'a\ud83d\ude00b' AS v").Scalar<string>());
    }

    [Fact]
    public void StringValues_PreserveNulAndUnicode()
    {
        using var t = new TestDb();
        Assert.Equal("Grüße\0世界", t.RoundTrip("Grüße\0世界"));
        Assert.Equal(string.Empty, t.RoundTrip(string.Empty));
    }
}
