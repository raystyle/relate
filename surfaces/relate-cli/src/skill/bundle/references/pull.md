# Pull from Neo4j / Aura

```bash
relate pull [--from FILE] --query Q [--param N=V] --database PATH
```

- `--from FILE` — `KEY=VALUE` env file (`NEO4J_URI`, `NEO4J_USERNAME`,
  `NEO4J_PASSWORD`, optional `NEO4J_DATABASE`). Same format as Aura Created
  credentials and `neo4j-cli --env-out-file`. Omit `--from` to use those
  process environment variables (`NEO4J_USER` aliases `NEO4J_USERNAME`).
  To avoid a file on disk, pass `--from /dev/stdin`, `--from /dev/fd/N` or
  `--from <(printf ...)` (Unix only; no descriptor path on Windows). With
  `--query -` reading stdin, use `/dev/fd/N` or process substitution.
- `--query Q` — required shape query (file path or inline). Must `RETURN`
  nodes, relationships, or paths — not scalars or aggregates.
- `--param N=V` — source query parameter (repeatable).
- `--database PATH` — destination directory or `.rl` bundle. `:memory:` is rejected.

`NEO4J_URI` is an http(s) Query API origin (e.g. `https://host:7473`); a
Bolt `neo4j://host:7687` tries `http://host:7474` then `http://host`, a
TLS Bolt `neo4j+s://host:7687` tries `https://host:7473` then
`https://host` (ADR-0633 — each candidate until one answers), an Aura
`neo4j+s://` URI resolves to `https://<host>/`. The hosted demo's Query
API is `https://demo.neo4jlabs.com:7473` (database `companies`), reached
from its TLS Bolt connection URI `neo4j+s://demo.neo4jlabs.com:7687`.

The command talks HTTP Query API v2, upserts the subgraph (source-scoped
union on remote `elementId`, scoped to one pull: statements in one
`--query` list reuse each other's elements, and the destination must be an
**empty** database — a second pull into a non-empty one is refused, ADR-0158), then carries the source schema (ADR-0201): `SHOW CONSTRAINTS` /
`SHOW INDEXES` rows are replayed as standalone `CREATE … IF NOT EXISTS`
statements (uniqueness / existence / key / property-type constraints and
RANGE / TEXT / POINT indexes; constraint-backing, offline, LOOKUP, FULLTEXT
and VECTOR rows are filtered or skipped with a stderr note — schema replay
never fails a pull). It checkpoints, prints
`pulled N new / M reused nodes, P new / Q reused rels (+ C constraints, I indexes; S schema skipped) to PATH`, and exits.

Pulled values keep their Cypher type (ADR-0181): `pull` asks the source for
the typed Query API v2 JSON media type, so `POINT`, `DATE`, `TIME`,
`DATETIME`, `ZONED DATETIME`, `DURATION`, `UUID`, `VECTOR`, byte arrays
(`Base64`), and every other source type are stored as those types. A
property the engine cannot represent — an `Unsupported` value, an unparseable
payload, or an untagged cell — fails the pull with exit 1 and a
`typed wire decode failed: …` error naming the element id and property key.
The full source-type → stored-type table is in `docs/api/cli/spec.md`.

## From a Neo4j dump file

Relate does not read `.dump` files (an archive of Neo4j's internal record-store
files, no published format), and `relate clone` refuses one with an error that
says so. Restore the dump into a throwaway Neo4j and pull from it:

```bash
docker volume create neo4j-import
docker run -i --rm -v neo4j-import:/data neo4j:2026.10.2-community \
  neo4j-admin database load --from-stdin --overwrite-destination neo4j < graph.dump
docker run -d --name neo4j-import -p 127.0.0.1:7474:7474 -v neo4j-import:/data \
  -e NEO4J_AUTH=neo4j/<random-password> neo4j:2026.10.2-community
# wait until it answers, put NEO4J_URI=http://localhost:7474, NEO4J_USERNAME,
# NEO4J_PASSWORD in neo4j.env, then copy the whole graph:
relate pull --from neo4j.env \
  --query 'MATCH (n) RETURN n; MATCH (a)-[r]->(b) RETURN a, r, b' --database ./store
```

Full recipe, readiness wait, the CSV route to `relate import`, and cleanup:
`docs/guides/neo4j-dump-import.md`.
