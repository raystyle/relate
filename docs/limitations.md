# Limitations

Relate is `1.7.1`. It is a lightweight, embeddable, **single-process**
graph database — closer to SQLite than to a clustered graph server or a
columnar warehouse. Several of these are scope choices, not bugs.

## Fixed namespaces; one graph per statement (no cross-graph queries)

A Relate store exposes exactly two fixed namespaces (ADR-0116, ADR-0830) —
`neo4j` (the user data graph) and `system` (no graph data) — and a single
query always runs against a single graph:

- Multi-database switching is withdrawn: you cannot open several databases in
  a session and switch between them (the shell's `.open` / `.attach` / `.use`
  commands are withdrawn, ADR-0058). A statement's `USE` clause routes it to
  one of the fixed namespaces; any other name fails with `Graph not found:
  <name>` (42N00), resolved before execution (`USE g RETURN 1` fails too).
- `graph.byName`, `graph.names` and `graph.propertiesByName` are
  composite-only and fail with 42N72; several distinct `USE` targets in one
  statement (across `UNION` arms, `CALL` subqueries or `NEXT`) fail with
  42NA5.
- `SHOW DATABASES` returns exactly the two fixed-namespace rows: `neo4j`
  (standard, read-write, `default` and `home`) and `system` (system,
  read-write), both `online` with empty `aliases`/`constituents`. `SHOW DEFAULT DATABASE` and
  `SHOW HOME DATABASE` return `neo4j`; an unknown name returns no rows.
  Database administration follows Neo4j Community Edition: only
  `SHOW DATABASE[S]`, `SHOW DEFAULT/HOME DATABASE` and
  `ALTER DATABASE … SET DEFAULT LANGUAGE CYPHER 25` are supported (the only
  admitted language value — every other integer fails the command with
  `UnsupportedCypherVersion`, ADR-0584); every other database administration
  command (`CREATE`/`DROP`/`ALTER DATABASE`
  otherwise, `START`/`STOP DATABASE`, aliases, composite forms) fails with
  51N27 `Unsupported administration command: <statement>` (ADR-0116). A
  `WITH` composing one of these commands (`… YIELD … WITH … RETURN …`) is
  rejected when routed to `system` — `The following clauses are not allowed
  on a system database: WITH.` — and an explicit `USE` clause targeting a
  non-system namespace on a statement headed by one of them fails with
  42N79 ``The `USE` clause is not required for administration commands.
  Retry your query without the `USE` clause, and it will be routed
  automatically.``; `USE system` + administration command stays accepted.
  A composed `SHOW DATABASES` with **no** `USE` clause fails with 51N28
  `This is an administration command and it should be executed against the
  system database: SHOW DATABASES`, wherever it sits — heading the
  statement, mid-body, or in any `UNION` arm — as Neo4j does (ADR-0590).
  Statements routed to `system` keep the behavior recorded above:
  composition is allowed there, limited by the system-namespace whitelist
  rather than by this rule.
- No composite, federated, or sharded databases.

## Transactions are single-level

Single-level explicit transactions (`.begin` / `.commit` / `.rollback` and the
binding APIs) over an autocommit default. Nested transactions are not
supported. `CALL { … } IN TRANSACTIONS` batches its own durable units; it is
not a savepoint mechanism.

Durability (when writes hit the WAL, snapshot codecs, poisoned transactions)
is in [Storage Engine](guides/storage-engine.md#persistence-model) and
[Autocommit vs. explicit transactions](guides/storage-engine.md#autocommit-vs-explicit-transactions).

The HTTP Query API's managed transactions (ADR-0237) have an enforced
lifecycle (ADR-0435): a transaction idle longer than
`--tx-idle-timeout-secs` (default 60 s; `0` disables) is reclaimed by the
next registry operation with 404/`42N90`, and a per-registry cap
(`--max-open-transactions`, default 128; `0` unlimited) refuses a begin
over it with 429/`42N91`. Engine-level explicit transactions (embedded API,
bindings, Bolt) are not idle-expired; a silent Bolt connection is instead
closed by the Bolt surface's idle timeout (300 s default; the
`--idle-timeout-secs` knob is library-level — no product binary parses
it), which rolls back its open transaction.

## Durability: WAL plus one snapshot codec

`relate::Database` appends redo to a WAL, then checkpoints to **one** codec
per directory (parquet shards or a full `graph.json` rewrite). The default
`full` mode barriers before acknowledgement; `everysecond` and `snapshot`
explicitly accept bounded or checkpoint-sized data loss (ADR-0077).
Open loads the snapshot and replays WAL. Codecs do not mix in one directory
([ADR-0050](https://github.com/relatedb/relate/blob/main/docs/adr/0050-snapshot-codecs.md)). GraphStore `--legacy` JSON
files are withdrawn ([ADR-0052](https://github.com/relatedb/relate/blob/main/docs/adr/0052-graphstore-withdrawn.md)).

`:memory:` is process-ephemeral.

## Single-process engine

A directory-backed database is used from **one process**. Relate is not a
multi-process or multi-writer client/server. Bolt (`relate-bolt`) is still
one engine. Concurrent **threads** in that process may read together; overlapping
writers get `write-write conflict` at WAL append (no silent retry).

Concurrent readers are bounded by the process-wide snapshot-pin table:
**256 in-flight statements** across everything in the process — embedded
calls, the CLI, and every served surface share one table
([ADR-0038](https://github.com/relatedb/relate/blob/main/docs/adr/0038-lock-free-snapshot-pins.md),
[ADR-0111](https://github.com/relatedb/relate/blob/main/docs/adr/0111-engine-bounded-execution.md)).
A statement that cannot claim a slot after a bounded retry budget fails with
the typed execution error `snapshot pin: all 256 slots are held` — run fewer
statements concurrently. The serve connection cap's default (128,
`--max-connections`) is deliberately half the table, leaving the other half
for auto-commit statements and every other pin consumer
([HTTP spec](api/http/spec.md)).

## Constraints are checked per statement, plus at commit for constrained values

Each write statement (and each `CALL { … } IN TRANSACTIONS` batch) checks
the constraints against its own snapshot plus its own writes, and re-checks
only the nodes and relationships it touched
([ADR-0172](https://github.com/relatedb/relate/blob/main/docs/adr/0172-incremental-constraint-validation.md)).
A constraint another session commits or changes while a transaction is open
is still enforced on that transaction at its **next statement** — including
a read-only one — which re-checks the constraint against the transaction's
earlier writes
([ADR-0174](https://github.com/relatedb/relate/blob/main/docs/adr/0174-committed-catalog-constraint-rechecks.md)).
Commit admission additionally enforces `unique` and `key` at the commit-time
serialization point
([ADR-0439](https://github.com/relatedb/relate/blob/main/docs/adr/0439-commit-time-uniqueness.md)):
a maintained per-constraint committed-state tuple map rejects the later of
two concurrent transactions that introduce the same constrained value with
the retryable `Error::Conflict`, before the WAL append. The loser's ops are
discarded; on retry its statement-time validator sees the winner and reports
the precise `ConstraintValidationFailed` violation (a retried `MERGE` may
instead match the winner). Commit conflicts beyond constrained values still
look at element ids only (no general write-skew detection,
[ADR-0015](https://github.com/relatedb/relate/blob/main/docs/adr/0015-optimistic-wal-commits.md)):
read/write dependencies that do not touch a constrained tuple still commit.

## Whole graph held in memory

The live graph is **in RAM**. Traversal walks per-node, per-type adjacency
vectors; persistence is WAL + a
snapshot. **The working set must fit in memory.** There is no paging, buffer
pool, or spill-to-disk. An optional logical cap
([ADR-0042](https://github.com/relatedb/relate/blob/main/docs/adr/0042-graph-memory-limit.md)) fails growing writes with
`Error::Capacity`.

Size is “whatever fits,” not a fixed node count. This is not an out-of-core
analytics engine.

## Query and value nesting limits

Query text is capped at 4 MiB and static nesting at 500 levels
([ADR-0257](https://github.com/relatedb/relate/blob/main/docs/adr/0257-query-input-limits.md));
violations are typed errors before lexing/parsing. Runtime values built by
an expression are independently capped at **500 container levels**
([ADR-0462](https://github.com/relatedb/relate/blob/main/docs/adr/0462-value-nesting-depth.md)):
a dynamically built list or map nested past that — e.g. a `reduce`
accumulator that wraps itself in a new list each iteration — fails with the
typed `ValueDepthExceeded` error instead of building a value that overflows
a later recursive walk. Exactly 500 levels are accepted. A statement that
nests evaluations (nested `CALL`/`EXISTS`/`FOREACH`) is additionally bounded
by the fixed 1 000 000-pass per-statement budget (ADR-0395, raised
from 100 000 by ADR-0670). All three limits
are fixed: no option or environment override.

The nested-evaluation budget counts passes of a nested body across the whole
statement: a `CALL (x) { RETURN x AS y }` run once per row of
`UNWIND range(1, 1000000)` sits exactly at the budget, and a 1 000 001st pass
fails with `NestedEvaluationBudgetExceeded: nested evaluation exceeds 1000000
passes per statement`. Each `CALL { … } IN TRANSACTIONS` batch opens its
own budget window on the count its call started with
([ADR-0845](https://github.com/relatedb/relate/blob/main/docs/adr/0845-nested-eval-budget-per-transaction-batch.md)),
so the budget bounds nesting inside one batch, not the total across batches.
The message names no setting because there is none (it is `OperationalError`
in Python). A body that runs as a single batch pass —
`EXPLAIN` marks the `CallSubquery` operator `batch pass` rather than `per-row`,
as for a plain `CREATE` body — is not charged per row:
`UNWIND range(1, 1000001) AS x CALL (x) { CREATE (:B {x: x}) } IN TRANSACTIONS
OF 1000 ROWS` completes. To stay under the budget, move the loop out of the
statement (one statement per slice of rows), make the body a batch-pass shape,
or replace the nested evaluation with a flat `UNWIND` or `reduce`.

## Traversal depth

An explicit variable-length hop bound (`*1..N`, `*..N`, or the CIP-28
group form `{1,N}`) is bounded at statement admission: a bound above the
limit is rejected with `TraversalDepthExceeded` — a syntax error, before
the statement is planned or run ([ADR-0466](https://github.com/relatedb/relate/blob/main/docs/adr/0466-traversal-depth-admission-limit.md)).
A bound written as a parameter (preview `varlen-param-bounds`, ADR-0869) is
resolved from the bound parameters first and meets the same limit. An
unbounded upper bound (`*`, `*1..`, `{1,}`) is exempt, so the limit is
not a ceiling on path length: on a 3 000-node chain `MATCH (a)-[:R*]->(b)`
walks the full 2 999 hops, and walks run to the live relationship count
without touching the native stack
([ADR-0758](https://github.com/relatedb/relate/blob/main/docs/adr/0758-gpm-walk-explicit-stack-machine.md)).
Only an *explicit* bound above the limit is refused, even where no path is
that long: `*1..600` is refused on a chain whose longest path is 10 hops. The count is of relationships, not of
repetitions: a quantified path pattern is counted as its upper bound times
the relationships in one repetition, so `((x)-[:V]->()-[:R]->()){0,300}`
asks for 600 hops. The refusal quotes the bound the *query* asked for (`This
query allows paths up to 600 hops`), not the configured limit, and is
reported as a syntax error because it is raised at admission, before the
statement runs.

| | |
|---|---|
| What it protects | The process from accidental exponential traversal work (every walker runs on an explicit heap stack; native stack overflow is no longer a hazard). |
| Knob | `--max-traversal-depth N`, `RELATE_MAX_TRAVERSAL_DEPTH`, or `OpenOptions::max_traversal_depth`. |
| Default | 500 hops. Valid values are 1 through 10000 ([ADR-0843](https://github.com/relatedb/relate/blob/main/docs/adr/0843-engine-aware-traversal-depth-limit.md)). |
| Action | Lower the path bound, or raise the knob (up to 10000). Every traversal engine in Relate uses an explicit heap stack, so raising the knob is stack-safe on every surface including WebAssembly. |

Trail-or-stricter shortest-path selectors (`ANY SHORTEST`, `ALL SHORTEST`,
`SHORTEST k`, `SHORTEST k GROUPS`) and `shortestPath(...)` /
`allShortestPaths(...)` expressions are exempt from this admission limit
([ADR-0186](https://github.com/relatedb/relate/blob/main/docs/adr/0186-match-clause-shortest-path-bfs.md),
[ADR-0843](https://github.com/relatedb/relate/blob/main/docs/adr/0843-engine-aware-traversal-depth-limit.md));
they run on the iterative BFS shortest-route engine and are bounded by the
live relationship count. `WALK` and `REPEATABLE ELEMENTS` patterns remain
subject to `max_traversal_depth`. Neo4j has no equivalent traversal ceiling,
so a non-shortest-path query ported from Neo4j with an explicit bound above
500 needs the knob raised.

## Setting limits per surface

The limits that have a setting use one name per surface and one default on
every surface — native and WebAssembly alike (WebAssembly has no process
environment, so its options object is the only source):

| Limit | Default | CLI / `serve` | Rust `OpenOptions` | Python | WebAssembly `options` |
|---|---|---|---|---|---|
| Expression memory (per built value) | 256 MiB | `--expression-memory-limit SIZE` | `expression_memory_limit` | `RELATE_EXPRESSION_MEMORY_LIMIT` before `connect()` | `expressionMemoryLimit` (bytes; `0` = no cap) |
| Explicit traversal bound | 500 hops (1–10000) | `--max-traversal-depth N` | `max_traversal_depth` | `RELATE_MAX_TRAVERSAL_DEPTH` before `connect()` | `maxTraversalDepth` |
| Live graph + index | unlimited | `--logical-graph-size-limit SIZE` | `logical_graph_size_limit` | `RELATE_LOGICAL_GRAPH_SIZE_LIMIT` | `logicalGraphSizeLimit` |
| Concurrent workspace pool | admission off | `--concurrent-logical-workspace-limit SIZE` | `concurrent_logical_workspace_limit` | `RELATE_CONCURRENT_LOGICAL_WORKSPACE_LIMIT` | `concurrentLogicalWorkspaceLimit` |
| Statement run time | none | `--timeout DURATION` | `Connection::set_statement_timeout` | `Connection.statement_timeout` | none (no timer thread in the browser build) |
| Nested evaluations per statement | 1 000 000 | none | none | none | none |
| Query text size / static nesting / value nesting | 4 MiB / 500 / 500 | none | none | none | none |

Every environment variable above is also the CLI default when the flag is
absent (`--max-traversal-depth` > `RELATE_MAX_TRAVERSAL_DEPTH` > 500), and
an embedded open (`Database::open`, Python `relate.connect`) reads it once,
when the connection opens: set it before `relate.connect(...)`. Refusal messages name the CLI spelling of a knob; on
another surface use the matching cell of the table. The error class differs
by surface: Python raises `DataError` for the expression cap,
`ProgrammingError` for the traversal cap and `OperationalError` for the
nested-evaluation budget (Bolt and HTTP report the traversal cap as a syntax
error, 42N06). The expression cap is checked per value: a `range(1, N)` list
is refused above about 8.4 million elements (8 388 607 elements are
accepted, one more is refused at the default: a list slot is 32 bytes), while `UNWIND range(1, 9000000)`
streams and is not. Raising the cap does not make the value cheaper: it is
still held in memory.

## Memory limits

Every memory limit in Relate is a **protective guard rail with a generous
default**, never a native database capability limit. Each refusal names the
mechanism, what it protected, and the knob or workaround that clears it — so
a human or an agent reading the error does not need to look anything up.
None of these limits is a statement about what the engine can do; they exist
so one statement cannot exhaust the process.

| Mechanism | What it protects | Knob | Default | What to do when you hit it |
|---|---|---|---|---|
| **Graph capacity** ([ADR-0042](https://github.com/relatedb/relate/blob/main/docs/adr/0042-graph-memory-limit.md)) | The live graph + index bytes held in RAM (a growing write is refused at WAL append) | `--logical-graph-size-limit SIZE` / `RELATE_LOGICAL_GRAPH_SIZE_LIMIT` | unset = unlimited | Delete data, or raise the knob; `0` is unlimited |
| **Retained workspace** ([ADR-0452](https://github.com/relatedb/relate/blob/main/docs/adr/0452-workspace-limit-enables-admission.md)) | The shared pool of logical workspace held by concurrently executing queries (opt-in admission) | `--concurrent-logical-workspace-limit SIZE` / `RELATE_CONCURRENT_LOGICAL_WORKSPACE_LIMIT` | unset = admission off | Retry when fewer queries run, reduce concurrency, or raise the pool. The refusal reads: *this query needs more shared workspace than the concurrent-workspace limit allows — this is a safety limit protecting the server from memory exhaustion (not a database limit); retry when fewer queries run, or raise it with `--concurrent-logical-workspace-limit`* |
| **Expression build** ([ADR-0463](https://github.com/relatedb/relate/blob/main/docs/adr/0463-expression-allocation-budget.md)) | One value an expression builds (`range`, concatenation, `join`, `split`, a comprehension output, an accumulator, a materialized `UNWIND`, a `collect` buffer), and the *expanded* size of each result cell — shared payloads counted once per reference ([ADR-0691](https://github.com/relatedb/relate/blob/main/docs/adr/0691-result-expansion-budget.md)), so `reduce(acc = [1], x IN range(1, 60) \| [acc, acc])` is refused instead of expanding to 2^60 leaves | `--expression-memory-limit SIZE` / `RELATE_EXPRESSION_MEMORY_LIMIT` (also `OpenOptions::expression_memory_limit`) | **256 MiB** | Build the value in smaller pieces (batch the `UNWIND`, `range`, or join), or raise the knob; `none`/`0` disables the cap for known bulk pipelines. A refused statement reads: *This statement tried to build a single value of 24 GB. This is a safety limit protecting against memory exhaustion (not a database limit) — build the value in smaller pieces, or raise it with `--expression-memory-limit`.* |

The expression cap is **per allocation**, not a per-statement total: a long
streaming load that builds many small values never accumulates against it
(and `PROFILE`'s `Expression Built (Bytes)` column is construction-work
telemetry — total bytes built, not live memory; values are dropped as the
statement runs). Its 256 MiB default leaves headroom above the measured bulk
watermarks (a 1M-row `UNWIND` materializes 48 MB in its row buffer).


## Safe mode

Safe mode ([ADR-0477](https://github.com/relatedb/relate/blob/main/docs/adr/0477-safe-mode.md))
is an opt-in policy for agent-driven use. It refuses three statement shapes
an agent commonly gets wrong, at admission and before anything runs, as the
semantic error `SafeModeViolation` (CLI exit 6, HTTP 400/`42000`, Bolt
`Neo.ClientError.Statement.SemanticError`):

| Refused shape | Exemptions | Remedy |
|---|---|---|
| `CREATE`/`MERGE` of a new named node without a label | anonymous `()` endpoints (the relationship-only `CREATE ()-[r:X]->()` form) and endpoints bound earlier in the body | give the node a label, e.g. `CREATE (n:Person)` |
| a `MATCH` body whose final `RETURN`/`WITH` has no `LIMIT` and no reducing aggregate | constant-only `RETURN`/`WITH`, `SHOW`/`CALL`-only statements, and write tails (`MATCH … SET`/`DELETE`); `collect()` does **not** count as a reducing aggregate because it buffers every row, and a grouping key beside an aggregate (`RETURN n.name, count(*)`) is refused because it is one row per distinct key | add `LIMIT <n>`, or return only aggregates such as `count(*)` |
| an unfiltered whole-store `MATCH (n)` (no label, property map or `WHERE`, on a variable no earlier clause bound) directly followed by a `DELETE`, `DETACH DELETE`, `SET` or `REMOVE` of `n` ([ADR-0849](https://github.com/relatedb/relate/blob/main/docs/adr/0849-safe-mode-refuses-whole-store-write.md)) | any label or property constraint, any `WHERE`, a relationship in the pattern, a variable bound earlier, and any clause between the `MATCH` and the write (`MATCH (n) WITH n LIMIT 10 DELETE n`) | add a label and a `WHERE`, e.g. `MATCH (n:Temp) DETACH DELETE n` |

| | |
|---|---|
| What it protects | An agent from unbounded scans and unlabeled writes. |
| Knob | `--safe` / `--no-safe`, `RELATE_SAFE_MODE=1/0`, or `OpenOptions::safe_mode`. |
| Default | Off, everywhere. Never auto-detected. |
| Action | Add the label or the `LIMIT`/aggregate; or reopen without `--safe`. This is a policy, not a database limit. |

Narrow-form caveats: a `LIMIT`-less read of a genuinely small database is
refused (the rule cannot see the store's size), and a `CALL { … }` subquery
body is validated on its own, so a correlated `MATCH … RETURN` inside one
needs its own `LIMIT`.


## Lance / GraphStore are withdrawn

JSON GraphStore files, Lance directories, and `--legacy` CLI flags are not
product surfaces ([ADR-0052](https://github.com/relatedb/relate/blob/main/docs/adr/0052-graphstore-withdrawn.md)). Import
an old `.db` by copying it to `<dir>/graph.json` and opening with
`--snapshot-format json`.

The JSONL `--server` protocol is withdrawn with GraphStore. Language bindings
call the engine in-process.

## openCypher TCK: the retired in-repo pin

Language coverage is measured by the spec harness (ADR-0482, ADR-0520,
ADR-0661): the
openCypher TCK synced from Neo4j's compatibility-spec-suite plus Neo4j's other
Cypher suites, run against the engine's Python wheel and reported per ready PR
— and gated: a PR that fails a scenario main does not already carry as
failing is red (ADR-0661). The engine no longer runs the TCK in CI.

Until 2026-11-05 the engine ran openCypher TCK **2024.3** under a strict
in-repo Rust harness (it checked error class, error phase, and side effects,
and failed on unknown steps) and published **3892 of 3892** pinned,
cucumber-expanded scenarios passing with 0 skips. That claim is retired; the
pin's history is kept in [`docs/tck/compliance.md`](tck/compliance.md). The
pinned corpus was not unmodified upstream 2024.3 — it carried these
deviations (ADR-0188, ADR-0458, ADR-0472, ADR-0513):

| Scenario | Why it was out of the pin |
|----------|--------------------------|
| `TypeConversion4 [10]` — *"Fail `toString()` on invalid types"* | Superseded by Cypher 25 (ADR-0002): Neo4j 2026.09 (verified live under `CYPHER 25`) renders LIST/MAP/NODE/RELATIONSHIP/PATH in `toString()` instead of erroring, an intentional Cypher 25 semantic change over the 2024.3 TCK floor. The scenario can never pass without regressing, so it is removed from the pinned corpus (kept as a `#`-commented reference in the feature file) rather than skipped forever. |

Four further scenarios were **in the pin asserting Cypher 25 behaviour**
instead of the 2024.3 expectation (ADR-0002, ADR-0472):

| Scenario | What it asserted |
|----------|--------------------|
| `WithOrderBy4 [13]` — *"Fail on sorting by a non-projected aggregation on a variable"* | The 2024.3 expectation is `UndefinedVariable`; Neo4j's current Cypher 25 behaviour recomputes the aggregation subexpression over the group, and Relate follows it: rows `(mod 2, min 7)` and `(mod 1, min 5)`. The acceptance suite's `[13]` (success) and `[13-c5]` (42I24) variants pin both current forms. |
| `WithOrderBy4 [14]` — *"Fail on sorting by a non-projected aggregation on an expression"* | Same as `[13]`, for a non-projected expression: rows `(mod 2, min 7)` and `(mod 1, min 5)`. Its `[14]`/`[14-c5]` acceptance variants pin both current forms. |
| `WithOrderBy4 [20]` — *"Fail if more complex expressions, even if projected, are used inside an order by item which contains an aggregation expression"* | The current behaviour raises the unaliased-`WITH`-item error (42N21), which the acceptance suite's `[20]` pins, not `AmbiguousAggregationExpression`. |
| `ReturnOrderBy6 [5]` — *"Fail if more complex expressions, even if returned, are used inside an order by item which contains an aggregation expression"* | Cypher 25 accepts an ORDER BY key that decomposes a projected expression beside an aggregation; the acceptance suite's `[5]` ("This works in LTS") pins the current behaviour. Over an empty graph the result set is empty, with columns `me.age + you.age` and `cnt`. |

The CIP-derived evaluation suite (Neo4j Cypher beyond the TCK) moved to the
spec harness with the same change (`features/cip-eval`). It is a stretch
tracker, not a floor: its landing run reports 4942 passed / 924 left failing /
51 skipped of 5917 scenarios under the harness's strict TCK grammar — the
failing backlog never blocks a PR, while a currently-passing scenario newly
failing is a red ADR-0661 regression like any other.

## Not in scope for the embedded engine

Role-based access control, user authentication, remote/composite/sharded
databases, cluster topology, and server-settings administration. Those are
multi-tenant server concerns, not a single-process library.
