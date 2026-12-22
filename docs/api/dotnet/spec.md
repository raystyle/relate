# .NET client — specification

Namespace and assembly: `Relate.Net`. Target: .NET 8 or later. Build with the
.NET 10 SDK; the F# tests require its compiler. Native contract:
[C ABI v2](../c/spec.md), using source-generated P/Invoke, UTF-8 strings and
owned safe handles. The runtime rejects a different ABI major before opening
a database. The client has no managed runtime package dependencies.

## Build, packaging and platforms

Follow the [build instructions](../../../clients/dotnet/README.md). `cargo build
-p relate-ffi` supplies the current checkout's native library; .NET copies it
into output directories. `RelateNativeLibraryPath` overrides the default
`target/debug` native file. `RelateNativeRuntimeIdentifier` overrides the SDK
host RID used in a local package's `runtimes/<rid>/native` asset. Supported RIDs
are `win-x64`, `linux-x64`, `linux-arm64`, `osx-x64`, `osx-arm64`, and the file
name each RID ships is that list's one table. A local package contains one native
platform; `RelateNativeDistDir` names a directory holding `<rid>/<library>` for
every supported RID and packs all five into one package instead — the mode the
release uses.

## Install

```sh
dotnet add package Relate.Net
```

The package ID is the adopted client's community package; this repository shares
ownership of it and publishes its releases there, carrying all five RIDs'
natives. Published versions equal the release tag: the release sweep bumps the
project's `<Version>` and the release's package check refuses a mismatch.

CI runs the C#, F# and VB tests and this directory's executable example against
native code built from the same commit. .NET 8 runs the tests; newer compatible
runtimes may consume the library. Native loading follows .NET's standard library
resolution. No release download or custom extraction occurs at runtime.

## Lifecycle and execution

| Type / member | Contract |
| --- | --- |
| `RelateDatabase.InMemory`, `DefaultNamespace` | `:memory:` and `neo4j`. |
| `Open(location)`, `OpenInMemory()`, `OpenReadOnly(location)` | Open/create a store, create an isolated memory store, or open an existing store without writes. Empty/null locations fail. A read-only open is a frozen snapshot: it loads once and does not see commits a writer makes afterwards, and this client has no live (follow) mode — only the Rust engine and the CLI do. A long-lived reader reopens for a fresh view, or queries a `relate serve --read-only=live` process, which tails the writer's WAL. |
| `OpenAsync(location, cancellationToken)` | Schedules `Open` on the thread pool. Cancellation applies before execution. |
| `OpenBytes(bundleBytes)`, `OpenBytesAsync(bundleBytes, cancellationToken)` | The ephemeral `.rl` bundle-bytes grammar (ADR-0835); see [below](#opening-from-rl-bundle-bytes-adr-0835). |
| `CloneFromBytes(bundleBytes, destination)`, `CloneFromBytesAsync(bundleBytes, destination, cancellationToken)` | The durable-target bundle-bytes grammar (ADR-0835); nothing is opened — call `Open(destination)` for the clone. |
| `Location`, `IsReadOnly`, `IsDisposed`, `NativeAbiVersion` | Opening location/mode (`<bundle bytes>` for a bytes open), disposed state, and checked native ABI major. |
| `Connect(namespace = null)` | Create a session; null selects `neo4j`. Namespace matching is case-insensitive. |
| `Checkpoint()`, `CheckpointAsync(token)` | Flush a durable store; no-op for memory stores, error for read-only stores. |
| Database `Dispose()`, `DisposeAsync()` | Idempotently close all owned connections, then the native database. |
| `RelateConnection.Database`, `Namespace`, `CurrentTransaction`, `IsDisposed` | Owning database, session default, current transaction or null, and disposed state. |
| `Query(cypher, parameters = null)`, `QueryAsync(cypher, parameters = null, cancellationToken)` | One Cypher statement; return a fully materialized `QueryResult`. A token cancelled while the statement runs ends it (ADR-0906) and the call throws `OperationCanceledException` whose `InnerException` is the `RelateException` (`query cancelled`); cancelled while queued, the call never starts. |
| `Classify(cypher, parameters = null)`, `ClassifyAsync(cypher, parameters = null, cancellationToken)` | Plan one Cypher statement **without executing it** (ADR-0773): the `EXPLAIN` run's `QueryResult` — `QueryType`, `PlanJson` and `Notifications` populated, no records. The statement is classified as sent, so a syntax error throws the same `RelateException` text `Query` reports for it; parameters bind as `Query`'s, so the plan is the run's. A caller-typed `PROFILE` classifies as the statement it wraps and never runs. |
| `ChangeNamespace(namespace)` | Change the session default between transactions; unknown namespaces fail. |
| `SetStatementTimeout(timeout)` | Bound each following statement on the connection (ADR-0692); a statement past it is cancelled and throws `RelateException` with code `Neo.ClientError.Transaction.TransactionTimedOutClientConfiguration`. `TimeSpan.Zero` clears the bound (the default: none); a negative value throws `ArgumentOutOfRangeException`. The budget covers parsing and planning as well as execution (ADR-0979). |
| `Cancel()` | End the statement running on the connection from another thread (ADR-0906). The running call throws `RelateException` with code `Neo.ClientError.Transaction.TransactionTimedOut` and message `query cancelled`; the connection stays usable. It never waits and never takes the connection's call gate. A cancel with no statement running is dropped, not queued, so a late cancel never aborts the next statement; after disposal it does nothing. In an explicit transaction a cancelled statement fails the transaction, as a timed-out one does. |
| `ReadOnly<T>(Func<T>)`, `ReadOnly(Action)` | Run the body with the connection armed read-only (ADR-0887) and restore the previous mode whatever the outcome; a write throws `RelateException` with code `Neo.ClientError.Statement.AccessMode` (`42N02`) at admission. A transaction begun and ended inside the body is read-only. Arming only narrows; a read-only open keeps its own refusal (`42N18`). The raw `relate_conn_set_access_mode` is never exposed. |
| `BeginTransaction()`, `BeginTransactionAsync(token)` | Start one explicit transaction; a second active transaction fails. |
| Connection `Dispose()`, `DisposeAsync()` | Idempotently disconnect and roll back an active transaction. |
| `RelateTransaction.Connection`, `IsActive` | Owner and active state. |
| Transaction `Query`, `QueryAsync` | Same parameter/result contract; reject a completed transaction under the connection lock, including queued calls. |
| `Commit()`, `CommitAsync(token)` | Finish the transaction, returning its bookmark or null for no mutation. A failed commit throws and rolls back. |
| `Rollback()`, `RollbackAsync(token)` | Discard writes and complete the transaction. |
| Transaction `Dispose()`, `DisposeAsync()` | Roll back if still active; suppress expected disposal/transaction errors. |

A database can be shared across threads. Every connection serializes its native
operations; parallel workers use separate connections. The database remains
alive until native children are closed. Connect/dispose races return a closed
connection or throw `ObjectDisposedException`, never leave an orphaned session.
Calls after disposal fail. Synchronous native work runs on a thread-pool thread
for async APIs; a cancelled `CancellationToken` prevents a queued operation and ends
a running statement through the connection cancel handle (ADR-0906), which surfaces as
`OperationCanceledException` with the `RelateException` (`query cancelled`) as its inner exception. Connection calls while a transaction is active join it: there is no autocommit beside it, and a failed statement fails the transaction, so every later call on that connection (and `Commit`) throws `transaction failed; rollback required` until `Rollback`. A read that must not join the transaction, or a concurrent transaction, uses another connection from the same database; it reads only committed data. Parameter getters and
enumerators run before taking the connection lock. If the transaction identity
changes during preparation (including auto-commit to an explicit transaction),
the pending query throws `InvalidOperationException` instead of changing scope.

Namespaces are `neo4j` and `system`. A statement's
`USE` target is reported by the result and does not change the session default.

## Opening from `.rl` bundle bytes (ADR-0835)

`RelateDatabase.OpenBytes(bundleBytes)` is the ephemeral grammar: the exact
contents of a `.rl` single-file bundle — a downloaded artifact, an HTTP
response body, an attachment — opened in memory as a read-only view with no
host file, no lock and no filesystem touch on the source side. The snapshot
loads and any in-bundle WAL past the checkpoint replays; the bytes are read
only while the load runs. Reads succeed; writes and `Checkpoint` fail with
the engine's read-only refusal, exactly like `OpenReadOnly`. `IsReadOnly` is
`true` and `Location` reports the display value `<bundle bytes>`. Bundle
bytes are untrusted input: a malformed container (including an empty buffer)
throws a storage-class `RelateException` (`Stage` `Internal`, `Kind`
`StorageError`), never an empty database. `OpenBytes` takes a
`ReadOnlySpan<byte>` — a slice of a larger buffer opens without a copy — or a
`byte[]`; the async twins take a `ReadOnlyMemory<byte>` or a `byte[]` and
schedule the native work on the thread pool.

`RelateDatabase.CloneFromBytes(bundleBytes, destination)` is the
durable-target grammar: the same bytes `OpenBytes` reads, published into a new
store at `destination` by the engine's clone machinery. The destination's
suffix picks the format (`.rl` or legacy `.cl` bundle, anything else a native
directory); it must not already exist — an existing destination is refused,
not adopted — and a failure after it is created removes it. The bytes are
validated before anything is created: a refused source never leaves a
destination behind, and `:memory:` is refused as a destination. Nothing is
opened; call `Open(destination)` for the writable clone. `CloneFromBytes`
takes the same input forms as `OpenBytes`, and `CloneFromBytesAsync` the
async forms.

## Parameters and input validation

Accept anonymous objects, readable public POCO/record properties, string-keyed
`IDictionary` / `IReadOnlyDictionary` and F# maps. Null means no parameters.
Nested lists and maps use the typed C builder with a maximum nesting depth of
64. Unsupported values, graph entities, invalid map keys and cycles exceeding
that depth fail before executing the statement. Reflection-based POCO mapping
requires preserved properties; trimmed/NativeAOT applications are not validated.

| Managed input | Native value |
| --- | --- |
| null / `DBNull`, bool | NULL, BOOL |
| Signed integer types, byte/ushort/uint, ulong ≤ Int64.MaxValue | INT (64-bit signed) |
| float/double/decimal | FLOAT; decimal converts to double and may lose precision |
| string/char, Guid, enum | STRING; Guid uses `D`, enum uses its name |
| `DateOnly`, `TimeOnly` | DATE, LOCAL TIME |
| UTC `DateTime`, `DateTimeOffset` | DATETIME with offset |
| Local/unspecified `DateTime` | LOCAL DATETIME |
| `CypherZonedDateTime`, `CypherOffsetTime` | DATETIME with a named zone id (IANA region or `UTC`), TIME with offset |
| `TimeSpan`, `CypherDuration` | DURATION; TimeSpan uses seconds and nanoseconds |
| `CypherPoint`, `CypherVector` | POINT, typed VECTOR |
| `System.Guid` | UUID — result values hydrate as `Guid` (ADR-0747); a `Guid` parameter keeps its pre-existing binding as the hyphenated STRING |
| `byte[]` | BINARY byte array — results hydrate as `byte[]` (ADR-0915) |
| IEnumerable, dictionary / object | LIST, MAP |

Locations, Cypher text, namespaces, parameter/map keys and zone IDs are C strings
and reject embedded NUL and lone UTF-16 surrogates with `ArgumentException`.
Length-delimited string parameter values preserve embedded NUL and UTF-8; a lone
surrogate (low, high or a reversed pair) in a value, list element, map key or
parameter name is rejected with `ArgumentException` naming the offending
parameter path rather than silently stored as U+FFFD, and valid surrogate pairs
round-trip unchanged. Always bind user values as parameters instead of
concatenating Cypher.

## Results and value types

`QueryResult` implements `IReadOnlyList<RelateRecord>` (`Count`, indexer,
enumeration). `Columns` preserves column order. `Scalar<T>()` reads the first
cell and rejects an empty result. Results own managed copies and survive
connection/database disposal; their memory grows with the final answer size.
Use `LIMIT` for bounded answers.

`RelateRecord` is an `IReadOnlyDictionary<string, object?>` with integer and
string indexers, `Keys`, `Values`, `Count`, `ContainsKey`, `TryGetValue`,
enumeration and `Get<T>(index/name)`. Duplicate output names cannot occur (the
engine rejects them at planning), so a duplicate column is rejected as contract
drift rather than silently resolved; index access retains every column. Missing
names throw `KeyNotFoundException`.
Typed conversions check numeric range, support arrays/lists/dictionaries,
Guid/enum parsing, duration-to-TimeSpan and vector array copies. Null cannot be
converted to a non-nullable value type; incompatible conversions throw.

| Native kind | Managed result / members |
| --- | --- |
| NULL, BOOL, INT, FLOAT, STRING | null, bool, long, double (including NaN/±Infinity), string |
| LIST, MAP | Read-only lists and string-keyed dictionaries of managed values |
| NODE | `Node`: `ElementId`, deprecated `Id`, `Labels`, `Properties`, property indexer, `HasLabel`, `Get<T>` |
| RELATIONSHIP | `Relationship`: `ElementId`, deprecated `Id`, `Type`, endpoint element/numeric IDs, `Properties`, property indexer, `Get<T>` |
| PATH | `GraphPath`: `Nodes`, `Relationships`, `Start`, `End`, `Length`; constructor requires one more node than relationship |
| DATE / LOCAL TIME / LOCAL DATETIME | `DateOnly` / `TimeOnly` / unspecified `DateTime` |
| TIME | `CypherOffsetTime(Time, Offset)` |
| DATETIME | `DateTimeOffset`, or `CypherZonedDateTime(DateTimeOffset, ZoneId)` with `ToDateTimeOffset` / implicit conversion |
| DURATION | `CypherDuration(Months, Days, Seconds, Nanoseconds)`; `FromTimeSpan`, `ToTimeSpan` |
| POINT | `CypherPoint(Srid, X, Y, Z?)`; `Dimension`, Cartesian/Wgs84 2D/3D factories and SRID constants |
| UUID | `System.Guid` — the canonical hyphenated text parses into the BCL type (ADR-0747) |
| VECTOR | `CypherVector`: element type/name, dimension, integer-family flag; factories from singles/doubles/int32s/int64s; array-copy conversions |
| Future unknown kind | `UnsupportedValue(KindCode)` |

Graph entity constructors accept caller-provided collections; they do not clone
those inputs. Native-decoded collections are read-only. Node/relationship
equality uses element ID, so do not compare identities across different stores.
Vector equality compares element type and coordinates. `VectorElementType`
covers FLOAT32/FLOAT64 and INTEGER8/16/32/64. Integer arrays cannot be extracted
from a floating vector. Graph path relationships retain stored orientation.

BCL date/time mappings permit years 1–9999 and truncate sub-100 ns precision.
DATETIME offsets must fit `DateTimeOffset` (whole minutes, ±14 hours).
Out-of-range values throw. Duration components retain nanoseconds;
`ToTimeSpan` rejects nonzero months, treats a day as 24 hours, truncates sub-tick
precision and checks overflow. Public `ToString` methods are diagnostics, not
query serialization.

## Metadata, bookmarks and errors

`QueryResult.Namespace` is the resolved statement namespace. `QueryType` maps
`r/w/rw/s` to Read/Write/ReadWrite/Schema, and `WriteRouted` reports the
conservative write-routing flag (ADR-0937: `true` for writes, schema
statements, constant-false dead writes and read-only `LOAD CSV`, even when
`QueryType` is `Read`); the ABI guarantees exactly those four
codes on a good result, so an unrecognized code is contract drift and throws a
`FormatException`. `Counters` contains NodesCreated/Deleted, RelationshipsCreated/Deleted,
PropertiesSet, LabelsAdded/Removed, IndexesAdded/Removed,
ConstraintsAdded/Removed and `ContainsUpdates`; `QueryCounters.Empty` is zero.
`Notifications` contain Code, GqlStatus, Severity, Category, Title, Description,
Remedy and nullable OperatorId. `PlanJson` is the optional `relate.plan/v1` JSON
plan. `Timings` contains Elapsed, Parse, Plan and Execute `TimeSpan` values.

`Bookmark` contains `Value` (`relate:<n>`) and nonnegative Int64 `Sequence`.
`Parse` throws on invalid/out-of-range input; `TryParse` returns false.
Equality, ordering, comparison operators and hashing use sequence numbers.
Result bookmarks are present for auto-commit mutations; explicit transactions
return their bookmark from commit. Null means no commit sequence was produced.

`RelateException` extends Exception and has default, message, message+inner,
and full-detail constructors. It carries `Code`, `GqlStatus`, `Stage`
(Unknown/Compile/Runtime/Internal), `IsRetryable`, `Position` (an `ErrorPosition(Line, Column, Offset)` for an
error the engine located in the statement, ADR-0824: 1-based line and
character column, byte offset; `null` otherwise) and `Kind` (the
machine-readable binding kind, ADR-0745: `"StorageError"`,
`"SyntaxError"`, `"WriteConflict"` — the failure class to branch on
without parsing the message; the `Message` is the engine's own text for
every engine error but the engine-internal variant, including the internal
stage's storage, locked and IO
messages, which name the store the caller supplied). Both query errors and
native out-parameter errors preserve the structured engine details. Native
strings/results/builders are released even if decoding throws. Invalid ABI
collection lengths or missing handles/keys throw rather than fabricate values.
Missing libraries throw `DllNotFoundException`; incompatible binaries can throw
`BadImageFormatException`, and a mismatched ABI major throws `NotSupportedException`.

## Query input limits (ADR-0257)

Every statement passed to `Query`, `QueryAsync`, `Classify` and `ClassifyAsync` is subject to two hard input limits, enforced in the engine's parser before planning or execution:

- **Query text size: 4 MiB (4 194 304 bytes).** The cap counts the UTF-8 bytes of one statement's text and is checked before lexing: a text of exactly 4 194 304 bytes is accepted, 4 194 305 bytes is refused.
- **Nesting depth: 500.** Parser nesting (parenthesized expressions, list and map literals, `NOT` and unary-minus chains, function arguments, `CASE`, subqueries and similar) is capped at 500 levels; the front-end lowering boundary enforces the same cap again. The enclosing clause occupies levels of the 500, so the deepest nesting that is accepted depends on the construct and on the clauses around it (between 497 and 501 of the construct itself, for example 499 nested parentheses in `RETURN`), and one level more is refused.

A refused statement throws `RelateException` with `Code` `Neo.ClientError.Statement.SyntaxError`, `GqlStatus` `42N06`, `Stage` `ErrorStage.Compile`, `Kind` `"SyntaxError"`, `IsRetryable` `false` and a `Message` that names the exceeded limit. The process never aborts and the connection stays usable.

The client enforces no size or depth cap of its own: the statement text goes to the C ABI unchanged and the engine's limits are the only ones.

## Runnable examples

Run `dotnet run --project docs/api/dotnet/examples` from the repository root
after building `relate-ffi`. [Program.cs](examples/Program.cs) asserts typed
parameters, graph values, metadata, namespaces, transactions, errors, async
queries, result lifetime and the bundle-bytes grammars. The adopted
[three-language tests](../../../clients/dotnet/tests)
exercise the remaining value/conversion factories and lifecycle APIs.
