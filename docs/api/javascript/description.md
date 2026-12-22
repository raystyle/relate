# JavaScript client — description

The `@relate/relate` Node.js package wraps `librelate_ffi`
with koffi on the **typed C ABI v2** (ADR-0502) — `npm install
@relate/relate`. It is for embedding in Node processes, not for
talking Bolt. `bin/fraud-loadtest.js` and `bin/identity-loadtest.js` run
the dataset load-test mix through this client
([`docs/datasets.md`](../../datasets.md)).

The install stays clean under script-blocking package managers (bun,
pnpm 10+, deno, `npm --ignore-scripts`): they block koffi's install
script — a source-build fallback koffi never needs on the published
platforms, where it loads its prebuilt platform package at `require`
time — and print a warning that needs no action; Yarn builds it by
default. `require("@relate/relate")` and every query behave exactly as
under npm.

The bytes of a `.rl` bundle — a downloaded artifact, an HTTP response
body, an attachment — open without a filesystem round-trip (ADR-0835):
`Database.openBytes(bytes)` loads them into an ephemeral read-only view
(writes and checkpoints refuse exactly like a read-only open; the bytes
are released once the store is loaded), and
`Database.cloneFromBytes(bytes, dest)` publishes them into a new
writable store through the engine's clone machinery — `Database.open(dest)`
then opens it as an ordinary writable database. Hosts that own their
I/O hand the bytes straight to the engine; no temp file, no lock, no
residue to clean up.

Results follow the Neo4j driver's ergonomics (ADR-0216): rows are
objects keyed by column name, `result.stats` carries the 11 mutation
counters, `single()` / `consume()` (a `ResultSummary` with counters,
namespace, query type and engine-reported `elapsedMs`, ADR-0221, with its
`parseMs` / `planMs` / `executeMs` phase split, ADR-0491) and `graph()` (the
result's unique entities as a `ResultGraph`) sit on every result, and
the package ships full TypeScript types plus a bundled library skill for
AI agents.

Every cell decodes through the ABI's typed value walker — one kind per
value, structural at every depth — so integers are lossless beyond 2^53
(LABS-901: a `number` inside the safe window, a `bigint` beyond it),
strings keep interior NULs, durations stay four lossless components, and
the typed classes the values decode to (`CypherDate`, `CypherDuration`,
`CypherPoint`, `CypherVector`, …) bind back as parameters unchanged —
along with `NaN`/±Infinity and full-range `bigint`s, none of which a JSON
encoding can carry. `float(1)` binds a FLOAT-typed 1.0. Every value
carries its own kind — there is no per-column type array.

Failures throw one typed `RelateError` carrying the engine's own
classification — the Neo4j `code`, GQLSTATUS, `stage` and the `retryable`
flag (the retry decision) — never a message sniff. `queryAsync` is the
Promise-returning query form: the call runs on koffi's worker thread, the
error rides the result handle back from that thread, and overlapping
calls on one connection are serialized. Commits
are bookmarked (`"relate:<n>"`, the engine's commit sequence) —
`result.bookmark` for auto-commit, `commit()`'s return value for explicit
transactions.

Connections run in a session namespace (ADR-0117): `db.connect(namespace)`
picks one of the fixed namespaces (`"neo4j"`, `"system"`,
case-insensitive) and `conn.setNamespace(name)`
switches it between transactions. Omitting the argument keeps `"neo4j"`.

Handles are caller-owned (the ABI's ownership rules): `conn.close()`
disconnects — an open transaction rolls back — and `db.close()` releases
the store, the one way a file store becomes reopenable in the same
process. Both are idempotent, every method but `close()` itself on a
closed handle throws `ClosedError`, and a garbage-collected handle is
closed by a finalizer — a safety net; `close()` is the prompt path. The
synchronous-call refusal while an async query is in flight is its own
type too: `SyncRefusalError`.

For callers who prefer interpolation over a separate params object,
`conn.query` doubles as a template tag (ADR-0222):
``conn.query`MATCH (p {name: ${name}}) RETURN p` `` — each interpolated
value becomes an auto-named `$p0` parameter, injection-safe by
construction, with equal primitives de-duplicated to one parameter.

Every query result also reports *its own* statement metadata (ADR-0285):
`result.namespace` is the statement's resolved namespace — the `USE` target
when the statement carries one, else the session namespace — and
`result.queryType` is the plan-time classification as its Neo4j Query API v2
wire code (`"r"`, `"w"`, `"rw"` or `"s"`), so a caller can tell reads from
writes and learn which namespace a `USE`-routed statement actually ran in.
`conn.classify(cypher, params?)` (ADR-0773) — and its async and
template-tag forms — plans a statement as sent and never executes it: the
resolved `Result` carries the plan-derived `queryType`, the structured
`plan` and the plan-time `notifications`, no rows, and a syntax error
throws the same text `query` reports for it.

`result.consume().elapsedMs` is the engine-reported wall-clock elapsed
for the statement (ADR-0221), in milliseconds — parse, plan and run,
stamped by the engine rather than measured at the client edge. Its phase
split `parseMs` / `planMs` / `executeMs` (ADR-0491) answers the follow-up
question directly: which of the three phases the time went to (their sum
never exceeds the total).

`result.notifications` is the statement's query-notification list
(ADR-0363) in the engine-native shape: always present, `[]` on a plain
run, populated by `EXPLAIN` and `PROFILE` with entries carrying
the notification code, GQLSTATUS, severity, category, diagnosis and
remedy. `result.consume().notifications` carries the same list.

## Read-only scope

An application that stores user-supplied Cypher and runs it later can run each statement on its own writable connection with the engine's read access mode armed: `conn.readOnly(fn)` (ADR-0887) restores the previous mode when the scope ends, and a write inside it is refused at admission, before any work, with the `Neo.ClientError.Statement.AccessMode` error. It composes with the statement timeout (and a row bound the host applies itself) into the untrusted-query recipe, without a second read-only handle that sees a frozen snapshot.
