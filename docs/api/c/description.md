# C ABI — description

`librelate_ffi` is the only published C library and the contract every
language client wraps (JS, Java, Go, Swift — via JNA, koffi, cgo and
XCFramework). The ABI is **version 2**, the typed ABI of ADR-0502:
`relate_abi_version()` returns `2`. There is no separate
`relate_*` crate and no second API — the tabular
database/connection/result model is the whole surface.

The v2 shape (ADR-0502):

- **A typed value walker reads result cells.** `relate_value_at` hands
  back an opaque handle; `relate_value_kind` discriminates one of 18
  kinds structurally at every depth, and per-kind accessors read lossless
  components — int64 integers, temporals as year/month/…/nanosecond plus
  offset and zone, durations as four integers, points as srid and
  coordinates, vectors by coordinate dtype. No JSON below the top level, no
  `kind`-key sniffing, no first-row column stamp to re-type against.
- **A typed params builder binds parameters.** One putter per kind from the
  same components — including named-zone datetimes, month durations,
  sub-microsecond times, NaN/±Inf and full-range int64 — values that
  otherwise have to be constructed inside the statement itself.
- **One error shape travels with the call that failed.** A statement
  failure rides its result (`relate_result_is_error` /
  `relate_result_error_json`); every other failure fills the call's own
  `char **error_json` out-param. The shape — Neo4j status code, GQLSTATUS,
  stage, `retryable` — comes from the engine's one classification table, so
  a driver's retry loop reads a boolean instead of sniffing message text.
  With no thread-local slot, the channel is async-safe: a call on a worker
  thread reports its own error.
- **Bookmarks are the engine's commit sequence** (`"relate:<n>"`,
  ADR-0310): `relate_result_bookmark` after an auto-commit write,
  `relate_conn_commit`'s `bookmark_out` for an explicit transaction.

A `.rl` bundle's bytes reach the ABI with no host file (ADR-0835):
`relate_database_open_bytes(ptr, len, &db, &err)` opens the store the
bytes carry as a read-only view — a downloaded artifact, an attachment,
an in-process buffer — with no lock and no filesystem touch on the
source side, and `relate_database_clone_from_bytes(ptr, len, dest, &err)`
publishes the same bytes into a new writable store at `dest`. The two
are the bytes grammars of the path open and the clone: the buffer
follows the params builder's trusted-length contract, a refused source
never creates a destination, and a writable store comes only from the
clone. See the [compiled bundle-bytes example](examples/bundle_bytes.c).

The open's create mode (ADR-0890) is `relate_database_open_with_create`:
`RELATE_CREATE_MUST_EXIST` never creates — a missing store fails with
`kind "StoreNotFound"`, a zero-length `.rl` file with the
invalid-store-file refusal — and `RELATE_CREATE_MUST_NOT_EXIST` creates
only, so of N concurrent opens exactly one wins and the rest see
`kind "StoreAlreadyExists"`. `relate_database_open` stays the
adopt-or-create spelling. An unknown enum value is a refused call. See
the [compiled create-mode example](examples/create_mode.c).

Every store has the fixed namespaces `neo4j` and `system` (ADR-0116,
ADR-0830). A connection's session namespace — `neo4j`
by default — is where statements without a `USE` clause run.
`relate_connect_namespace` opens a connection in a named namespace and
`relate_conn_set_namespace` switches it between transactions
(ADR-0117); the JS, Java and Go clients expose `connect(namespace)` /
`setNamespace(name)` over these two functions. See the
[compiled namespace example](examples/namespace.c).

Every good result carries metadata (ADR-0285), readable while the result
lives (result-owned; freed by `relate_destroy_result`):
`relate_result_query_type` is the statement's plan-time classification —
`"r"`, `"w"`, `"rw"` or `"s"` (ADR-0162) — and `relate_result_is_write_routed`
reports the conservative write-routing flag (ADR-0937, `1` for writes, schema
statements, constant-false dead writes and read-only `LOAD CSV`), so a client
can tell reads from writes without parsing Cypher and enforce read-only gates
safely. `relate_result_plan_cache` reports which
plan-cache stage (ADR-0503, ADR-0687, ADR-0700) served the plan —
`"hit-template"`, `"hit-raw-fastpath"`, `"replan"`, `"miss"` or `"bypassed"`.
`relate_classify_params` (ADR-0773) goes
further: it plans the statement **as sent** — parameters bound, nothing
executed, a caller-typed `PROFILE` included — and answers the EXPLAIN
run's result shape (query type, structured plan, plan-time notifications,
no rows), so an access gate classifies without wrapping `EXPLAIN` around
the caller's text (a syntax error echoes the caller's own statement,
caret included, byte-identical to the plain run's report). See the
[compiled classify example](examples/classify.c). `relate_result_namespace` is the statement's
*resolved* namespace: the `USE` target when the statement carries one,
otherwise the session namespace. `relate_result_elapsed_ms` reports the
engine-stamped statement elapsed in milliseconds (ADR-0221), and the phase
accessors `relate_result_parse_ms` / `_plan_ms` / `_execute_ms`
(ADR-0491) break that total into its PARSE / PLAN / EXECUTE windows.
Query notifications (ADR-0363) ride the same result: `EXPLAIN` (and later
`PROFILE`) derives a deterministic diagnostics list while a plain run
carries `[]` — `relate_result_notifications` returns it. See the
[compiled result-metadata example](examples/result_metadata.c), the
[notifications example](examples/notifications.c) and the
[plan example](examples/plan.c).

Compiled, runnable samples for every part of the contract — the two error
channels, a complete recursive walker, the params builder, bookmarks,
transactions, namespaces, metadata, notifications, plans, the
bundle-bytes grammars — live in [`examples/`](examples/); CI compiles and
runs each one. The precise contract is [`spec.md`](spec.md).
