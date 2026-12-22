# Go client — description

Package `relate` uses cgo to call `librelate_ffi`. It is the embed API for Go
programs. Sessions connect into one of the fixed namespaces (ADR-0117) —
`neo4j` (the default via `Connect`) or `system` — via
`ConnectNamespace`, and switch between transactions via `SetNamespace`.
A store can also arrive as bytes instead of a path (ADR-0835):
`OpenBytes(bundle)` opens the store a `.rl` bundle's bytes carry — a
downloaded file, an attachment, an in-process buffer — as an ephemeral
read-only view with no host file, no lock and no filesystem touch on the
source side (the bytes are the caller's again once the open returns),
and `CloneFromBytes(bundle, dest)` publishes the same bytes into a new
writable store at `dest`, with the suffix-inferred format, exclusive
create and failure cleanup of every store destination. See
[`examples/bundle_bytes.go`](examples/bundle_bytes.go).
Every `Result` also reports *its own* statement metadata (ADR-0285):
`result.Namespace` is the statement's resolved namespace — one of the typed
`Namespace` constants, the `USE` target
when the statement carries one, else the session namespace — and
`result.QueryType` is the plan-time classification — one of the typed
`QueryType` constants (`QueryTypeRead`, `"r"`; `QueryTypeWrite`, `"w"`;
`QueryTypeReadWrite`, `"rw"`; or `QueryTypeSchema`, `"s"`) — so a caller can
tell reads from writes and learn which namespace a
`USE`-routed statement actually ran in.
`result.Notifications` carries the statement's query notifications
(ADR-0363) in the engine-native shape: an empty slice on a plain run, and
typed entries from `EXPLAIN`/`PROFILE` with the notification's code, GQLSTATUS,
severity, category, title, description, remedy, and — on operator-scoped
kinds — the raising operator's id.
`Classify` / `ClassifyParams` (ADR-0773) plan a statement as sent and
never execute it — the access gate's classifier: the returned `Result`
carries the plan-derived `QueryType`, the structured `Plan` and the
plan-time `Notifications`, no rows; a caller-typed `PROFILE` classifies
as the statement it wraps and leaves the graph untouched, and a syntax
error returns the same text `Query` reports. See
[`examples/classify.go`](examples/classify.go).
Cells arrive as typed Go values (`int64`, `string`, `relate.Node`,
`relate.Date`, …) decoded through the C ABI's value walker, and parameters
are bound through its typed builder, so integers stay lossless and no JSON
crosses the boundary. A failed statement is a `*relate.Error` with the
engine's `Code`, `GQLStatus`, `Stage` and `Retryable`, so a retry loop branches
on the typed flag rather than on message text.
Examples: [`examples/params_and_values.go`](examples/params_and_values.go)
(typed parameters and cells) and [`examples/errors.go`](examples/errors.go)
(typed errors).
`cmd/fraud-loadtest` and `cmd/identity-loadtest` run the dataset
load-test mix through this client ([`docs/datasets.md`](../../datasets.md)).

## Read-only scope

An application that stores user-supplied Cypher and runs it later can run each statement on its own writable connection with the engine's read access mode armed: `Connection.ReadOnly(fn)` (ADR-0887) restores the previous mode when the scope ends, and a write inside it is refused at admission, before any work, with the `Neo.ClientError.Statement.AccessMode` error. It composes with the statement timeout (and a row bound the host applies itself) into the untrusted-query recipe, without a second read-only handle that sees a frozen snapshot.
