namespace Relate.Net.Tests;

public class BundleBytesTests
{
    [Fact]
    public void OpenBytes_ReadsTheBundleWithoutAHostFile()
    {
        byte[] bytes = WriteSeedBundle();
        using var view = RelateDatabase.OpenBytes(bytes);
        using var reader = view.Connect();

        Assert.True(view.IsReadOnly);
        Assert.Equal("<bundle bytes>", view.Location);
        Assert.Equal(1L, reader.Query("MATCH (n:Seed) RETURN count(n)").Scalar<long>());

        RelateException write = Assert.Throws<RelateException>(() => reader.Query("CREATE (:Nope)"));
        Assert.Contains("read-only", write.Message);
        RelateException checkpoint = Assert.Throws<RelateException>(() => view.Checkpoint());
        Assert.Contains("read-only", checkpoint.Message);
    }

    [Fact]
    public void OpenBytes_AcceptsASliceOfALargerBuffer()
    {
        byte[] bytes = WriteSeedBundle();
        byte[] larger = new byte[bytes.Length + 32];
        bytes.CopyTo(larger, 32);

        using var view = RelateDatabase.OpenBytes(larger.AsSpan(32));
        using var reader = view.Connect();

        Assert.Equal(1L, reader.Query("MATCH (n:Seed) RETURN count(n)").Scalar<long>());
    }

    [Fact]
    public void OpenBytes_MalformedBytes_AreTypedStorageErrors()
    {
        Assert.Throws<ArgumentNullException>(() => RelateDatabase.OpenBytes(null!));

        byte[][] malformed = [Array.Empty<byte>(), "not a bundle"u8.ToArray()];
        foreach (byte[] bytes in malformed)
        {
            RelateException ex = Assert.Throws<RelateException>(() => RelateDatabase.OpenBytes(bytes));
            Assert.Equal(ErrorStage.Internal, ex.Stage);
            Assert.Equal("StorageError", ex.Kind);
        }
    }

    [Theory]
    [InlineData("clone", false)]
    [InlineData("clone.rl", true)]
    public void CloneFromBytes_PublishesWritableStoresForBothDestinationForms(string name, bool isBundleFile)
    {
        byte[] bytes = WriteSeedBundle();
        using var dir = new TempDirectory();
        Directory.CreateDirectory(dir.Path);
        string dest = Path.Combine(dir.Path, name);

        RelateDatabase.CloneFromBytes(bytes, dest);

        Assert.Equal(isBundleFile, File.Exists(dest));
        Assert.Equal(!isBundleFile, Directory.Exists(dest));

        using var db = RelateDatabase.Open(dest);
        using var conn = db.Connect();
        Assert.False(db.IsReadOnly);
        Assert.Equal(1L, conn.Query("MATCH (n:Seed) RETURN count(n)").Scalar<long>());
        conn.Query("CREATE (:Grown)");
        Assert.Equal(1L, conn.Query("MATCH (n:Grown) RETURN count(n)").Scalar<long>());
    }

    [Fact]
    public void CloneFromBytes_Refusals_LeaveNoDestinationBehind()
    {
        byte[] bytes = WriteSeedBundle();
        using var dir = new TempDirectory();
        Directory.CreateDirectory(dir.Path);
        string fresh = Path.Combine(dir.Path, "fresh");
        string taken = Path.Combine(dir.Path, "taken");
        File.WriteAllText(taken, "taken");

        RelateException malformed = Assert.Throws<RelateException>(
            () => RelateDatabase.CloneFromBytes("not a bundle"u8.ToArray(), fresh));
        Assert.Contains("bundle", malformed.Message);

        RelateException existing = Assert.Throws<RelateException>(() => RelateDatabase.CloneFromBytes(bytes, taken));
        Assert.Contains("already exists", existing.Message);

        RelateException memory = Assert.Throws<RelateException>(() => RelateDatabase.CloneFromBytes(bytes, ":memory:"));
        Assert.Contains("clone destination must be", memory.Message);

        Assert.False(File.Exists(fresh));
        Assert.False(Directory.Exists(fresh));
        Assert.Equal("taken", File.ReadAllText(taken));
    }

    [Fact]
    public async Task OpenBytes_And_CloneFromBytes_ValidateArguments()
    {
        byte[] bytes = WriteSeedBundle();

        Assert.Throws<ArgumentNullException>(() => RelateDatabase.CloneFromBytes(null!, "dest.rl"));
        Assert.Throws<ArgumentNullException>(() => RelateDatabase.CloneFromBytes(bytes, null!));
        Assert.Throws<ArgumentException>(() => RelateDatabase.CloneFromBytes(bytes, ""));
        Assert.Throws<ArgumentException>(() => RelateDatabase.CloneFromBytes(bytes, "a\0b"));
        await Assert.ThrowsAsync<ArgumentNullException>(() => RelateDatabase.OpenBytesAsync(null!));
        await Assert.ThrowsAsync<ArgumentNullException>(() => RelateDatabase.CloneFromBytesAsync(null!, "dest.rl"));
    }

    [Fact]
    public async Task OpenBytesAsync_And_CloneFromBytesAsync_Work()
    {
        byte[] bytes = WriteSeedBundle();

        await using var view = await RelateDatabase.OpenBytesAsync(bytes);
        await using var reader = view.Connect();
        Assert.True(view.IsReadOnly);
        Assert.Equal(1L, (await reader.QueryAsync("MATCH (n:Seed) RETURN count(n)")).Scalar<long>());

        using var dir = new TempDirectory();
        Directory.CreateDirectory(dir.Path);
        string dest = Path.Combine(dir.Path, "async-clone.rl");
        await RelateDatabase.CloneFromBytesAsync(bytes, dest);
        Assert.True(File.Exists(dest));

        using var db = RelateDatabase.Open(dest);
        using var conn = db.Connect();
        Assert.Equal(1L, conn.Query("MATCH (n:Seed) RETURN count(n)").Scalar<long>());
    }

    /// <summary>
    /// Bytes of a .rl bundle holding one :Seed node with its commit still in the WAL — closing
    /// never checkpoints — so a bytes open answers the node only by replaying the tail.
    /// </summary>
    private static byte[] WriteSeedBundle()
    {
        using var dir = new TempDirectory();
        Directory.CreateDirectory(dir.Path);
        string path = Path.Combine(dir.Path, "seeded.rl");
        using (var db = RelateDatabase.Open(path))
        using (var conn = db.Connect())
        {
            conn.Query("CREATE (:Seed {name: 'ada'})");
        }

        return File.ReadAllBytes(path);
    }
}
