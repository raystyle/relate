using System.Text.Json;
using Relate.Net.Interop;

namespace Relate.Net;

/// <summary>The engine stage at which a relate operation failed.</summary>
public enum ErrorStage
{
    /// <summary>The stage was not reported.</summary>
    Unknown = 0,

    /// <summary>The statement failed to parse, bind or plan (for example a syntax error).</summary>
    Compile = 1,

    /// <summary>The statement failed while executing (for example a division by zero).</summary>
    Runtime = 2,

    /// <summary>
    /// The failure happened outside the query engine: an invalid argument or handle, an IO or
    /// storage failure, or an internal engine error.
    /// </summary>
    Internal = 3,
}

/// <summary>
/// Where the engine located a failure in the statement text (ADR-0824): the 1-based
/// <paramref name="Line"/>, the 1-based character <paramref name="Column"/> and the byte
/// <paramref name="Offset"/> of the offending text's start, statement-relative.
/// </summary>
public readonly record struct ErrorPosition(long Line, long Column, long Offset);

/// <summary>
/// The exception thrown when relate reports a failure. It carries the Neo4j-compatible status
/// <see cref="Code"/>, the ISO GQL <see cref="GqlStatus"/>, the failing <see cref="Stage"/>, the
/// machine-readable binding <see cref="Kind"/> and whether the operation
/// <see cref="IsRetryable">may be retried</see>. The <see cref="Exception.Message"/> is the
/// engine's own text for every engine error — including the internal stage's storage, locked and
/// IO messages, which name the store the caller itself supplied.
/// </summary>
public class RelateException : Exception
{
    /// <summary>Creates an exception with a default message.</summary>
    public RelateException()
        : this("A relate operation failed.")
    {
    }

    /// <summary>Creates an exception with the given message.</summary>
    public RelateException(string message)
        : this(message, innerException: null)
    {
    }

    /// <summary>Creates an exception with the given message and inner exception — a client-side failure the engine never classified.</summary>
    public RelateException(string message, Exception? innerException)
        : this(message, code: string.Empty, gqlStatus: string.Empty, ErrorStage.Unknown,
            isRetryable: false, kind: string.Empty, innerException)
    {
    }

    /// <summary>
    /// Creates an exception with full relate error details. Every parameter past the message is
    /// optional with the "not classified" default, so the one signature serves every call shape
    /// the client uses — no ladder of delegating constructors re-spelling the defaults.
    /// </summary>
    public RelateException(
        string message,
        string code = "",
        string gqlStatus = "",
        ErrorStage stage = ErrorStage.Unknown,
        bool isRetryable = false,
        string kind = "",
        Exception? innerException = null,
        ErrorPosition? position = null)
        : base(message, innerException)
    {
        Code = code;
        GqlStatus = gqlStatus;
        Stage = stage;
        IsRetryable = isRetryable;
        Kind = kind;
        Position = position;
    }

    /// <summary>The Neo4j-compatible status code, e.g. <c>Neo.ClientError.Statement.SyntaxError</c>.</summary>
    public string Code { get; }

    /// <summary>The ISO GQL status code, e.g. <c>42001</c>.</summary>
    public string GqlStatus { get; }

    /// <summary>The engine stage at which the failure happened.</summary>
    public ErrorStage Stage { get; }

    /// <summary><see langword="true"/> when retrying the same operation may succeed (for example a transient conflict).</summary>
    public bool IsRetryable { get; }

    /// <summary>
    /// The machine-readable binding kind (ADR-0745), e.g. <c>StorageError</c>, <c>SyntaxError</c>,
    /// <c>WriteConflict</c>: the failure class to branch on without parsing the message. Empty on
    /// a non-ABI failure.
    /// </summary>
    public string Kind { get; }

    /// <summary>
    /// Where the engine located the failure in the statement (ADR-0824), read instead of parsing
    /// the message; <see langword="null"/> for an error with no source position and on a non-ABI
    /// failure.
    /// </summary>
    public ErrorPosition? Position { get; }

    /// <inheritdoc />
    public override string ToString() =>
        string.IsNullOrEmpty(Code) ? base.ToString() : $"{GetType().FullName} [{Code} / {GqlStatus}]: {base.ToString()}";

    /// <summary>
    /// Decodes the engine's error document. Every field is required (the C ABI guarantees the
    /// shape on every error result); a missing field or malformed document is contract drift and
    /// fails loudly naming the field, the way the Go client's error decode does.
    /// </summary>
    /// <exception cref="FormatException">The document is absent, malformed, or lacks a required field.</exception>
    internal static RelateException FromErrorJson(string? json, string operation)
    {
        if (string.IsNullOrWhiteSpace(json))
        {
            throw new FormatException($"The relate operation '{operation}' failed without an error document.");
        }

        JsonElement root = JsonValues.ParseDocument(json, Document(operation));

        return new RelateException(
            JsonValues.RequiredString(root, "message", Document(operation)),
            JsonValues.RequiredString(root, "code", Document(operation)),
            JsonValues.RequiredString(root, "gql_status", Document(operation)),
            ReadStage(root, operation),
            JsonValues.RequiredBoolean(root, "retryable", Document(operation)),
            JsonValues.RequiredString(root, "kind", Document(operation)),
            innerException: null,
            position: ReadPosition(root, operation));
    }

    /// <summary>
    /// Reads the optional <c>line</c>/<c>column</c>/<c>offset</c> keys (ADR-0824): all absent is no
    /// position, all three integers is one, and a partial or mistyped set is contract drift — never
    /// a zero standing in for a missing key.
    /// </summary>
    private static ErrorPosition? ReadPosition(JsonElement root, string operation)
    {
        string[] keys = ["line", "column", "offset"];
        long[] values = new long[keys.Length];
        int present = 0;
        for (int i = 0; i < keys.Length; i++)
        {
            if (!root.TryGetProperty(keys[i], out JsonElement value) || value.ValueKind == JsonValueKind.Null)
            {
                continue;
            }

            if (value.ValueKind != JsonValueKind.Number || !value.TryGetInt64(out values[i]))
            {
                throw new FormatException($"The {Document(operation)} has a non-integer '{keys[i]}'.");
            }

            present++;
        }

        return present switch
        {
            0 => null,
            3 => new ErrorPosition(values[0], values[1], values[2]),
            _ => throw new FormatException(
                $"The {Document(operation)} has a partial position; line, column and offset come together."),
        };
    }

    /// <summary>
    /// Reads and validates the error document's <c>stage</c> wire name — the closed
    /// three-name vocabulary, with an unknown name refused by name, the same refusal the
    /// Go, Java, JS and Swift decodes make.
    /// </summary>
    private static ErrorStage ReadStage(JsonElement root, string operation)
    {
        return JsonValues.RequiredString(root, "stage", Document(operation)) switch
        {
            "compile" => ErrorStage.Compile,
            "runtime" => ErrorStage.Runtime,
            "internal" => ErrorStage.Internal,
            string other => throw new FormatException(
                $"The {Document(operation)} has an unknown stage '{other}'."),
        };
    }

    private static string Document(string operation) => $"error document from '{operation}'";
}
