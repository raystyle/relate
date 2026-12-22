# Python — spec

Package: `relate-db` on PyPI (import `relate`; PyO3 crate
`relate-python`). Not the deleted ctypes client.

```python
import relate
conn = relate.connect(":memory:")
conn.execute("RETURN 1 AS n")
```

`relate.connect(uri)` and `relate.Database(uri)` open
`relate::Database`. Pass `read_only=True` (`connect`, `Connection`, and
`Database`) to load once and refuse writes and checkpoints (ADR-0136) — a
missing store is an error; the default stays writable and creates a missing
store at open. A read-only open is a frozen snapshot: it loads once and does not see commits a writer makes afterwards, and this client has no live (follow) mode — only the Rust engine and the CLI do. A long-lived reader reopens for a fresh view, or queries a `relate serve --read-only=live` process, which tails the writer's WAL. A native **directory** store admits one writer plus any
number of `read_only=True` readers in other processes; a single-file
**`.rl`** bundle admits one process at a time (ADR-0136), so a read-only open
beside a live writer raises `OperationalError` (kind `StorageError`, message
`storage locked: <path>`, not retryable; REL8-93) and succeeds
only once the writer closes — use a directory store when a reader must run
beside a long-lived writer. Pass `preview="name[,name]"` (`connect`, `Connection`, and
`Database`; keyword-only) for the typed preview opt-in (ADR-0719) — the
same grammar as `RELATE_PREVIEW`, unioned once at the open with the
variable and the store-committed `relate.yaml` `preview:` list (for a
`.rl` bundle, its in-band copy: a writable open imports a `relate.yaml`
beside the bundle and renames it `relate.loaded.yaml`; `read_only=True`
ignores it); an unknown preview feature name emits a warning on stderr and is
ignored while valid names still take effect (ADR-0931), and the opt-in survives `reset()`. `SHOW SETTINGS` reports the resolved
rows (`relate.preview.<name>`, enabled features only).

Pass `create="if_missing" | "must_exist" | "must_not_exist"` (`connect`,
`Connection`, and `Database`; keyword-only, default `"if_missing"`) for
the create-mode choice (ADR-0890): `"must_exist"` never creates — a
missing store raises `OperationalError` with `kind` `"StoreNotFound"`
(never an empty store minted by the read), and a zero-length `.rl`
file raises the invalid-store-file refusal (kind `StorageError`,
message `not a Relate .rl bundle (missing magic MDBCLB01)`);
`"must_not_exist"` creates only — an existing store raises
`OperationalError` with `kind` `"StoreAlreadyExists"`, and of
concurrent first opens exactly one wins. The read-only open treats
`"must_exist"` like the default and refuses `"must_not_exist"` as a
contradiction (`SemanticError`); `":memory:"` is never preexisting
(`"must_exist"` raises `StoreNotFound`, `"must_not_exist"` succeeds).
An unknown value is a `ProgrammingError`. The choice is the
construction's alone: `reset()` reopens the store that now exists,
with the default create mode. The `StoreAlreadyExists` kind is also what a
`clone_from_bytes` onto an existing destination raises (ADR-0890
decision 3: the kind token moves from `StorageError`, message text
unchanged).
`reset`, `flush`, and dropping a read-only handle skip checkpoint; `close()` takes the
ADR-0646 close shape, so a writable open + close with nothing pending writes no byte.
A write statement on a read-only connection raises `WriteOnReadOnlyAccessDatabase` at the
statement, in auto-commit and inside an explicit transaction alike (the refusal fails that transaction: roll it back).

A folder store that names its codec in `relate.yaml` (`folder.codec: lines`,
or `{name: lines, version: '^1.2', sha256: '<64 hex digits>'}`; ADR-0834)
opens with no codec argument: importing `relate` registers the folder codec
extensions installed on the machine (`kind: codec` packages under
`$XDG_CONFIG_HOME/relate/extensions/`, else `~/.config/relate/extensions/` —
where `relate extension install` puts them; the directory is resolved once,
at import, so a later change to the environment moves nothing) as the
process's codec provider, and the open resolves the name the store declares, else the one
its `.relate/` sidecar records. The store names a codec, it never supplies
one: only an installed package runs. A codec no installed package declares
raises `RelateNativeError` (`folder codec 'F' is not available`, kind
`StorageError`); an installed package outside the store's pin — its version
misses the requirement, or its executable's SHA-256 (checked before every
spawn) is another — raises `folder codec 'F' does not match the store's pin:
…`. Both refuse before the folder is touched. A broken installed extension
of another kind never blocks an open. `markdown` is built in and needs no
package.
Empty directories honor `RELATE_SNAPSHOT_FORMAT`.
See the user book [Python Library](../../reference/python-library.md).

## Opening from `.rl` bundle bytes (ADR-0835)

`relate.Database.open_bytes(data, namespace="neo4j", preview=None)` is the
ephemeral grammar: `data` (`bytes` or `bytearray` — anything else is a
`TypeError`) holds the exact contents of a `.rl` single-file bundle — a
downloaded artifact, an HTTP response body, an attachment — opened in
memory through the same container validation a `.rl` path open runs, with
no host file, no lock and no filesystem touch. The snapshot loads and any
in-bundle WAL past the checkpoint replays. The handle is read-only by
construction: a write raises the engine's `WriteOnReadOnlyAccessDatabase`
refusal (mapped to `OperationalError`), `flush` is a no-op, and there is
no mode to ask for. The store's committed `relate.yaml` resolves in-band
from the bytes alone; `preview` is the typed opt-in (ADR-0719), the same
union as the path open. `reset()` raises `NotSupportedError` — the bytes
are released once the load completes, so there is no source to reopen; the
view itself stays usable after the refusal. The bytes are untrusted input
treated exactly as a downloaded file's bytes: a malformed container
raises the engine's storage error (`not a Relate .rl bundle`, `truncated
.rl superblock` — kind `StorageError`), never an empty database.

`relate.Database.clone_from_bytes(data, dest, to_snapshot_format=None)` is
the durable-target grammar: the bytes open in memory as the clone's frozen
source — read-only, WAL replayed, container and committed config
validated — and publish through `clone`'s machinery. `dest` follows the
clone contract: suffix-inferred format (`.rl` = bundle, anything else a
directory), exclusive create (`destination already exists` on a taken
path; a failure removes what it created), the source codec kept unless
`to_snapshot_format` names another (an unknown name raises the engine's
`unknown snapshot codec` storage error before the destination is
created). `:memory:` is refused on `dest`. The clone opens nothing —
open `dest` with `relate.connect(dest)` / `Database(dest)` for the
writable store. A refused source never creates the destination, and the
bytes never receive a host path.

Example: [`examples/bundle_bytes.py`](examples/bundle_bytes.py).

## Experimental storage preview (ADR-0703)

The Vortex columnar property store (ADR-0665) is experimental: an
alternative storage representation behind the engine's property-store
seam — point reads and the equality and aggregate lookups route to it,
writes publish through its delta overlay; answers, the Cypher dialect and
the checkpoint format are unchanged. The binding has no per-open switch;
set the environment spelling before the **first** open:

```python
import os
os.environ["RELATE_PREVIEW"] = "vortex-store"
```

`RELATE_PREVIEW` is process-global and read once, so **every**
`relate.connect` / `relate.Database` in that process attaches the store,
not one open. It needs a build with the `vortex-store` cargo feature
enabled (the default builds do not carry it); any opt-in on another build
fails the open with `vortex property store is not compiled into this build
(enable the "vortex-store" cargo feature)`, never silently ignored. A typed
per-open opt-in is a recorded follow-up. See ADR-0703.

## Parameters (ADR-0219)

`Database.execute` / `execute_arrow` (and the DB-API `Connection.execute` /
`Cursor.execute` / `executemany` layered on them) take `params` as a `dict`
with string keys, referenced as `$name` in the query. Value conversion:

| Python | Cypher value |
| --- | --- |
| `None`, `bool`, `int`, `float`, `str` | `NULL`, `BOOLEAN`, `INTEGER` (64-bit; larger raises), `FLOAT`, `STRING` |
| `datetime.datetime` / `date` / `time` / `timedelta` | the matching temporal value (`timedelta` normalizes hours into days itself: `timedelta(hours=36)` binds as `P1DT12H`) |
| `relate.Duration` | `DURATION`, losslessly — months, days, seconds and nanoseconds as given (ADR-0502 §1) |
| `relate.Vector` (as returned by a query) | `VECTOR`, unchanged |
| `uuid.UUID` | the `UUID` kind, parsed from its canonical text (ADR-0747) — and results return `uuid.UUID` |
| `bytes`, `bytearray` (incl. the PEP 249 `Binary` constructor) | the byte array (ADR-0915), storable as a node or relationship property; a Python `bytes` inside a list is refused as a property |
| `list`, `tuple` | `LIST` (nested values convert recursively) |
| `dict` | `MAP` — always; see points below |
| `relate.Point` | `POINT` |

Points are explicit-only: a plain dict with `srid`/`x`/`y` (or
`longitude`/`latitude`) keys is an ordinary `MAP`, never silently
reinterpreted as a point. Build a point with `relate.Point(srid, x, y)`
(the shape returned points already have) or in Cypher via `point($coords)`.
Points compare by SRID and coordinates, and `hash()` agrees with `==` (`-0.0`
and `0.0` hash alike), so a `Point` works as a dict key or set member.

Returned maps keep the engine's key order: the converter walks the engine's
ordered map and inserts into the Python `dict` in that order (dicts are
insertion-ordered).

### Returned durations (ADR-0502 §1)

Every returned duration — at every depth: a column, a list or map element, an
entity property — is a `relate.Duration`, never a `datetime.timedelta`
(which would merge `PT36H` into `P1DT12H`, drop months and floor
nanoseconds) and never a string.

| Member | Meaning |
| --- | --- |
| `Duration(months=0, days=0, seconds=0, nanoseconds=0)` | constructor (every argument an `int`); binds as a parameter without loss |
| `.months` / `.days` / `.seconds` / `.nanoseconds` | the engine's four components, as the engine keeps them (`PT36H` is `seconds=129600`; `P1DT12H` is `days=1, seconds=43200`) |
| `str()` | the engine's ISO-8601 rendering (`P1Y2M3DT4.000000005S`) |
| `==` / `hash()` | the engine's `=`: months and days compare as-is, seconds and nanoseconds as their combined total — `PT36H != P1DT12H`, `Duration(seconds=1, nanoseconds=500_000_000) == Duration(nanoseconds=1_500_000_000)` |
| `.to_timedelta()` | the explicit lossy projection; raises `ValueError` when the duration has months, sub-microsecond nanoseconds, or lies outside `timedelta`'s ±999 999 999-day range |

### Returned vectors (ADR-0502 §1)

Every returned `VECTOR` — at every depth — is a `relate.Vector`, never a
dict:

| Member | Meaning |
| --- | --- |
| `.coordinate_type` | the canonical coordinate-type name: `INTEGER8`, `INTEGER16`, `INTEGER32`, `INTEGER`, `FLOAT16`, `BFLOAT16`, `FLOAT32` or `FLOAT` |
| `.dimension` / `len()` | the coordinate count |
| `.values` | the coordinates as a new list — `int`s for the integer kinds, `float`s otherwise |
| `str()` | the engine's rendering (`vector([1.0, 2.0], 2, FLOAT32 NOT NULL)`) |
| `==` | equal coordinate type and coordinates |
| `hash()` | consistent with `==` — equal vectors hash equal, so a `Vector` works as a dict key or set member |

A returned `Vector` binds back as a parameter unchanged. `Vector` has no
Python constructor: build a new vector in Cypher, e.g.
`vector($values, 3, FLOAT32)` — the engine's constructor owns coordinate
validation (range, precision narrowing). Omitting the coordinate type,
`vector($values, 3)`, stores the default FLOAT16 kind (ADR-0822) and rounds
each coordinate at ingest.

### Returned temporal values

Temporal results keep the engine's full fidelity. A value arrives as its stdlib
type whenever that type carries it losslessly:

| Engine value | Python |
| --- | --- |
| `DATE` | `datetime.date` |
| `LOCAL_TIME` / `TIME` | `datetime.time` (aware when the value has an offset) |
| `LOCAL_DATETIME` | naive `datetime.datetime` |
| `DATETIME` with an offset only | aware `datetime.datetime` with a fixed offset |
| `DURATION` | `relate.Duration`, always (see above) |

Otherwise — sub-microsecond nanoseconds (stdlib temporals hold whole
microseconds), or a named zone id, a tz-database region (`Europe/Berlin`, or a single-word name such as `Japan`) or a `UTC`/`GMT`-prefixed
zone such as `UTC` (stdlib `datetime` holds a fixed offset only) — the
value arrives as `relate.Temporal`:

| Member | Meaning |
| --- | --- |
| `.text` | the engine's canonical ISO-8601 rendering, verbatim; also what `str()` returns |
| `.kind` | the engine's kind name: `"datetime"`, `"localdatetime"` or `"time"` |
| `.nanosecond` | sub-second nanoseconds, 0–999 999 999 |
| `.zone_name` | the named-zone id (e.g. `"Europe/Stockholm"`, `"UTC"`), or `None` |
| `.offset_seconds` | the UTC offset in seconds, or `None` for an offset-free value |
| `.to_native()` | the stdlib value, floored to microseconds and (for a named zone) reduced to its offset — the lossy projection this type exists to avoid |

`repr()` shows the kind and the canonical text; `==` and `hash()` use the
canonical text, which is the engine's own equality for these kinds (a named
zone never equals the offset it denotes, while `Z` equals `+00:00` — both
render `Z`). `Temporal` is a result type: to pass a temporal as a parameter,
use the stdlib types above.

**Leap seconds.** Python's `datetime` has no second 60, and the engine never
produces one: `time('23:59:60')`, a `second: 60` component map and a
`nanosecond` of 1 000 000 000 or more are all rejected, as Neo4j rejects them,
so a result never carries a leap second. A value that did carry one (chrono's
encoding: second 59 with a fraction of one second or more) would convert to
its stdlib type clamped to `23:59:59.999999` when its nanoseconds are a whole
number of microseconds; this guard is not reachable from a statement.

A `DATE`, `LOCAL_DATETIME` or `DATETIME` whose year lies outside the stdlib's
`1..=9999` (year 0, negative years, and far years such as `+10000-01-01`, up
to the engine's ±999999999) arrives as a `str`: the engine's canonical
ISO-8601 rendering, signed beyond four digits (`"+10000-01-01"`). One rule
covers every such year, whether or not the engine's date library holds it.

```python
import relate

conn = relate.connect(":memory:")
row = conn.execute(
    "RETURN datetime('2015-06-01T12:34:56.123456789Z') AS instant,"
    "       datetime('2020-10-25T02:30+02:00[Europe/Stockholm]') AS zoned"
).single()
row["instant"].text        # '2015-06-01T12:34:56.123456789Z'
row["instant"].nanosecond  # 123456789
row["zoned"].zone_name     # 'Europe/Stockholm'
row["zoned"].offset_seconds  # 7200
```

Parameter-shape errors are DB-API-worded and arrive as
`relate.ProgrammingError`: a non-dict `params` raises "query parameters
must be a dict …" and a non-string key (at any nesting level) raises "…
keys must be strings …" naming the offending Python type. An unconvertible
value type is also a `ProgrammingError`; an out-of-range `int` is a
`DataError`; a `str` containing a lone surrogate (e.g. from `os.fsdecode`
on non-UTF-8 bytes) raises `UnicodeEncodeError`, whether passed as a
value, map key, or parameter name.

Every parameter a statement references must be in `params` (`None` is a
valid value). A missing one fails the statement before it runs — it is
never bound as `NULL` — with `ProgrammingError` (native `kind` and
`tck_class` `ParameterMissing`, `neo4j_code`
`Neo.ClientError.Statement.ParameterMissing`, `gql_status` `42N02`) and the
message `semantic error: ParameterMissing: Expected parameter(s): <names>`
(ADR-0308).

## Session namespace (ADR-0117 §4)

`relate.connect(database=":memory:", namespace="neo4j")` and
`relate.Connection(database, namespace=...)` select the session namespace
the connection's statements run in when they carry no `USE` clause:
`"neo4j"` (default) or `"system"`, matched case-insensitively. Any other
name fails with `OperationalError` whose message ends with `Graph not found:
<name>` (ADR-0146).

- `Connection.namespace` — read-only property returning the current session
  namespace.
- `Connection.set_namespace(name)` — change the session namespace between
  transactions. With a transaction open it fails with
  `Cannot change the namespace while a transaction is open.`
  (`OperationalError`).

## Memory charge (ADR-0042)

- `Connection.memory_usage() -> MemoryUsage` — the engine's logical memory
  charge, a `(used, limit)` named tuple of `int` bytes and `Optional[int]`.
  `used` is the live graph plus index logical size across every namespace
  (ADR-0042: a string or vector payload is a 16-byte header plus its
  bytes, so a FLOAT32 vector of `d` coordinates is `16 + 4·d`, FLOAT16 is
  `16 + 2·d`); it is the meter `RELATE_LOGICAL_GRAPH_SIZE_LIMIT` is enforced
  on, not process RSS — it leaves out allocator slack, the transient load
  peak and scan accelerators. `limit` is that configured cap, `None` when
  unlimited.
- A closed connection raises `ProgrammingError`; a poisoned or fenced store
  raises `OperationalError`. The value is the same number as the Rust
  `Database::memory_usage`.

```python
conn = relate.connect(":memory:")
before = conn.memory_usage().used
conn.execute("CREATE (:Doc {e: vector([1.0, 2.0, 3.0, 4.0], 4, FLOAT32)})")
used, limit = conn.memory_usage()
assert used > before and limit is None
```

## Cancel (ADR-0906)

- `Connection.cancel()` — end the statement running on the connection at its
  next poll. The one connection method callable from any thread: it takes no
  connection lock and skips the thread-affinity check (every other method
  still raises `ProgrammingError` off the opening thread). The cancelled
  statement raises `OperationalError` with the message `query cancelled`; the
  connection stays usable. A cancel with no statement running is dropped, not
  queued, so a late cancel never aborts the next statement: a caller that must
  be sure repeats it until the statement returns. A no-op after `close()`. In
  an open transaction a cancelled statement fails the transaction
  (`rollback()` ends it), as a timed-out one does. The engine releases the GIL
  while a statement runs, so a second thread can call `cancel()` meanwhile.

```python
import threading, time
done = threading.Event()
def canceller():
    while not done.is_set():
        conn.cancel()
        time.sleep(0.01)
threading.Thread(target=canceller).start()
try:
    conn.cursor().execute("UNWIND range(1, 10000000000) AS x RETURN count(x)")
except relate.OperationalError as e:
    print(e)                       # query cancelled
finally:
    done.set()
```

## Statement timeout (ADR-0692)

The budget bounds the whole statement, planning included: a statement still being parsed, bound or planned when the deadline passes (or a host cancel arrives) is stopped the same way and returns the same error, not only one that is executing (ADR-0979).

- `Connection.statement_timeout` — the per-statement budget in seconds
  (`float`, or `None`, the default: no bound — the embedded library applies
  no default). Assigning `None` or `0` clears it; a negative or non-finite
  value raises `ValueError`, a non-number `TypeError`.
- A statement still running past its budget is cancelled and raises
  `OperationalError` with the message `query timed out after <N>s`
  (`<N>ms` when not a whole second); the exception's `kind` is
  `StatementTimeout`. The connection stays usable. Inside
  `CALL { … } IN TRANSACTIONS` the budget covers all batches: the in-flight
  batch is rolled back, committed batches stay.

```python
conn = relate.connect(":memory:")
conn.statement_timeout = 0.2
try:
    conn.cursor().execute("UNWIND range(1, 2000000000) AS x RETURN count(x)")
except relate.OperationalError as e:
    print(e)                       # query timed out after 200ms
conn.statement_timeout = None      # clear; the connection is still usable
```

The parameter is named `namespace`, not `database`, because `database` already
names the store path.

## Read-only statements and transactions (ADR-0887)

A host that runs stored, user-supplied Cypher on a writable connection arms
the engine's read access mode ([ADR-0742](../../adr/0742-bolt-read-access-mode.md))
for one statement or one transaction:

- `Connection.execute(query, params=None, *, read_only=False)` and
  `Cursor.execute(query, params=None, *, read_only=False)` — with
  `read_only=True` the statement runs under the read access mode for this
  call alone. The flag is keyword-only; the connection's own mode is
  restored on every exit, so it cannot leak into the next statement.
- `Connection.begin(*, read_only=False)` — opens a transaction now, in either
  autocommit mode, until `commit()` / `rollback()` ends it. With
  `read_only=True` every statement of the transaction runs under the read
  access mode. A transaction already open raises `OperationalError`.
- A statement that would change the graph or the catalog is refused at
  admission, before any work is done, with `OperationalError` (message
  `Writing in read access mode not allowed. Attempted write to <database>`;
  the exception's `kind` is `AccessMode`; Neo4j code
  `Neo.ClientError.Statement.AccessMode`, GQLSTATUS 42N02). Nothing is
  written. The refusal inside a transaction fails it like any statement
  error: `rollback()` ends it.
- Coverage is the engine's plan gate, not a statement-text check: a writing
  `CALL { … }` body, a schema statement, a writes-flagged built-in
  (`db.createLabel`, the `db.ontology.*` writers) and `db.checkpoint` are
  refused, and so is an `EXPLAIN` of a write; reads, a read-only
  `CALL { … }`, `SHOW` and an `EXPLAIN` of a read run.
- Arming narrows and never widens: on a handle opened `read_only=True` a
  write is refused whether or not the statement is armed, and the flag has no
  `False`-means-write form that could lift a mode.

```python
conn = relate.connect(":memory:")
try:
    conn.execute("CREATE (:Note {text: $t})", {"t": "x"}, read_only=True)
except relate.OperationalError as e:
    print(e.kind)                  # AccessMode — nothing was written
conn.begin(read_only=True)
assert conn.execute("MATCH (n:Note) RETURN count(n) AS n").fetchone()["n"] == 0
conn.rollback()
```

Running untrusted stored queries is three knobs together: `read_only=True`
(or a read-only transaction), a [statement timeout](#statement-timeout-adr-0692)
(`Connection.statement_timeout`) and a row bound the host applies itself (a
`LIMIT`, or how it consumes the cursor). The open-level `read_only=True`
connection is a different guarantee: a separate snapshot handle that never
writes.

## Safety limits

`relate.connect()` takes no limit keyword arguments. The engine's safety
limits are read from the process environment when the connection opens, so
set the variable **before** `relate.connect(...)`; a connection keeps the
values it opened with, and a later change affects only connections opened
after it.

| Limit | Environment variable | Default | Value |
| --- | --- | --- | --- |
| Largest value one expression builds (`range`, `collect`, a comprehension, a materialized `UNWIND`) | `RELATE_EXPRESSION_MEMORY_LIMIT` | 256 MiB | bytes, `mb`/`mib`/`gb`/`gib` suffix, or `none`/`0` for no cap |
| Largest explicit hop bound (`*1..N`, `{1,N}`) | `RELATE_MAX_TRAVERSAL_DEPTH` | 500 | 1 to 10000 |
| Live graph + index bytes | `RELATE_LOGICAL_GRAPH_SIZE_LIMIT` | unlimited | bytes or size suffix |
| Concurrent query workspace pool | `RELATE_CONCURRENT_LOGICAL_WORKSPACE_LIMIT` | admission off | bytes or size suffix |
| Statement run time | `Connection.statement_timeout` (above) | none | seconds |

A refusal from the engine names the CLI spelling of the knob
(`--expression-memory-limit`, `--max-traversal-depth`); from Python, set the
environment variable in the table instead. The refusals surface as
`DataError` (expression memory), `ProgrammingError` (traversal depth, a
syntax error raised before the statement runs) and `OperationalError`
(`NestedEvaluationBudgetExceeded`). The per-statement budget of 1 000 000
nested evaluations (`CALL`, `FOREACH`, filtered `EXISTS`/`COUNT` subqueries)
has no setting on any surface. See
[Limitations](../../limitations.md#setting-limits-per-surface) for the
cross-surface table, the defaults and what each limit counts.

```python
import os
os.environ["RELATE_EXPRESSION_MEMORY_LIMIT"] = "1gb"   # before connect()
conn = relate.connect(":memory:")
conn.execute("RETURN size(range(1, 9000000)) AS n")    # refused at the 256 MiB default
```

### Durability mode

The commit durability policy (`full`, `everysecond`, `snapshot`) is not a
`connect` argument either: set `RELATE_DURABILITY_MODE` before the open
(`os.environ["RELATE_DURABILITY_MODE"] = "everysecond"`); a value that is not
one of the three fails the open. It changes when a durable store's WAL is
fsync'd and has **no effect on `:memory:`**, which has no durable medium. See
[what each mode changes](../../guides/storage-engine.md#persistence-model).

## QueryResult metadata (ADR-0285)

The native `QueryResult` returned by `Database.execute()` carries these
metadata fields alongside `columns`, `data` and `stats` (namespace and
query type are construction-time stamps; `elapsed_ms` and its phase split
are stamped at the end of execution):

- `QueryResult.namespace` (`str`) — the statement's *resolved* namespace
  (ADR-0117 §7): the `USE` target when the statement carries a `USE` clause,
  else the session namespace. One of `"neo4j"` or `"system"`. This is per-statement: a `USE`-routed statement
  reports its target without changing the session namespace
  (`Connection.namespace`).
- `QueryResult.query_type` (`str`) — the statement's plan-time classification
  (ADR-0162) as its Neo4j Query API v2 wire code: `"r"` (read), `"w"` (a
  write with no returned columns), `"rw"` (a write with returned columns)
  or `"s"` (schema), the split per ADR-0332. EXPLAIN and PROFILE report
  the wrapped statement's type without executing it.
- `QueryResult.write_routed` (`bool`) — conservative write-routing flag
  (ADR-0937): `True` whenever the statement routes through the write engine,
  including constant-false dead writes and read-only `LOAD CSV` statements
  whose `query_type` is `"r"`. Check alongside `query_type` when enforcing
  read-only gates.
- `QueryResult.bookmark` (`str | None`) — the statement's bookmark
  (ADR-0502 §7): an auto-commit write's position in the engine's commit
  sequence, spelled `relate:<n>` (ADR-0310), with `n` monotonic per
  store, so two sequential writes return increasing bookmarks. `None` when
  the statement committed nothing: a read, or any statement inside an
  explicit transaction — whose bookmark `Database.commit_transaction()` /
  `Connection.commit()` returns instead.
- `QueryResult.elapsed_ms` (`float`) — the engine-reported wall-clock
  milliseconds for the statement (ADR-0221): parse, plan and run, excluding
  client-side row handling.
- `QueryResult.parse_ms` / `QueryResult.plan_ms` / `QueryResult.execute_ms`
  (`float` each) — the statement's phase split (ADR-0491), three disjoint
  sub-windows of `elapsed_ms`, measured always-on by the engine (no PROFILE
  opt-in): `parse_ms` is the front-end parse and lowering, `plan_ms` the
  binding, logical planning and admission classification, `execute_ms` the
  dispatch — or the EXPLAIN plan render for an `EXPLAIN` statement. Their
  sum never exceeds `elapsed_ms` (the inter-stage gaps stay in the total
  alone); the total keeps its ADR-0221 meaning.
- `QueryResult.plan_cache` (`str`) — the statement's plan-cache outcome
  (LABS-1120): which ADR-0503 stage served the plan — `"hit-template"`
  (stage 2 parameterized template match), `"hit-raw-fastpath"` (stage 1 exact
  statement match), `"replan"` (an invalidation epoch moved or value statistics
  changed, so the entry replanned before serving), `"miss"` (no entry matched;
  original compile), or `"bypassed"` (cache not consulted: statement bypassed,
  reserved parameter prefix used, or uncacheable statement). Explains a hit's
  near-zero `parse_ms`.
- `QueryResult.column_types` (`list[str]`) — the engine-reported per-column
  type names (ADR-0224): one of the 18 canonical names (`STRING`, `INTEGER`,
  `FLOAT`, `BOOLEAN`, `NODE`, `RELATIONSHIP`, `PATH`, `LIST`, `MAP`, `POINT`,
  `DATETIME`, `DATE`, `TIME`, `DURATION`, `VECTOR`, `UUID`, `BINARY`, `ANY`),
  same length and order as `columns`, derived from the FIRST row; a column
  whose first-row value is `Null`, or a result with no rows, stamps `ANY`.
  The name describes the first row only — Cypher columns are heterogeneous.
  **Byte arrays (ADR-0915).** A byte array crosses as a Python `bytes` in both directions: `bytes`/`bytearray` parameters bind it and a result value holding one comes back as `bytes` (before ADR-0915 it was a `list` of `int` 0–255). Its column stamps `BINARY`; it stores as a node or relationship property, and a list holding one is the typed `TypeError`.
- `QueryResult.notifications` (`list[dict]`) — the query notifications
  derived with the plan tree (ADR-0363): `EXPLAIN` and `PROFILE` populate
  the list, a plain run leaves it empty except a schema statement that
  applied nothing (`CREATE … IF NOT EXISTS` over an existing object,
  `DROP … IF EXISTS` of a missing one; ADR-0876). Each entry carries the
  engine-native keys `code`, `gql_status`, `severity`, `category`,
  `title`, `description` and `remedy`, plus `operator_id` (the raising
  plan operator's id) on operator-scoped kinds. The list is deterministic:
  operator-scoped entries follow the plan's pre-order and identical
  `(kind, description)` pairs collapse to the first. There is no `position`
  key in this form.
- `QueryResult.plan` (`dict | None`) — the statement's structured plan as a
  `relate.plan/v1` document (LABS-370, ADR-0381), or `None` when the
  statement carried no plan (a plain run). The document is
  `{schema, profiled, statement, root}`: `schema` is the literal
  `"relate.plan/v1"`, `profiled` says whether the tree carries runtime
  metrics, `statement` is the echoed statement text (the `EXPLAIN`/`PROFILE`
  preamble removed), `statement_peak_working_set_bytes` (present on `PROFILE`
  when nonzero, ADR-0871: the peak live logical working set across the
  statement), and `root` is the operator tree — each node
  `{operator, details, identifiers, estimated_rows, estimate_provenance,
  actual, children, warnings}`. `actual` is `None` on an `EXPLAIN` tree and otherwise
  `{rows, time_ms, total_time_ms, db_hits, memory_bytes, expression_built_bytes,
  hops, neighbor_walks, node_reads, seek_ms, walk_ms, loops, batched,
  zone_skips, start}` — `rows` is `None` when the engine did not count the
  operator's rows (ADR-0866) and `0` when it counted none — plus
  `peak_working_set_bytes` when nonzero (ADR-0871: peak live logical working
  set retained by the operator above its entry baseline), plus `memo` only when a memo was probed on the
  operator (ADR-0654; see below), and `in_tx` only when the operator is a
  `CALL { … } IN TRANSACTIONS` whose arm ran batches (REL8-2047:
  `{batches, committed, rolled_back, peak_input_rows_bytes,
  peak_output_rows_bytes, peak_scratch_bytes, peak_wal_bytes}` — the batch
  counters and per-batch peaks), and the operator-specific counter groups,
  each only when its operator ran on the node: `vector_scan`
  (`{value_scan, companion, filter_first}`: the vector scans by the path that
  served each — the binary companion of ADR-0424 (approximate ids, exact
  scores, recall set by the expansion factor, ADR-0801), or the exact value
  sweep it declines to, so `{value_scan: 1, companion: 0}` says the companion
  declined; `filter_first` counts the sweeps the filter-first pre-filter
  served — the exact sweep's fused arm or the companion's survivor-mask
  arm, ADR-0892/ADR-0893/ADR-0894; the packed matrix was deleted, ADR-0786),
  `fulltext_scan` (`{postings_read, docs_scored, corpus_warm, corpus_built, corpus_cold,
  corpus_rebuilt, corpus_statement_built, corpus_delta, corpus_documents, build_enumerate_ms,
  build_read_tokenize_ms, build_assemble_ms}`, ADR-0897, ADR-0930: how the
  corpus was served — warm, built cold in the shared cache, rebuilt there after
  a write, or built by the statement (`corpus_built` is their derived sum), or
  `corpus_delta`: an exact-term hit ranked from the stale cached corpus plus the
  documents edited since it was built, no build (ADR-0973) — plus the documents those builds
  processed and their phase times in milliseconds, `0` when no build ran), `combine` (on a `COMBINE` operator: `{fused_entries,
  fused_bytes, sources}` where each `sources` entry is `{source, kind, index,
  candidates}` plus `vector_scan` for a vector source or `fulltext_scan` for a
  fulltext one — `source` is the dot-joined 0-based ordinal path, a nested
  `COMBINE`'s sources read `"1.0"`, `"1.1"`, and a nested combine's own entry
  carries no scan object; ADR-0897), `expand_into`
  (`{probes, reversed}`) and `hash_join`
  (`{build_rows, probe_rows, semi_mask_rejected}`)
  (`batched` says whether the operator ran the ADR-0468 batch
  scan/filter/project chain — `False` on every operator the chain
  declined; `zone_skips` counts that chain's filter's zone skips —
  conjunct-batch evaluations the chunk's derived per-column min/max
  provably replaced with the correct empty survivor set, `0` when it
  skipped nothing; `memo` is `{probes, hits, inserts, refused, bytes,
  disabled_count}` — the expression memos' counters summed over the
  operator's memos, `bytes` their table allocation (never part of
  `memory_bytes`), the key absent on an operator that used no memo, and
  the root's `memo` adds `kinds`, the memo type names `node-label` /
  `datetime`) where
  `start` is `{element, backward, reason}` (the walk's chosen
  start element index, its direction, and why: `bound-pivot`, `cheapest`,
  `seek-anchored` or `index-0`). `seek_ms`/`walk_ms` are the phase times
  (the candidate resolution and the relationship traversal each spent,
  inclusive of a multi-element pattern's nested phases — zero when the
  clause does no pattern work); `loops` is the input clause's rows (the
  operator ran once per input row; `None` at the root, the seed row). `warnings` are the engine's
  remedy-bearing notifications (ADR-0363) for that operator — the same
  entries as `QueryResult.notifications`, matched by operator id — so a
  warning carries its `code`, `severity` and `remedy` beside the operator
  that raised it. Every field is always present; an absent fact is `None`.

`Cursor.description`'s `type_code` comes from those engine-stamped names
(ADR-0224), mapped onto the PEP 249 type-comparison objects:
`STRING` → `relate.STRING`, `BINARY` → `relate.BINARY`,
`INTEGER`/`FLOAT`/`BOOLEAN` → `relate.NUMBER`, and
`DATETIME`/`DATE`/`TIME` → `relate.DATETIME`. Every other canonical
name — graph entities (`NODE`, `RELATIONSHIP`, `PATH`), spatial, list, map
and duration types, and `ANY` (the empty-result / `Null` stamp) — has no
DB-API counterpart and reports `None`. A pre-filled cursor (one constructed
directly with `columns`/`rows`, no statement executed) carries no engine
types and reports `None` for every column.

## Result rows and driver-style conveniences (ADR-0213)

Every row a `Cursor` yields — `fetchone` / `fetchmany` / `fetchall` /
iteration — is a `relate.Record`: a `dict` subclass, so the DB-API
contract (rows are mappings) is unchanged, with the Neo4j driver's row
conveniences on top: attribute access (`row.name`), `row.keys()` (column
order, not insertion order; a copy — mutating it never touches the row),
and `row.data()` (a plain-data copy, converted all the way down — see
below). Attribute access is read-only:
`row.name = x` raises `AttributeError`, like the driver's `Record`;
`row["name"] = x` still works because a `Record` is a `dict`.

`row.data()` follows the Neo4j driver's `Record.data()`: a `Node` becomes the
`dict` of its properties, a `Relationship` likewise, a `Path` a list that
alternates node property dicts with relationship types
(`[{"name": "a"}, "KNOWS", {"name": "b"}]`), and lists and maps are converted
recursively. Ids, labels and endpoints are not part of that form: use
`to_dict()` (below) to keep them. `Node.data()`, `Relationship.data()` and `Path.data()`
return the same forms on their own (a relationship alone yields only its
properties: it holds endpoint ids, not endpoint nodes). `Point`, `Duration`,
temporal and `Vector` values are returned unchanged. `data()` always returns
a copy, so mutating it never touches the row.

`row.to_dict()` is the lossless, JSON-ready counterpart (Relate-specific, not
in the driver): same recursion, but every graph value keeps its structure.

| Value | `to_dict()` shape |
| --- | --- |
| `Node` | `{"id", "element_id", "labels", "properties"}` |
| `Relationship` | `{"id", "element_id", "type", "start_node", "end_node", "start_node_element_id", "end_node_element_id", "properties"}` |
| `Path` | `{"nodes": [<node dict>, …], "relationships": [<relationship dict>, …]}` |

`dict(node)` and `dict(relationship)` (also `**node`) give just the property
dict, as in the Neo4j driver: a `Node` and a `Relationship` expose `keys()`,
`items()`, `[]` and `in` over their properties.

`Node.to_dict()`, `Relationship.to_dict()` and `Path.to_dict()` return the
same shapes on their own. Properties always sit under `"properties"`, so a
property named `id` or `type` never collides. `Point`, `Duration`, temporal
and `Vector` values are returned unchanged; every call returns a copy.

Cursor-level conveniences (same semantics as the driver's `Result`):

| Method | Behavior |
| --- | --- |
| `cursor.data()` | all remaining rows as `Record`s (consumes) |
| `cursor.fetch(n)` | alias of `fetchmany(n)` |
| `cursor.peek()` | the next row without advancing; `None` at the end |
| `cursor.single()` | the one remaining row; raises `ResultNotSingleError` (a `ProgrammingError`) on zero or more than one |
| `cursor.keys()` | alias of `.columns` |
| `cursor.to_df()` | remaining rows as a `pandas.DataFrame` (consumes); pandas is an optional extra — `pip install relate-db[pandas]` — and a missing install raises `ImportError` with that hint, like `relate.viz` |
| `cursor.to_arrow()` | remaining rows as a `pyarrow.Table` (consumes); pyarrow is an optional extra — `pip install relate-db[arrow]`; `.to_pandas()` and `pl.from_arrow()` both work on the result, so it is the dependency-light bulk-conversion path |
| `cursor.graph()` | the result's unique graph entities as a `ResultGraph` (ADR-0214) |
| `cursor.consume()` | discards remaining rows and returns a `ResultSummary` (ADR-0215) |

`to_df()` builds the frame from the already-materialized rows with pandas'
own from-rows constructor; `to_arrow()` does the same through
`pyarrow.Table.from_pylist` (an empty result keeps the column shape with
null-typed columns). Neither re-runs the query. For a single bulk conversion
of a large result use the native `Database.execute_arrow()` instead — it
returns Arrow IPC stream bytes (one serialized conversion from engine rows).

The package ships `py.typed` (PEP 561): type checkers and IDEs see the
binding's annotations in the installed wheel. It also bundles a library
skill ([library-skills.io](https://library-skills.io/)) at
`relate/.agents/skills/relate/SKILL.md` — an Agent Skills-format
guide to the package that `uvx library-skills` installs as a symlink for
AI agents; it rides along in the wheel and stays version-synced with the
package.

See [`examples/driver_ergonomics.py`](examples/driver_ergonomics.py).

## Result graph extraction (ADR-0214)

`cursor.graph()` returns a `relate.ResultGraph`:

- `nodes` — the unique `Node` entities in the result, ordered by id (immutable tuple)
- `relationships` — the unique `Relationship` entities, ordered by id (immutable tuple)
- `len(graph)` — node + relationship count

Every `Node`, `Relationship` and `Path` the rows carry — as a column value
or nested in a list, tuple, set or map — is collected, de-duplicated by
entity id (first occurrence wins). A path contributes all of its nodes and
relationships. Extraction walks **all** rows of the result: rows are
materialized at execute time, so the fetch position is irrelevant (the
driver's `Result.graph()` builds from consumed records — there is nothing
to consume here). A result with no graph entities returns an empty
`ResultGraph`, not an error. The same walk backs
`relate.viz.to_visualization_graph`, so the two cannot drift.

`Node` and `Relationship` also expose driver-parity members for
neo4j-viz-style consumers: `element_id` and `items()` (the property pairs).
`element_id` is exactly what Cypher `elementId()` returns for the entity
(ADR-0502 §6) — `4:rl-id:n<id>` for a node, `5:rl-id:r<id>` for a
relationship in the `neo4j` namespace — so
`WHERE elementId(n) = $id` round-trips and node 0 never collides with
relationship 0. A relationship also carries `start_node_element_id` /
`end_node_element_id`, its endpoints' `elementId()`. All three are always
strings: a namespace whose elements have no element ids (`system`) fails
the conversion with `RuntimeError: elements of this namespace have no
element ids` — the same refusal Cypher's `elementId()` itself gives —
rather than returning `None`. `Node.id`, `Relationship.id` and
`Relationship.start_node`/`end_node` remain the integer ids, with `r.start`
/ `r.end` as short aliases for edge-list-style consumers.

See [`examples/result_graph.py`](examples/result_graph.py).

## Result summary (ADR-0215)

`cursor.consume()` discards any remaining rows and returns a
`relate.ResultSummary`: `counters` (the 11 mutation counters, as on
`.stats`, with Neo4j's counting, ADR-0309: labels per node, one
`properties_set` per property write, schema DDL in the index and
constraint counters), `namespace` (resolved, ADR-0285), `query_type` (`r`/`w`/`rw`/`s`),
`write_routed` (`bool`, ADR-0937: conservative write-routing flag, `True` for writes, schema statements, constant-false dead writes, and read-only `LOAD CSV`),
`plan_cache` (LABS-1120: `"hit-template"`, `"hit-raw-fastpath"`, `"replan"`,
`"miss"`, or `"bypassed"`), `elapsed_ms` — the engine-reported wall-clock milliseconds for the
statement (ADR-0221): parse, plan and run, stamped once in the engine and
excluding client-side row handling — with its phase split
`parse_ms`/`plan_ms`/`execute_ms` (ADR-0491: the PARSE / PLAN / EXECUTE
sub-windows of the total, sum never exceeding `elapsed_ms`) — and
`notifications`, the same
engine-native list the native `QueryResult` carries (ADR-0363; empty on a
plain run, populated by `EXPLAIN`/`PROFILE`), and `plan`, the same
`relate.plan/v1` document the native `QueryResult.plan` carries
(`None` on a plain run), and `bookmark`, the same value as the native
`QueryResult.bookmark` (`relate:<n>` after an auto-commit write, else
`None`).
`consume()` is idempotent (a second call returns an equal summary).
`executemany` reports the final execution's summary.

The summary's properties are read-only. Its constructor is keyword-only —
every field above is passed by name (`counters=…`, `bookmark=…`), never as
a positional list; `consume()` is the usual source of a summary. The DB-API
`Cursor` does not
surface the native `QueryResult` itself; the summary carries its
statement metadata.

## Statement classification (ADR-0773)

`Connection.classify(statement, parameters=None)` plans a statement
**without executing it** and returns the `EXPLAIN` run's result shape as
a `ResultSummary` — the plan-derived `query_type`, the structured `plan`
and the plan-time `notifications`, no rows. The statement is classified
**as sent**: no `EXPLAIN` keyword is wrapped around the caller's text, so
a syntax error raises the same mapped exception `execute` reports for it
(the caller's own statement, caret at the caller's own column).
`parameters` binds exactly as `execute`'s, so the plan is the run's.
Nothing executes under any preamble: `classify("PROFILE CREATE (n)")`
answers query type `"w"` and leaves the graph untouched, and a
caller-typed `EXPLAIN` classifies its inner statement. Classification
never opens a transaction (with `autocommit` off, no transaction begins).

The native `Database.classify(query, params=None)` mirrors
`Database.execute` and returns the native `QueryResult` (its `columns`
and `data` empty, `query_type` / `plan` / `notifications` populated).

See [`examples/classify.py`](examples/classify.py).

## Threading

`relate.threadsafety` is 1: the module may be shared between threads, a
connection may not. A `Connection` (and the native `Database` it wraps) is
**thread-affine**: the opening thread is recorded and every engine access from
any other thread raises `ProgrammingError` (`kind = "WrongThread"`) — the
`sqlite3` behavior, catchable by `except Exception` / `except relate.Error`
where the previous design leaked a pyo3 `PanicException` (GH #352 / LABS-700).
The refusal is not fatal: the owning thread keeps the connection usable.

Dropping the last reference on a foreign thread is safe. `close()` refuses on a
foreign thread with the same typed error, leaving both `Connection.closed` and
the native `Database.closed` property `False` so the owning thread stays usable
and can close to release the writer lease. Deferred cleanup on a foreign-thread
drop — the native `Drop`-time checkpoint, the ADR-0646 close shape
(`checkpoint_if_pending`) — then runs from that thread; no unraisable exception
is emitted. The same holds at interpreter exit: a connection whose opening
thread has ended, still referenced when the interpreter finalizes, is released
silently — nothing is printed and the exit status is unchanged (GH #1803).

The GIL is released around queries (including introspection), transaction
control (`begin()`, `commit()`, `rollback()`), memory-usage reads, and store
open, clone, explicit checkpoints (`flush()` and `close()`), and teardown
at `close()` (GH #1017). Other Python threads can make progress during this
engine work, including the WAL sync in `commit()`. The connection itself
remains thread-affine. One connection per thread works for `:memory:`; a
second writable open of a file-backed store is refused by the writer lease
(ADR-0136), so a shared file store means one owning connection per process
(or a read-only handle beside a writer).

## Using the driver from asyncio

The driver has no async API; this is a recipe, not a surface. A connection is
thread-affine, so `asyncio.to_thread` / the loop's default executor (any worker
per call) fails with `WrongThread`. Own the connection on one dedicated thread
instead: a `ThreadPoolExecutor(max_workers=1)`, open the connection on it with
`loop.run_in_executor(executor, relate.connect, path)`, send every statement
and the final `close()` through the same executor, and `await` the results.
Tasks calling concurrently queue on the owner thread and run one statement at
a time. Because the query call releases the GIL (above), the event loop keeps
running while a statement executes. A second connection (for example a
read-only handle beside the writer, or a `:memory:` store) is a second
executor. See [`examples/asyncio_host.py`](examples/asyncio_host.py).

## Transactions and bookmarks (ADR-0502 §7)

Connections default to autocommit. With `connection.autocommit = False`, the
first statement opens a transaction and `Connection.commit()` ends it,
returning the transaction's bookmark — `relate:<n>`, the engine's commit
sequence, monotonic per store — or `None` when nothing was committed
(autocommit mode, no open transaction, or a transaction that wrote nothing).

A connection holds one transaction. Once it is open (`begin()`, or the first
statement with `autocommit = False`), every statement on that connection
runs inside it and `begin()` raises `OperationalError`. A failed statement
fails the transaction: every later statement and `commit()` is refused with
`transaction failed; rollback required` until `rollback()`. For concurrent
work open another connection on the same database (one per thread): it reads
only committed data and runs its own transactions.
The native `Database.commit_transaction()` returns the same value. An
auto-commit write's bookmark is on its result (`QueryResult.bookmark`,
`cursor.consume().bookmark`).

## Error classification (ADR-0502 §2)

Every engine failure carries the engine's own classification, from the one
source `relate::error_info` — the binding holds no kind-to-code table.
The attributes sit on the native `RelateNativeError` and are copied
verbatim onto the DB-API exception it maps to (`relate.Error` and every
subclass declare them):

| Attribute | Meaning |
| --- | --- |
| `kind` / `tck_class` | the binding vocabulary the DB-API mapping reads (below) |
| `neo4j_code` | the Neo4j status code, e.g. `Neo.ClientError.Statement.SyntaxError` (an internal failure carries the genericized `UnknownError` code, ADR-0260) |
| `gql_status` | the GQLSTATUS, e.g. `42N02` |
| `stage` | `"compile"` (the statement was rejected before any work), `"runtime"` (discovered while producing rows) or `"internal"` (not the statement's fault), ADR-0319 |
| `retryable` | `True` exactly when retrying the transaction can succeed — a write-write conflict, a retryable processing cap; `False` otherwise |
| `line` / `column` / `offset` | where the engine rejected the statement (ADR-0824): the 1-based line, the 1-based character column and the byte offset, statement-relative; `None` on an error with no source position. The message text is unchanged |

The four engine facts and the position are `None` on a failure the engine never classified: a
binding-level refusal (`WrongThread`, `ConnectionClosed`, an Arrow
conversion `InternalError`) or an error the Python layer raises itself (a
closed connection, a parameter-shape mistake).

```python
try:
    conn.execute("RETURN 1 +")
except relate.ProgrammingError as e:
    e.neo4j_code  # 'Neo.ClientError.Statement.SyntaxError'
    e.stage       # 'compile'
    e.retryable   # False
```

## Query input limits (ADR-0257)

Every statement passed to `Connection.execute` or `Cursor.execute` is subject to two hard input limits, enforced in the engine's parser before planning or execution:

- **Query text size: 4 MiB (4 194 304 bytes).** The cap counts the UTF-8 bytes of one statement's text and is checked before lexing: a text of exactly 4 194 304 bytes is accepted, 4 194 305 bytes is refused.
- **Nesting depth: 500.** Parser nesting (parenthesized expressions, list and map literals, `NOT` and unary-minus chains, function arguments, `CASE`, subqueries and similar) is capped at 500 levels; the front-end lowering boundary enforces the same cap again. The enclosing clause occupies levels of the 500, so the deepest nesting that is accepted depends on the construct and on the clauses around it (between 497 and 501 of the construct itself, for example 499 nested parentheses in `RETURN`), and one level more is refused.

A refused statement raises `relate.ProgrammingError` (the DB-API class for a syntax error) with `neo4j_code` `Neo.ClientError.Statement.SyntaxError`, `gql_status` `42N06`, `stage` `"compile"` and a message that names the exceeded limit. The process never aborts and the connection stays usable.

## Error mapping for namespace errors

The fixed-namespace error kinds map onto the DB-API tree as follows
(`relate.exceptions`):

| Native `kind` | DB-API class |
| --- | --- |
| `DatabaseNotFound` | `OperationalError` |
| `WriteOnReadOnlyAccessDatabase` | `OperationalError` |
| `UnsupportedAdministrationCommand` | `NotSupportedError` |
| `TransactionError` | `OperationalError` |

The binding-level thread-affinity refusal carries `kind = "WrongThread"` (no
TCK class) and maps to `ProgrammingError`.

The capacity family — the `--logical-graph-size-limit` graph cap, the
per-allocation expression cap (ADR-0463), and the per-record WAL
payload cap (256 MiB by default, `RELATE_WAL_PAYLOAD_LIMIT`, ADR-0494,
ADR-0650) — carries `kind = "MemoryLimitExceeded"` and
`tck_class = "ArgumentError"` and maps to `DataError`, the same DB-API
class for every capacity refusal. The WAL payload cap moved from the
`StorageError` kind to this memory-limit kind in ADR-0494, while no
external clients existed; its message names the WAL record and the cap.

## Visualization (`relate.viz`, optional)

`relate.viz.to_visualization_graph(result)` turns one query result into a `neo4j_viz.VisualizationGraph` for interactive rendering ([neo4j-viz docs](https://neo4j.com/docs/python-graph-visualization/current/)). `result` is anything whose rows are mappings: a DB-API `Cursor` from `connect()` (`fetchall()`), a native `QueryResult` (`.data`), or a plain iterable of dicts.

`neo4j_viz.neo4j.from_neo4j` accepts only real `neo4j` driver objects (`isinstance` checks), so a Relate cursor cannot be passed there directly; `to_visualization_graph` above is the supported path.

Every `Node`, `Relationship` and `Path` the result carries — as a top-level column value or nested inside a list or map — becomes part of the visualization; a path contributes all of its nodes and relationships, and entities are deduplicated by id. Following neo4j-viz's own Neo4j-driver integration:

- node captions default to the first of the `name` / `title` / `display_name` properties a node carries, falling back to `":".join(labels)`; pass `node_caption={"Question": "title", "Tag": "name", ...}` to map a label to its caption property (missing properties fall back per node; values are stringified);
- relationship captions stay the relationship `type`;
- every entity property is kept under `properties`, plus a `labels` entry on nodes and a `type` entry on relationships;
- nodes are colored by their labels with the Neo4j discrete palette when there are at most 12 distinct label sets.

**neo4j-viz is an optional dependency**, imported lazily by the call. When it is missing, the call raises `ImportError` with install instructions (`pip install neo4j-viz` — there is no `[notebook]` extra; the Jupyter deps are core since 1.11); nothing else in the package requires it. A result with no graph entities at all raises `ValueError` naming the expected shapes (`MATCH (a)-[r]->(b) RETURN a, r, b`).

The returned `VisualizationGraph` is styled and displayed with neo4j-viz's own methods: `render()` returns a standalone HTML document (right for exports and static viewers), `render_widget()` returns an interactive anywidget (right for JupyterLab, Notebook 7, VS Code and Colab; the VS Code and PyCharm widget rendering, and the Marimo page-restyle fix, landed in neo4j-viz 1.11.0). Use `neo4j-viz>=1.12.0` — 1.12 supports Python 3.15 and drops 3.10 (`Requires-Python >=3.11`); on 3.10 pip resolves 1.11, which this module also supports. `render()`'s standalone document does not paint inside JupyterLab's sandboxed HTML output iframe — in Jupyter, use `render_widget()`.

`relate.viz.render_html(vg, **kwargs)` is the multiple-renders-on-one-page fix for the standalone HTML: neo4j-viz's template ships each graph's data in a `<script id="neo4j-viz-data">` block and reads it back with `document.getElementById` — a page-global fixed id, so two `render()` outputs on one page (two notebook cells) both paint the first cell's graph. `render_html` renames the id and its lookup together per call, so every cell paints its own graph. Keyword arguments pass through to `vg.render()` (`initial_zoom`, `width`, `height`, ...).

## Examples

Runnable examples live in [`examples/`](examples/):
[`create_match.py`](examples/create_match.py),
[`parameters.py`](examples/parameters.py) (uuid, bytes, tuple, explicit
points, parameter errors),
[`transaction.py`](examples/transaction.py),
[`snapshot_json.py`](examples/snapshot_json.py),
[`namespace.py`](examples/namespace.py) (session namespace selection),
[`thread_affinity.py`](examples/thread_affinity.py) (thread affinity: the
typed cross-thread refusal, per-thread connections, foreign-thread drop),
[`result_metadata.py`](examples/result_metadata.py) (QueryResult `namespace` /
`query_type` and the query `notifications` list),
[`result_graph.py`](examples/result_graph.py) (`cursor.graph()` extraction),
[`memory_usage.py`](examples/memory_usage.py) (the logical memory charge),
[`engine_facts.py`](examples/engine_facts.py) (error classification,
bookmarks, lossless `Duration`, typed `Vector`, `elementId()` element ids),
[`temporal_fidelity.py`](examples/temporal_fidelity.py) (nanoseconds and
IANA zone names),
[`bundle_bytes.py`](examples/bundle_bytes.py) (the ephemeral and clone
bundle-bytes grammars, ADR-0835) and
[`visualization.py`](examples/visualization.py) (building a
`VisualizationGraph` from two queries; needs `neo4j-viz`).
