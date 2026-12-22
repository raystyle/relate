# Go client: github.com/relatedb/relate/clients/go

## Install

```bash
go get github.com/relatedb/relate/clients/go   # import relate
```

Go 1.22+; cgo over the C ABI (`librelate_ffi`, ABI version 2, ADR-0502),
so `CGO_ENABLED=1` and a C toolchain are required. The module ships its own
header but not the native library: download the release's
`relate-ffi-<triple>.tar.gz` for your platform, extract it, and build with
`CGO_LDFLAGS="-L<dir>"`; at run time put the same directory on
`LD_LIBRARY_PATH` (`DYLD_LIBRARY_PATH` on macOS). Pin a release with
`go get github.com/relatedb/relate/clients/go@vX.Y.Z` (ADR-0592). In a repo
checkout, `cargo build --release -p relate-ffi` and `go build` from
`clients/go` find the library in `target/` with no flags.

## Minimal usage

```go
import "github.com/relatedb/relate/clients/go"

db, _ := relate.Open(":memory:")            // or "./mydata" / "./task.rl"
defer db.Close()
conn, _ := db.Connect()                         // or db.ConnectNamespace("system")
res, _ := conn.QueryParams("MATCH (n:Person {name: $name}) RETURN n",
    map[string]any{"name": "Ada"})
n := res.Rows[0][0].(relate.Node)           // typed values, never JSON
n.ElementID                                     // elementId(n)
n.ID                                            // id(n) — deprecated (ADR-0506)
res.QueryType                                   // typed QueryType — "r" | "w" | "rw" | "s" (ADR-0162)
res.WriteRouted                                 // bool — true when write-routed (ADR-0937: writes, schema, dead writes, read-only LOAD CSV)
res.Namespace                                   // typed Namespace — resolved (ADR-0117)
res.Bookmark                                    // "relate:<n>" after a write
res.Stats                                       // typed Stats — the 11 mutation counters, zeros included (ADR-0216)
res.Plan                                        // *PlanDocument — EXPLAIN/PROFILE
                                                // a seek-started MATCH nests display-only fused children (ADR-0622) — ordinary `children` entries; the wire plan marks them with `FusedInto`; this document adds `fused_into`/`fused_metrics` (null on a real operator)
res.Notifications                               // [] on a plain run; Severity / Category are typed, closed vocabularies

_ = conn.Begin()                                // explicit transaction
bookmark, _ := conn.Commit()                    // "" when nothing committed
```

## Gotchas

- **Read-only means a frozen snapshot** — the handle does not see later commits from a writer, and this client has no live (follow) mode (only the Rust engine and the CLI have). Reopen for a fresh view, or query `relate serve --read-only=live`, which tails the writer's WAL.
- **A folder store that names its codec opens with no codec argument** —
  the C ABI registers the installed `kind: codec` extensions at its first
  path open, so a store whose `relate.yaml` declares `folder.codec` (or
  whose sidecar records a codec) resolves it; an uninstalled codec or one
  outside the store's pin fails the open with a `StorageError`.
- **PROFILE `Actual.Rows` is a `*int64`:** `nil` when the engine did not count the operator's rows (a fold with no tally, ADR-0866) — check for `nil` before dereferencing.

- **Metadata vocabularies are closed** — a `QueryType`, `Namespace`, notification
  `Severity` or `Category` (or error stage) outside the documented set is an
  `ABI contract violated: ...` error, like the Java and Swift clients. The
  offending value echoed into the message is sanitized — non-printable
  characters arrive escaped and the value is bounded.
- **The library must be findable** — the cgo directives search the checkout's
  `target/debug` and `target/release`; outside the build tree set
  `DYLD_LIBRARY_PATH` (macOS) / `LD_LIBRARY_PATH` (Linux) to the directory
  holding `librelate_ffi.dylib` / `.so`. On macOS the linker needs the
  `.dylib` — a Linux `.so` left in `target/debug` fails with
  `unknown file type`.
- **One transaction per connection** — a second `Begin` fails with `already in a transaction`, and `Query` calls on a connection with an open transaction run inside it (no autocommit beside it). A failed statement fails the
  transaction (every later statement and commit is refused with
  `transaction failed; rollback required` until rollback). Concurrent work, or
  a read that must not join the transaction, goes on another `Connection` from the same `Database`: it reads only
  committed data and runs its own transactions.
- **Every value is typed** — `int64` (lossless, 2^53+1 round-trips),
  `string` (interior NULs kept), `[]any` / `map[string]any`, `Node` /
  `Relationship` (element ids, labels / type, properties), `Path`, temporals
  as component structs (not ISO strings), `Point`, `IntVector` / `FloatVector`, `Duration`.
  Entities also carry the deprecated numeric ids: `Node.ID`, `Relationship.ID`
  / `StartID` / `EndID` are exactly `id(n)`, `id(r)`, `id(startNode(r))`,
  `id(endNode(r))` (ADR-0506); prefer the element ids for lookups.
- **Parameters are typed, not JSON** — the params builder binds signed and
  unsigned integers, floats, `bool`, `string`, slices / arrays,
  `map[string]T` (keys sorted) and structs by `json` tag; an unsupported
  type is refused before the statement runs with
  `parameter "<name>": unsupported parameter type T`. The client's own
  value types (`Date`, `LocalTime`, `Time`, `LocalDateTime`, `DateTime`,
  `Duration`, `Point`, `IntVector`, `FloatVector`) bind through their typed putters — a
  value read from a result round-trips as a parameter of the same kind at
  any depth; a `DateTime` with a non-empty `Zone` binds by that zone (the
  engine re-resolves the offset), and a vector's coordinate family is its type
  (`IntVector` / `FloatVector`). Entities (`Node`, `Relationship`, `Path`) refuse —
  pass `.Properties` (or a path's elements) explicitly. Never concatenate
  untrusted input into the statement text.
- **Errors are typed, never message-sniffed** — engine and boundary failures
  are `*relate.Error` with `Code`, `GQLStatus`, `Stage`
  (`compile` / `runtime` / `internal`), `Retryable`, `Position` (`*Position{Line, Column, Offset}` when the engine
  located the error in the statement, ADR-0824; nil otherwise) and `Kind` (the
  machine binding kind, ADR-0745: `"StorageError"`, `"SyntaxError"`,
  `"WriteConflict"` — branch on it; the message is the engine's own text
  for every engine error but the engine-internal variant, ADR-0745);
  retry a unit of work
  exactly when `Retryable` (the write-write conflict). A failed `Commit`
  surfaces the conflict, so a retry loop checks both `Query`/`QueryParams`
  and `Commit`.
- **Close what you open** — `Connection.Close` is an implicit rollback;
  without `Database.Close` a file store cannot be reopened in the same
  process. One writer process per store; `OpenReadOnly` readers are
  unlimited; `:memory:` vanishes on close. `Close` is idempotent and any
  method after it returns `ErrClosed` (`errors.Is`); a dropped handle is
  closed by its finalizer, but do not rely on it.
- **Bundle bytes open and clone (ADR-0835):** `relate.OpenBytes(bundle)`
  opens the store a `.rl` bundle's bytes carry as a read-only view — no
  host file, no lock, no filesystem touch; writes and checkpoints fail
  with the engine's read-only refusal (kind `WriteOnReadOnlyAccessDatabase`), and the bytes are the caller's again once the
  open returns. `relate.CloneFromBytes(bundle, dest)` publishes the same
  bytes into a new writable store at `dest` (suffix-inferred format,
  exclusive create, failure cleanup; a refused source never creates the
  destination). A nil or empty bundle and bytes that are not a bundle are
  typed `*relate.Error` refusals, never an empty database. Runnable
  example: `docs/api/go/examples/bundle_bytes.go`.
- **Statement timeout (ADR-0692):** `conn.SetStatementTimeout(d)` bounds each statement on the connection (`0` clears; the default is none). A statement past it returns an `*Error` with code `…TransactionTimedOutClientConfiguration`; the connection stays usable. The budget covers parsing and planning as well as execution (ADR-0979).
- **Cancellation (ADR-0906):** `conn.QueryContext(ctx, cypher)` / `conn.QueryParamsContext(ctx, cypher, params)` cancel the running statement when `ctx` ends; the error wraps `ctx.Err()` (`errors.Is(err, context.DeadlineExceeded)`) and the engine's `*Error` (`query cancelled`). `conn.Cancel()` does the same from another goroutine, never waits for the statement, and is a no-op between statements and after `Close`. A cancelled statement inside an explicit transaction fails it like any failed statement: `Rollback`. Runnable example: `docs/api/go/examples/cancel.go`.
- **Read-only scope (ADR-0887):** `conn.ReadOnly(func() error {...})` runs the body with the connection armed read-only and restores the previous mode: a write is refused at admission with code `Neo.ClientError.Statement.AccessMode` (`42N02`), reads run, a transaction begun and ended inside is read-only, arming only narrows, and a read-only open keeps its own `42N18` refusal. Untrusted-query recipe: read-only scope + statement timeout + a row bound you apply.
- **Classification without execution (ADR-0773):** `conn.Classify(cypher)` / `conn.ClassifyParams(cypher, params)` plan the statement **as sent** and never execute it: the `Result` carries `QueryType`, `Plan` and `Notifications`, no rows. `Classify("PROFILE CREATE (n)")` answers `QueryTypeWrite` and creates nothing; a syntax error returns the same `*Error` text `Query` reports (no `EXPLAIN` prefix).
- **Byte arrays (ADR-0915):** a `[]byte` parameter binds the engine's byte array and a result holding one is a `[]byte`; it stores as a node or relationship property, a list holding one is refused.


## Spec

`docs/api/go/spec.md` (types, value mapping, errors, parameters, namespaces,
library build); runnable examples in `docs/api/go/examples`.
