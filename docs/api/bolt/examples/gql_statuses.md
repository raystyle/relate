# Example: read GQL statuses over Bolt

At Bolt 5.4 the SUCCESS that ends a result carries, beside the legacy
`notifications` list, a `statuses` list in Neo4j's shape (ADR-0941) when the
statement has notifications. Drivers that read it expose each entry as a
`GqlStatusObject` — `summary.gql_status_objects` in the Python driver,
`GqlStatusObjects()` in the Go driver — so a warning reports its specific
status (`01N50` for an unknown label) instead of the generic `01N42` the
driver synthesizes from the legacy list. The list leads with the result
status (`00000`, `02000` no data, or `00001` omitted result) and is ordered
by Neo4j's precedence: no data, warnings, success, informational. A
statement without notifications sends no list at all.

In one terminal, run from the repository root:

```bash
cargo run -p relate-cli -- serve --host 127.0.0.1 --bolt 7687 --database :memory: --bolt-identity Neo4j/5.26.0
```

In another terminal with the official Neo4j Python driver installed
(`python3 -m pip install neo4j`), run the [driver example](gql_statuses.py)
from the repository root:

```bash
python3 docs/api/bolt/examples/gql_statuses.py
```

The example asserts the status list of a notification-free statement
(`00000` only), an `EXPLAIN` of an unknown label (`01N50` then the omitted
result `00001`, the warning's classification in its diagnostic record, and the
legacy `notifications` entry beside it) and a `PROFILE` of the same pattern
(`02000` no data, then `01N50`). CI runs this same script in the
`relate-bolt` job.
