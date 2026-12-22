# Import a Neo4j dump

Relate does not read Neo4j dump files (`.dump`, the output of
`neo4j-admin database dump`). A dump is an archive of the server's
record-store files, not a logical export, and the store format is internal to
Neo4j: it is versioned, comes in several variants, and has no published
specification. A reader would have to reverse-engineer those formats and
follow every Neo4j release, so Relate takes the data from a running Neo4j
instead. Restore the dump into a throwaway Neo4j server, then copy the graph
out of it by one of two routes:

| Route | Use it when | How |
| --- | --- | --- |
| [Pull](#route-1-pull-from-the-restored-server) | you want the whole graph with its types and schema, the shortest path | `relate pull` reads nodes and relationships over HTTP and replays constraints and indexes |
| [CSV](#route-2-export-csv-and-relate-import) | you want to choose labels, columns and types, or load a very large graph in one streaming pass | export CSV from the server, then `relate import` builds the store |

`relate clone` on a `.dump` file is refused with an error that names this
format and points here; `clone` copies Relate stores only
([Backup and Restore](backup-restore.md)).

The commands below were run against the Neo4j `northwind` example dump
(`northwind-50.dump`, 1,035 nodes and 3,139 relationships) with Docker and a
Neo4j 2026.10 Community server. They need Docker, the `relate` CLI and the dump
file. Replace `northwind-50.dump` with your own file.

## Restore the dump into a temporary Neo4j

`neo4j-admin database load` must write the store before the server starts: a
store loaded under a running server is quarantined and never comes online. So
restore into a Docker volume first, with a one-off container, then start the
server on that volume. Community Edition has one user database, `neo4j`, so
the dump loads into it:

```sh
docker volume create neo4j-import
docker run -i --rm -v neo4j-import:/data neo4j:2026.10.2-community \
  neo4j-admin database load --from-stdin --overwrite-destination neo4j \
  < northwind-50.dump
```

Start the server on the volume, published on the loopback interface only, with a random password, and wait until it answers. The two
`apoc_export` settings are only needed for [route 2](#route-2-export-csv-and-relate-import):

```sh
NEO4J_PASSWORD=$(openssl rand -hex 12)
docker run -d --name neo4j-import -p 127.0.0.1:7474:7474 -v neo4j-import:/data \
  -e NEO4J_AUTH=neo4j/$NEO4J_PASSWORD \
  -e 'NEO4J_PLUGINS=["apoc"]' -e NEO4J_apoc_export_file_enabled=true \
  -e NEO4J_dbms_security_procedures_allowlist='apoc.export.*' \
  neo4j:2026.10.2-community
until curl -s -o /dev/null -X POST http://localhost:7474/db/neo4j/query/v2 \
  -u neo4j:$NEO4J_PASSWORD -H 'content-type: application/json' \
  -d '{"statement":"RETURN 1"}' --fail; do sleep 3; done
```

Use a Neo4j version at least as new as the one that produced the dump. A dump
from an Enterprise server with several databases loads under the name it was
taken from on an Enterprise image (set `NEO4J_ACCEPT_LICENSE_AGREEMENT=yes`,
load with that database name, then `CREATE DATABASE <name> IF NOT EXISTS` on
the running server and add `NEO4J_DATABASE=<name>` to the credentials file
below). A dump taken from an older store format may need Neo4j's own migration
step before it loads; follow the Neo4j documentation for that.

## Route 1: pull from the restored server

`relate pull` takes its credentials from a `KEY=VALUE` file
([`relate pull`](../api/cli/spec.md#lifecycle-commands)) and runs a shape query
that returns nodes and relationships. Two statements copy the whole graph, the
nodes first so the relationships find their endpoints:

```sh
printf 'NEO4J_URI=http://localhost:7474\nNEO4J_USERNAME=neo4j\nNEO4J_PASSWORD=%s\n' \
  "$NEO4J_PASSWORD" > neo4j.env
chmod 600 neo4j.env
relate pull --from neo4j.env \
  --query 'MATCH (n) RETURN n; MATCH (a)-[r]->(b) RETURN a, r, b' \
  --database ./northwind-store
```

```
pulled 1035 new / N reused nodes, 3139 new / 0 reused rels (+ 0 constraints, 5 indexes; 0 schema skipped) to ./northwind-store
```

The `reused` count (`N` above; it varies from run to run) is the relationship
statement's endpoints resolving to nodes the first statement already created. The destination must be an empty
directory or a `.rl` bundle (a second pull into a non-empty store is refused).
Values keep their Cypher types, and constraints and indexes are carried over;
see [`relate pull`](../api/cli/spec.md#lifecycle-commands) for the type table
and the values a pull cannot store. Check the copy against the source:

```sh
relate query --database ./northwind-store 'MATCH (n) RETURN count(n) AS nodes'
relate query --database ./northwind-store 'MATCH ()-[r]->() RETURN count(r) AS rels'
```

To copy a part of the graph, change the shape query, for example
`MATCH (c:Customer)-[r:PURCHASED]->(o:Order) RETURN c, r, o`.

## Route 2: export CSV and `relate import`

[`relate import`](../api/cli/spec.md#import-command) builds a new store from CSV
or Parquet files whose headers follow `neo4j-admin database import`. APOC's
`apoc.export.csv.query` writes a query's result as CSV with the column names
as the header, so naming the columns in that dialect (`name:ID(Group)`,
`:START_ID(Group)`, `:END_ID(Group)`, `name:type`) produces files `import`
reads directly. One query per label and per relationship type:

```sh
export_csv() { # file, query
  docker exec neo4j-import cypher-shell -u neo4j -p "$NEO4J_PASSWORD" --format plain \
    "CALL apoc.export.csv.query('$2', '$1', {}) YIELD rows RETURN rows" >/dev/null
  docker cp neo4j-import:/var/lib/neo4j/import/"$1" ./csv/"$1"
}
mkdir -p csv
export_csv categories.csv 'MATCH (c:Category) RETURN c.categoryID AS `categoryID:ID(Category)`, c.categoryName AS categoryName'
export_csv products.csv 'MATCH (p:Product) RETURN p.productID AS `productID:ID(Product)`, p.productName AS productName, p.unitPrice AS `unitPrice:float`'
export_csv part_of.csv 'MATCH (p:Product)-[:PART_OF]->(c:Category) RETURN p.productID AS `:START_ID(Product)`, c.categoryID AS `:END_ID(Category)`'

relate import --database ./northwind-csv-store \
  --nodes Category=csv/categories.csv --nodes Product=csv/products.csv \
  --relationships PART_OF=csv/part_of.csv
```

The report ends with `"nodes":85,"relationships":77` and
`"rejected":{"total":0,…}`. `import` creates the store in one pass, so the
target must not exist; it gives each `:ID` column a range index. CSV carries no
types beyond what the header says, so declare the ones that matter (`:float`,
`:int`, `:date`, …); an untyped column takes its type from its first 1,000
rows. Constraints and indexes are not exported, so create them in the new store
afterwards.

## Clean up

```sh
docker rm -f neo4j-import
docker volume rm neo4j-import
rm -f neo4j.env
```

See also: [`relate pull`](../api/cli/spec.md#lifecycle-commands),
[`relate import`](../api/cli/spec.md#import-command),
[Backup and Restore](backup-restore.md).
