# .NET client: Relate.Net

## Install

`dotnet add package Relate.Net` — .NET 8 or later. Each release publishes the
package to nuget.org with all five supported RIDs (`win-x64`, `linux-x64`,
`linux-arm64`, `osx-x64`, `osx-arm64`) inside it.

From source instead: build `cargo build -p relate-ffi`, then
`dotnet test clients/dotnet/Relate.Net.sln`; a project reference to
`clients/dotnet/src/Relate.Net/Relate.Net.csproj` picks the native library up
transitively. Local packages contain one native RID.

## Minimal usage

```csharp
using Relate.Net;
using var db = RelateDatabase.OpenInMemory();
using var conn = db.Connect();
var answer = conn.Query("RETURN $x + 1 AS n", new { x = 41 });
Console.WriteLine(answer.Scalar<long>()); // 42
```

## Gotchas

- **A folder store that names its codec opens with no codec argument** —
  the C ABI registers the installed `kind: codec` extensions at its first
  path open, so a store whose `relate.yaml` declares `folder.codec` (or
  whose sidecar records a codec) resolves it; an uninstalled codec or one
  outside the store's pin fails the open with a `StorageError`.
- Build the native library from the same checkout. Override its path with
  `-p:RelateNativeLibraryPath=/absolute/path/to/library`; the default is the
  host library in `target/debug`. C ABI major 2 is checked on load.
- Dispose databases, connections and transactions. Uncommitted transactions
  roll back. A connection serializes calls; use one per parallel worker.
- Results are materialized; bound large answers with Cypher `LIMIT`.
  `Namespace`, `QueryType` and `WriteRouted` (ADR-0937: conservative
  write-routing flag; `true` for writes, schema, dead writes and read-only
  `LOAD CSV`) describe the statement, not the session default.
- Bind values as parameters. Embedded NUL is rejected in C-string inputs,
  including query text and parameter keys, but preserved in string values.
  Lone UTF-16 surrogates are rejected everywhere with `ArgumentException`
  naming the offending argument, instead of silently sent as U+FFFD; valid
  surrogate pairs round-trip.
- Async schedules synchronous native work. Cancellation stops queued calls,
  not a statement already executing. BCL temporals have 100 ns precision and
  years 1–9999; durations retain their original components.
- Inspect `RelateException.Code`, `GqlStatus`, `Stage`, `IsRetryable`,
  `Position` (an `ErrorPosition(Line, Column, Offset)` when the engine located
  the error in the statement, ADR-0824; null otherwise) and `Kind` (the machine binding kind, ADR-0745: `"StorageError"`,
  `"SyntaxError"`, `"WriteConflict"` — branch on it; the message is the
  engine's own text for every engine error but the engine-internal
  variant, ADR-0745).
  Commit can fail and must be included in retry handling.
- **One transaction per connection** — calls on a connection with an active transaction join it (no autocommit beside it) and a second `BeginTransaction()` fails. A failed statement fails the
  transaction (every later statement and commit is refused with
  `transaction failed; rollback required` until rollback). Concurrent work, or
  a read that must not join the transaction, goes on another connection from the same database: it reads only
  committed data and runs its own transactions.
- **Statement timeout (ADR-0692):** `connection.SetStatementTimeout(TimeSpan)` bounds each statement on the connection (`TimeSpan.Zero` clears; the default is none). A statement past it throws `RelateException` with code `…TransactionTimedOutClientConfiguration`; the connection stays usable. The budget covers parsing and planning as well as execution (ADR-0979).
- **Read-only means a frozen snapshot** — the handle does not see later commits from a writer, and this client has no live (follow) mode (only the Rust engine and the CLI have). Reopen for a fresh view, or query `relate serve --read-only=live`, which tails the writer's WAL.
- **Cancel (ADR-0906):** `connection.Cancel()` ends the running statement from another thread (`RelateException`, code `…TransactionTimedOut`, `query cancelled`); a `CancellationToken` passed to `QueryAsync` does the same and surfaces as `OperationCanceledException` with that `RelateException` inside. A cancel between statements does nothing; a no-op after disposal.
- **Read-only scope (ADR-0887):** `connection.ReadOnly(() => ...)` runs the body with the connection armed read-only and restores the previous mode: a write is refused at admission with code `Neo.ClientError.Statement.AccessMode` (`42N02`), reads run, a transaction begun and ended inside is read-only, arming only narrows, and a read-only open keeps its own `42N18` refusal. Untrusted-query recipe: read-only scope + statement timeout + a row bound you apply.
- **Classification without execution (ADR-0773):** `connection.Classify(cypher, parameters)` (and `ClassifyAsync`) plan the statement **as sent** and never execute it: the `QueryResult` carries `QueryType`, `PlanJson` and `Notifications`, no records. `Classify("PROFILE CREATE (n)")` answers `QueryType.Write` and creates nothing; a syntax error throws the same text `Query` reports (no `EXPLAIN` prefix).
- **Bundle bytes (ADR-0835):** `RelateDatabase.OpenBytes(bytes)` opens a `.rl` bundle's exact bytes as a read-only view — no host file, no lock; writes and `Checkpoint` throw the read-only refusal; malformed bytes throw a storage-class `RelateException` (`Kind` `"StorageError"`), never an empty database. `CloneFromBytes(bytes, dest)` publishes the same bytes into a new writable store (`.rl`/`.cl` suffix = bundle, anything else a directory; an existing destination is refused; a refused source leaves no destination) — then `Open(dest)` opens it writable. `OpenBytes` takes a `ReadOnlySpan<byte>` or `byte[]`; the async twins take a `ReadOnlyMemory<byte>` or `byte[]`.

## Spec

`docs/api/dotnet/spec.md`; runnable example in `docs/api/dotnet/examples`.
The full user guide is `clients/dotnet/docs/UserGuide.md`.

- **Byte arrays (ADR-0915):** a `byte[]` parameter binds the engine's byte array and a result holding one hydrates as `byte[]`; it stores as a property, a list holding one is refused.
