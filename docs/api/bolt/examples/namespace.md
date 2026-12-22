# Example: select a namespace over Bolt

Every store has the fixed namespaces `neo4j` and `system` (ADR-0116,
ADR-0830). Official Neo4j drivers select one the way they select a Neo4j
database — `session(database=…)` or `execute_query(database_=…)` — which
Bolt 4.x sends as `db` in the `BEGIN` or auto-commit `RUN` extra
(ADR-0117). Absent, `null` or `""` means `neo4j`, and the selection never
carries over to the next request. The final `PULL`/`DISCARD` SUCCESS
reports the namespace the query ran in as `db`; an unknown name fails with
`Graph not found: <name>` (ADR-0146). `system` runs SHOW commands,
supported administration commands and procedure calls only (ADR-0116 §4);
a data query routed there fails.

In one terminal, run from the repository root:

```bash
cargo run -p relate-cli -- serve --host 127.0.0.1 --bolt 7687 --database :memory:
```

In another terminal with the official Neo4j Python driver installed
(`python3 -m pip install neo4j`), run the [driver example](namespace.py)
from the repository root:

```bash
python3 docs/api/bolt/examples/namespace.py
```

The example runs `SHOW DATABASES` on `system` with `database_=` (two
rows), shows a data query routed there fails, shows the selection does not
carry over, and surfaces the unknown-database failure — its CE text and
Neo4j's `Neo.ClientError.Database.DatabaseNotFound` code. CI runs this
same script in the `relate-bolt` job.
