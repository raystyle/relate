# Python client: relate-db

## Install

```bash
pip install relate-db            # import relate
pip install 'relate-db[arrow]'   # + cursor.to_arrow()
pip install 'relate-db[pandas]'  # + cursor.to_df()
```

Python 3.9+; a PyO3 extension embedding the engine in-process — it does
not wrap the C ABI and needs no native library on a path. For an
unreleased version, build from a checkout with `make install-python`.

## Minimal usage

```python
import relate

conn = relate.connect(":memory:")     # or "./mydata" / "./task.rl"
cur = conn.execute("CREATE (p:Person {name: $name}) RETURN p", {"name": "Ada"})
p = cur.single()["p"]                    # a relate.Node
p.element_id                             # '4:rl-id:n0' == elementId(p)
cur.consume().bookmark                   # 'relate:1' — auto-commit write

conn.autocommit = False                  # explicit transaction
conn.execute("CREATE (:Person {name: 'Bob'})")
conn.commit()                            # 'relate:2' — its bookmark
conn.close()
```

Rows are `Record` dicts; `row.data()` converts nodes, relationships and paths
to plain dicts/lists (properties only, like the Neo4j driver); `row.to_dict()`
is the lossless JSON-ready form (ids, labels, type, endpoint ids, `properties`).
The cursor adds the Neo4j driver's `single()`,
`peek()`, `fetch(n)`, `data()`, `consume()` (a `ResultSummary`: counters,
resolved namespace, query type, `plan_cache` outcome, bookmark, timings,
notifications, plan) and `graph()`.

`.rl` bundle **bytes** open without a filesystem round-trip (ADR-0835) —
`relate.Database.open_bytes(data)` (`bytes`/`bytearray`, the exact
contents of a `.rl` file) is the ephemeral grammar: a read-only view, no
host file, no lock; writes refuse `WriteOnReadOnlyAccessDatabase`,
`reset()` raises `NotSupportedError` (the bytes are released once
loaded), and malformed bytes raise the engine's storage error (`not a
Relate .rl bundle`), never an empty database. The durable grammar,
`relate.Database.clone_from_bytes(data, dest, to_snapshot_format=None)`,
publishes the bytes into a new store at `dest` (`.rl` suffix = bundle,
else directory; refuse-if-exists; source codec kept unless transcoded) —
then `relate.connect(dest)` opens it writable.

Each `plan` node carries `estimated_rows` and `estimate_provenance`
(`measured`, `sampled`, `statistic` or `defaulted`; ADR-0708) — a `defaulted` estimate is
the planner's guess, not a measurement.

A `plan` tree for a seek-started `MATCH` nests display-only fused children
(ADR-0622): ordinary `children` entries, never executed operators, with no
rows/time/memory of their own (the parent's totals stand). A
`CALL { … }` (batched or plain) nests its body's operators the same way, and a
`WHEN … THEN … ELSE` conditional nests one subtree per branch (ADR-0681,
ADR-0901), marked by `body_of`: they run inside the parent operator, so they are
not executed operators either and carry no metrics of their own.

A PROFILE operator's `actual` carries a `memo` dict — `probes`, `hits`,
`inserts`, `refused`, `bytes`, `disabled_count` (and `kinds` on the root) —
only when an expression memo was probed on it (ADR-0654); `bytes` is the
memo tables' allocation, never part of `memory_bytes`. A vector `SEARCH`'s
scan operator carries `vector_scan` — `{value_scan, companion, filter_first}` —
saying which path served it (`value_scan: 1` means the companion declined to the
exact sweep; `companion: 1` is the binary companion, ADR-0424) and, beside the
sweep, whether the filter-first pre-filter engaged (`filter_first: 1`, ADR-0894; the exact sweep's arm or the companion's survivor-mask arm, ADR-0893;
EXPLAIN marks an eligible filtered search `filter-first: eligible`);
`fulltext_scan` — `{postings_read, docs_scored, corpus_warm, corpus_built, corpus_cold,
corpus_rebuilt, corpus_statement_built, corpus_delta, corpus_documents, build_enumerate_ms,
build_read_tokenize_ms, build_assemble_ms}` — is the fulltext twin (ADR-0897):
`corpus_built` is the derived sum of the three build outcomes; `corpus_cold` / `corpus_rebuilt` / `corpus_statement_built` say whether the
corpus was built in the shared cache for the first time, rebuilt after a write,
or built by the statement, `corpus_delta` counts an exact-term hit ranked from
the stale cached corpus plus the edited documents (no build, ADR-0973), the
`build_*_ms` times say where a build went, and all are `0` on a warm serve
(ADR-0930). A `COMBINE` operator also carries `combine` —
`{fused_entries, fused_bytes, sources}`, one `{source, kind, index, candidates}`
entry per source (`source` is the dot-joined 0-based path, `"1.0"` inside a
nested `COMBINE`) plus that source's own `vector_scan` or `fulltext_scan`, so
two vector sources are told apart by the path that served each; EXPLAIN marks a
filter-first-eligible vector source `(filter-first: eligible)` inside the
`COMBINE (…)` details.
`expand_into` and `hash_join` appear the same way, only when that operator ran.

## Gotchas

- **A folder store that names its codec opens with no codec argument** —
  `relate.yaml` `folder.codec: lines` (or `{name, version, sha256}`):
  importing `relate` registers the installed `kind: codec` extensions
  (`relate extension install`) as the codec provider. An uninstalled codec
  raises `folder codec 'F' is not available`; a package outside the pin
  (version, or executable SHA-256) raises `… does not match the store's
  pin`. The store never supplies a codec; only installed packages run.
- **PROFILE `actual["rows"]` can be `None`:** the engine did not count the operator's rows (a fold with no tally, ADR-0866).

- **One transaction per connection** — once a transaction is open (`begin()`, or the first statement with `autocommit = False`) every statement on the connection runs inside it, and a second `begin()` raises `OperationalError`. A failed statement fails the
  transaction (every later statement and commit is refused with
  `transaction failed; rollback required` until rollback). Concurrent work, or
  a read that must not join the transaction, goes on another connection on the same database (one per thread): it reads only
  committed data and runs its own transactions.
- **Errors carry the engine's classification** — every `relate.Error`
  (and the native `RelateNativeError`) has `neo4j_code`, `gql_status`,
  `stage` (`compile`/`runtime`/`internal`) and `retryable`, from the
  engine's one source. Retry a transaction only when `e.retryable` is true
  (a write-write conflict); all four are `None` on a binding-level misuse
  (closed connection, wrong thread). A statement rejected at a source
  position also sets `line`, `column` and `offset` (1-based line and
  column, byte offset; `None` otherwise) — read them, never parse the
  message.
- **Byte arrays are `bytes`** (ADR-0915) — `bytes`/`bytearray`/`relate.Binary` parameters bind the engine's byte array and results hold `bytes` (not a `list` of `int`, as before); it stores as a node or relationship property, a list holding one is refused.
- **Durations are `relate.Duration`, never `timedelta`** — months,
  days, seconds and nanoseconds as Cypher keeps them, so `PT36H !=
  P1DT12H`; `.to_timedelta()` is the explicit lossy projection. Bind
  `relate.Duration(months=1)` for a month duration.
- **Years outside 1..=9999 arrive as `str`** — a date or datetime with year
  0, a negative year or a far year (`date('+10000-01-01')`) cannot be a
  `datetime`; it crosses as the engine's ISO text (`"+10000-01-01"`).
- **Vectors are `relate.Vector`** at every depth (`.coordinate_type`,
  `.dimension`, `.values`), never a dict; build new ones in Cypher with
  `vector($list, 3)` (default FLOAT16, coordinates round at ingest) or
  `vector($list, 3, FLOAT32)` (exact).
- **Element ids are Cypher's `elementId()`** — `4:rl-id:n<id>` /
  `5:rl-id:r<id>`; relationships add `start_node_element_id` /
  `end_node_element_id`. Integer ids stay on `.id` / `.start_node` /
  `.end_node`.
- **Thread-affine connections** (`threadsafety` 1) — use a connection only
  on the thread that opened it; others get `ProgrammingError`.
- **asyncio** — no async API: not `asyncio.to_thread` (any worker per call).
  Open, query and close through one `ThreadPoolExecutor(max_workers=1)` with
  `loop.run_in_executor`; the query call releases the GIL. See
  `docs/api/python/examples/asyncio_host.py`.
- **Read-only means a frozen snapshot** — the handle does not see later commits from a writer, and this client has no live (follow) mode (only the Rust engine and the CLI have). Reopen for a fresh view, or query `relate serve --read-only=live`, which tails the writer's WAL.
- **One writer process per database**; `read_only=True` opens are
  unlimited beside a writer for a **directory** store only — a `.rl`
  bundle admits one process at a time, so a reader beside a live writer
  fails `OperationalError` (`storage locked: <path>`). `:memory:` vanishes on close.
- **Create mode (ADR-0890)** — `relate.connect(path, create="must_exist")`
  never creates (a missing store raises `OperationalError`, `kind
  "StoreNotFound"` — never an empty store minted by the read; a
  zero-length `.rl` file raises the invalid-store-file refusal), and
  `create="must_not_exist"` creates only (`kind "StoreAlreadyExists"`
  when the store is there; of concurrent first opens exactly one wins).
  Default `"if_missing"` keeps the adopt-or-create behavior; an unknown
  value is a `ProgrammingError`.
- **Experimental Vortex store (ADR-0703)** — set
  `os.environ["RELATE_PREVIEW"] = "vortex-store"` before the **first**
  open: the variable is process-global, so every `relate.connect` /
  `relate.Database` in the process attaches the store. The per-open
  alternative is the `preview=` keyword (ADR-0719) —
  `relate.Database(path, preview="vortex-store")` — the same grammar,
  unioned at that one open with the variable and the store's
  `relate.yaml` `preview:` list; it survives `reset()`. Needs a build
  with the `vortex-store` feature enabled (a default build fails the
  open closed naming the feature). Answers, the dialect and the
  checkpoint format are unchanged.
- **Dicts are always maps** — pass `relate.Point(srid, x, y)` for a
  point; a missing `$param` fails the statement, never binds `null`.
- **Library skill in the wheel** — `relate/.agents/skills/relate/SKILL.md`
  ships in the package; `uvx library-skills` links it for agents.

Full contract: `docs/api/python/spec.md` (parameters, returned values,
error classification, bookmarks, threading).
- **Statement timeout (ADR-0692):** `conn.statement_timeout = seconds` bounds each statement on the connection (`None`/`0` clears; the default is none). A statement past it raises `OperationalError` (`query timed out after …`); the connection stays usable. The budget covers parsing and planning as well as execution (ADR-0979).
- **Cancel (ADR-0906):** `conn.cancel()` ends the running statement and is the one connection method callable from another thread. The statement raises `OperationalError` (`query cancelled`); the connection stays usable. A cancel between statements does nothing, so repeat it until the statement returns; a no-op after `close()`.
- **Read-only statements and transactions (ADR-0887):** `conn.execute(q, params, read_only=True)` refuses a write for that statement; `conn.begin(read_only=True)` does so for a transaction until `commit()`/`rollback()`. A refused write raises `OperationalError` (`kind == "AccessMode"`, 42N02) at admission and writes nothing; it narrows only and never lifts a `read_only=True` handle. Pair with `statement_timeout` to run untrusted stored queries.
- **Classification without execution (ADR-0773):** `conn.classify(statement, parameters)` returns a `ResultSummary` (`query_type`, `write_routed`, `plan`, `notifications`; no rows) for the statement planned **as sent** and never executed — `classify("PROFILE CREATE (n)")` answers `"w"` and creates nothing; `write_routed` (ADR-0937) is `True` for writes, schema statements, constant-false dead writes and read-only `LOAD CSV` (check alongside `query_type` for read-only gates); a syntax error raises the same text `execute` reports (no `EXPLAIN` prefix). Never opens a transaction. Native twin: `relate.Database.classify(query, params)`.
- **Memory charge (ADR-0042):** `conn.memory_usage()` returns `relate.MemoryUsage(used, limit)` — the logical graph+index bytes the `RELATE_LOGICAL_GRAPH_SIZE_LIMIT` cap is enforced on (a vector is `16 + 2|4|8·dim`), not RSS; `limit` is `None` when unlimited.
- **Safety limits (env, read at `connect()`):** there are no kwargs; set `RELATE_EXPRESSION_MEMORY_LIMIT` (default 256 MiB; `none`/`0` = no cap) or `RELATE_MAX_TRAVERSAL_DEPTH` (default 500, 1–10000) in `os.environ` **before** `relate.connect(...)`. Refusals say `--expression-memory-limit` / `--max-traversal-depth` (the CLI spelling) and raise `DataError` / `ProgrammingError`; the 1 000 000-pass nested-evaluation budget raises `OperationalError` and has no setting. An unbounded `*` is exempt from the traversal cap; only an explicit bound above it is refused.
