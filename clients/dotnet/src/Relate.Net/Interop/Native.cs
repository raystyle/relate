using System.Text;

namespace Relate.Net.Interop;

/// <summary>Helpers shared by the interop layer: library checks, strings and error handling.</summary>
internal static unsafe class Native
{
    /// <summary>The C ABI major version this wrapper is written against.</summary>
    internal const int SupportedAbiVersion = 2;

    private static readonly Lazy<int> s_abiVersion = new(LoadAndCheck, LazyThreadSafetyMode.ExecutionAndPublication);

    internal static int AbiVersion => s_abiVersion.Value;

    /// <summary>Verifies once per process that the native library loads and speaks ABI v2.</summary>
    internal static void EnsureLoaded() => _ = s_abiVersion.Value;

    private static int LoadAndCheck()
    {
        int version;
        try
        {
            version = NativeMethods.relate_abi_version();
        }
        catch (DllNotFoundException ex)
        {
            throw new DllNotFoundException(
                $"The relate native library '{NativeMethods.LibraryName}' could not be loaded. " +
                "Build it from the matching Relate checkout and place it next to Relate.Net.dll, or supply the matching runtimes/<rid>/native asset.", ex);
        }

        if (version != SupportedAbiVersion)
        {
            throw new NotSupportedException(
                $"The loaded relate native library implements C ABI version {version}, but Relate.Net requires version {SupportedAbiVersion}.");
        }

        return version;
    }

    /// <summary>The one UTF-8 every outbound string crosses through: no BOM, and unencodable
    /// input (a lone surrogate) throws instead of silently becoming U+FFFD.</summary>
    internal static readonly UTF8Encoding StrictUtf8 = new(encoderShouldEmitUTF8Identifier: false, throwOnInvalidBytes: true);

    /// <summary>Rejects truncation and silent U+FFFD replacement at the C string boundary; string values use byte lengths.</summary>
    internal static void ValidateCString(string value, string parameterName)
    {
        ArgumentNullException.ThrowIfNull(value, parameterName);
        if (value.Contains('\0'))
        {
            throw new ArgumentException("Embedded NUL is not allowed in a C-string argument.", parameterName);
        }
        _ = StrictByteCount(value, parameterName);
    }

    /// <summary>The one lone-surrogate rejection for every outbound string — C-string or byte-length —
    /// naming the offending argument instead of silently sending U+FFFD; returns the exact UTF-8 byte count.</summary>
    internal static int StrictByteCount(string value, string parameterName)
    {
        try
        {
            return StrictUtf8.GetByteCount(value);
        }
        catch (EncoderFallbackException ex)
        {
            throw new ArgumentException(
                "A lone UTF-16 surrogate cannot be encoded as UTF-8; the argument was rejected instead of being replaced with U+FFFD.",
                parameterName, ex);
        }
    }

    internal static string RequiredString(nint value) => PtrToString(value)
        ?? throw new RelateException("The native library returned a missing required string.");

    internal static int Count(long count) => count is >= 0 and <= int.MaxValue
        ? (int)count
        : throw new RelateException("The native library returned an invalid collection length.");

    /// <summary>The one length refusal for a pointer-and-length crossing: a length past <see cref="int.MaxValue"/> is a native contract violation.</summary>
    internal static int Count(nuint len) => len <= int.MaxValue
        ? (int)len
        : throw new RelateException("The native library returned an invalid collection length.");

    /// <summary>Reads a NUL-terminated UTF-8 string owned by relate (do not free); invalid bytes are a native contract violation and fail loudly.</summary>
    internal static string? PtrToString(nint p) => p == 0 ? null : DecodeNulTerminated(p);

    /// <summary>Reads a UTF-8 string of a known byte length owned by relate (do not free); invalid bytes are a native contract violation and fail loudly.</summary>
    internal static string PtrToString(nint p, nuint len)
    {
        if (len == 0) return string.Empty;
        if (p == 0) throw new RelateException("The native library returned a missing string buffer.");
        int count = Count(len);
        try
        {
            return StrictUtf8.GetString((byte*)p, count);
        }
        catch (DecoderFallbackException ex)
        {
            throw new RelateException("The native library returned an invalid UTF-8 string.", ex);
        }
    }

    /// <summary>Reads and frees a caller-owned string (<c>relate_free_string</c>).</summary>
    internal static string? TakeString(nint p)
    {
        if (p == 0)
        {
            return null;
        }

        try
        {
            return DecodeNulTerminated(p);
        }
        finally
        {
            NativeMethods.relate_free_string(p);
        }
    }

    /// <summary>The one NUL-terminated decode: measures the byte length, then reads through the
    /// shared length-delimited policy.</summary>
    private static string DecodeNulTerminated(nint p)
    {
        byte* start = (byte*)p;
        byte* end = start;
        while (*end != 0)
        {
            end++;
        }

        return PtrToString((nint)start, (nuint)(end - start));
    }

    /// <summary>
    /// The one free-then-decode policy for a caller-owned error slot: frees the JSON, decodes it
    /// when the status failed, and returns the decoded failure — <see langword="null"/> on success.
    /// </summary>
    internal static RelateException? Error(RelateStatus status, nint errorJson, string operation)
    {
        string? json = TakeString(errorJson);
        return status != RelateStatus.Ok ? RelateException.FromErrorJson(json, operation) : null;
    }

    /// <summary>
    /// Throws the decoded <see cref="RelateException"/> when <paramref name="status"/> is an error;
    /// always frees the caller-owned <paramref name="errorJson"/>.
    /// </summary>
    internal static void Check(RelateStatus status, nint errorJson, string operation)
    {
        RelateException? failure = Error(status, errorJson, operation);
        if (failure is not null)
        {
            throw failure;
        }
    }
}
