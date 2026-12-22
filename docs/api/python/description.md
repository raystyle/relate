# Python — description

The product Python binding is the native extension in `surfaces/relate-python`.
Wheels publish to GitHub Releases and to PyPI as `relate-db` on tagged
releases via trusted publishing (`import relate`).

The bytes of a `.rl` bundle — a downloaded artifact, an HTTP response
body, an attachment — open without a filesystem round-trip through the
`relate.Database` class (ADR-0835): `Database.open_bytes(data)` loads the
bytes into an ephemeral read-only view (writes refuse exactly like a
read-only open; the bytes are released once the store is loaded), and
`Database.clone_from_bytes(data, dest)` publishes them into a new writable
store through the clone machinery — `relate.connect(dest)` then opens it
as an ordinary DB-API connection. Hosts that own their I/O hand the bytes
straight to the engine; no temp file, no lock, no residue to clean up.

The DB-API connection selects its session namespace at connect time
(`relate.connect(database=":memory:", namespace="neo4j")`) and switches it
between transactions with `Connection.set_namespace(name)`; the fixed
namespaces are `neo4j` and `system` (ADR-0117 §4).

Every native `QueryResult` also reports *its own* statement metadata
(ADR-0285): `result.namespace` is the statement's resolved namespace — the
`USE` target when the statement carries one, else the session namespace — and
`result.query_type` is the plan-time classification as its Neo4j Query API v2
wire code (`"r"`, `"w"`, `"rw"` or `"s"`), so a caller can tell reads from
writes and learn which namespace a `USE`-routed statement actually ran in.
Every result also carries `column_types` (ADR-0224) — one canonical
engine type name per column, stamped from the first row — which is the
source for `Cursor.description`'s PEP 249 `type_code` (no client-side type
inference: `STRING`/`BINARY` map to themselves, `INTEGER`/`FLOAT`/`BOOLEAN`
fold into `NUMBER`, `DATETIME`/`DATE`/`TIME` fold into `DATETIME`, and the
graph/spatial/list/map/duration names and `ANY` report `None`). And it
carries `notifications` (ADR-0363): the plan-time query-notification list,
empty on a plain run and populated by `EXPLAIN`/`PROFILE`, in the
engine-native shape (`code`, `gql_status`, `severity`, `category`, `title`,
`description`, `remedy`, plus `operator_id` on operator-scoped kinds). On a
`PROFILE` plan, an operator's `actual["rows"]` is `None` when the engine did
not count its rows (ADR-0866) and `0` when it counted none.

Result rows are `relate.Record`s — `dict`s with driver-style conveniences
(attribute access, `.data()`, `.keys()` in column order) — and cursors carry
the Neo4j driver's `Result` conveniences: `data()`, `fetch(n)`, `peek()`,
`single()` (raising `ResultNotSingleError`), `keys()`, `to_df()` for a
pandas DataFrame (optional `relate-db[pandas]` extra, ADR-0213) and
`to_arrow()` for a `pyarrow.Table` (optional `relate-db[arrow]`
extra — the dependency-light bulk path; `.to_pandas()` and
`pl.from_arrow()` both work on it). The wheel ships `py.typed`, so type
checkers and IDEs see the annotations.

`cursor.consume()` (ADR-0215) returns a `ResultSummary` — counters,
resolved namespace, query type, `plan_cache` outcome (LABS-1120:
`"hit-template"`, `"hit-raw-fastpath"`, `"replan"`, `"miss"`, or
`"bypassed"`), `elapsed_ms` — engine-reported wall-clock milliseconds for
the statement (ADR-0221) — its `parse_ms`/`plan_ms`/`execute_ms` phase
split (ADR-0491), which answers *where* a slow statement spends its time,
and `notifications` (ADR-0363). `Connection.classify(statement, parameters)`
(ADR-0773) returns that same summary for a statement planned **as sent**
and never executed — an access gate's classifier: a caller-typed
`PROFILE` classifies as the statement it wraps and leaves the graph
untouched, and a syntax error echoes the caller's own statement, caret
included. `cursor.graph()` (ADR-0214) extracts the result's graph entities — every
`Node`, `Relationship` and `Path` the rows carry, de-duplicated by id — as
a `relate.ResultGraph` (`nodes` / `relationships`, id-ordered). `Node`
and `Relationship` expose the driver-parity `element_id` and `items()`
members, so neo4j-viz-style consumers can map them directly. The
`element_id` is exactly Cypher's `elementId()` (`4:rl-id:n0`,
`5:rl-id:r0`), relationships carry their endpoints' too, so an id read
from a result finds the same entity again with `WHERE elementId(n) = $id`.

The binding carries the engine's facts rather than re-deriving them
(ADR-0502). Every error — the native `RelateNativeError` and the DB-API
exception it maps to — carries the engine's `neo4j_code`, `gql_status`,
`stage` and `retryable` flag, so a caller (or a driver-style retry loop) can
tell a retryable write-write conflict from a syntax error without parsing
messages. Writes return bookmarks: an auto-commit write's
`cursor.consume().bookmark` and an explicit transaction's
`Connection.commit()` are the engine's commit sequence (`relate:<n>`,
increasing per store). Durations arrive as `relate.Duration` — months,
days, seconds and nanoseconds, exactly as Cypher keeps them, so `PT36H` and
`P1DT12H` stay different values — and vectors as `relate.Vector`, at
every depth, both binding back as parameters without loss.

Temporal results keep the engine's precision. Values that a stdlib type carries
losslessly still arrive as one (`datetime.date`, naive/aware `datetime`); a
value with sub-microsecond
nanoseconds or a named zone id (an IANA region or `UTC`) arrives as
`relate.Temporal`, which
carries the engine's canonical rendering (`.text`, also `str()`), the
`.nanosecond`, `.zone_name` and `.offset_seconds` the stdlib type drops, and a
`.to_native()` escape hatch that returns the lossy stdlib equivalent. So a
command-line user and a Python user see the same instant, to the nanosecond and
with the same zone. A date or datetime with a year outside `1..=9999` (which
`datetime` cannot hold) arrives as its canonical ISO string.

For quick visual exploration, the optional `relate.viz` module builds a
`neo4j_viz.VisualizationGraph` directly from a query result's graph elements —
nodes, relationships, and paths (`to_visualization_graph`); neo4j-viz itself
stays an optional dependency, with a helpful `ImportError` when it is absent.

Query parameters (ADR-0219) cover the Python types an application actually
holds: beyond the scalars, temporals, lists and nested dicts, `uuid.UUID`
binds the UUID kind and queries return `uuid.UUID` back (ADR-0747), `bytes`/`bytearray` (the PEP 249 `Binary`
constructor) bind the byte array and come back as `bytes` (ADR-0915; it is storable as a property), tuples convert like lists, and
returned maps keep their key order. Points are explicit-only — a plain dict
with `srid` and coordinate keys is an ordinary map, never silently
reinterpreted; build a point with `relate.Point(...)` or `point($coords)`.
Parameter-shape mistakes (a non-dict `params`, a non-string key) raise
`relate.ProgrammingError` with wording that says so.

A host that runs stored, user-supplied Cypher on a writable connection can
arm the engine's read access mode per statement (`execute(...,
read_only=True)`) or per transaction (`begin(read_only=True)`): a write is
refused at admission with the AccessMode error before any work is done
(ADR-0887), so the guarantee is the engine's, not a check of the statement
text. With a statement timeout it is the embedded contract for untrusted
stored queries.

A host that manages one store file per tenant guards the open itself
(ADR-0890): `connect(..., create="must_exist")` never creates — a
tenant with no store raises with `kind = "StoreNotFound"`, never an
empty store minted by the read — and `create="must_not_exist"` creates
only, so two concurrent first opens have exactly one winner (the loser
raises `kind = "StoreAlreadyExists"`). The default
`create="if_missing"` keeps today's adopt-or-create behavior; an
unknown value is a `ProgrammingError`.

An asyncio host calls the synchronous driver through one dedicated owner thread
per connection (`run_in_executor` on a single-thread executor); the driver
adds no async API, and the recipe is in the spec's
[Using the driver from asyncio](spec.md#using-the-driver-from-asyncio).
