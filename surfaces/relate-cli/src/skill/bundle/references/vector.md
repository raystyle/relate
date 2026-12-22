# Vector search

Relate provides first-class vector support: vector properties on nodes,
similarity/distance functions, vector indexes, and a top-k nearest-neighbor
procedure.

## Store embeddings

Build the embedding with the two-argument `vector()` constructor:

```cypher
CREATE (:Article {
  title: 'Graph Theory',
  embedding: vector([0.12, -0.34, 0.56, 0.78, -0.91], 5)
});
```

The omitted coordinate type is the **default stored kind, FLOAT16**:
2 B/coord, each coordinate rounded to the nearest binary16, out-of-range or
non-finite refused. The importer header `vector{dimensions:N}` without
`coordinateType`, and a legacy unkinded Arrow `vector-v1` marker over a float
child, store the same kind. Declare `coordinateType` (`float`, `double`, ...)
to keep FLOAT32/FLOAT64 exactly.

A plain list is not a `VECTOR` and stays a list (~48 B/coord resident) — the
shape for data used as a list. The engine never infers a stored type from a
vector index or later DDL; convert an existing list explicitly:

```cypher
MATCH (a:Article)
WHERE a.embedding IS :: LIST<FLOAT>
SET a.embedding = vector(a.embedding, size(a.embedding));
```

## Similarity functions

`vector.similarity.cosine(a, b)` returns a **rebounded** similarity in `[0, 1]`
where 1.0 = same direction, 0.5 = orthogonal, 0.0 = opposite. This is the score
the vector index and `db.index.vector.queryNodes` are built on — not the raw
cosine of the angle.

```cypher
RETURN vector.similarity.cosine([1, 0], [0, 1]) AS sim;
-- 0.5
```

`vector.similarity.euclidean(a, b)` maps the squared Euclidean distance into a
similarity: `1 / (1 + squaredEuclideanDistance)`, rebounded to `(0, 1]`.

The similarity functions accept a `VECTOR` value or a plain list of numbers in
each position; the two arguments must have the same length.

## Distance functions

`vector_distance(v1, v2, metric)` returns the raw metric — lower is closer for
every metric (`DOT` is the negated dot product, so a more aligned pair is a
smaller distance). `metric` is a bare keyword: `EUCLIDEAN`,
`EUCLIDEAN_SQUARED`, `MANHATTAN`, `COSINE`, `DOT` or `HAMMING`. It takes
constructed `vector(...)` values:

```cypher
RETURN vector_distance(vector([0, 0], 2, INT8), vector([3, 4], 2, INT8), EUCLIDEAN) AS d;
-- 5.0
```

## Vector constructor

`vector(list, dimensions[, coordinateType])` constructs a first-class
`VECTOR<type>(dim)` value. The coordinate type is optional: omitted, the vector
is stored at the default FLOAT16 kind and each coordinate rounds at ingest.
When declared, it is a bare keyword: `INT8`/`INTEGER8`, `INT16`/`INTEGER16`,
`INT32`/`INTEGER32`, `FLOAT32`, or `INT`/`INTEGER`/`FLOAT`.

```cypher
RETURN vector([1.0, 2.0, 3.0], 3) AS v;         -- FLOAT16 (the default)
RETURN vector([1.0, 2.0, 3.0], 3, FLOAT32) AS v;
```

## Vector utility functions

| Function | Description |
|----------|-------------|
| `vector_dimension_count(v)` | Return vector dimensionality |
| `vector_norm(v, metric)` | Distance from the origin under `EUCLIDEAN` or `MANHATTAN` |

Both take a constructed `vector(...)` value.

## Brute-force similarity search

Use `ORDER BY ... DESC LIMIT k` to find the most similar items without an index:

```cypher
MATCH (a:Article)
WITH a, vector.similarity.cosine(a.embedding, $queryVector) AS score
WHERE score > 0.5
RETURN a.title, score
ORDER BY score DESC
LIMIT 10;
```

## Create a vector index

```cypher
CREATE VECTOR INDEX article_embeddings
FOR (a:Article) ON (a.embedding)
OPTIONS {indexConfig: {`vector.dimensions`: 384, `vector.similarity_function`: 'cosine'}};
```

The `indexConfig` map accepts:
- `` `vector.dimensions` `` — the dimensionality of the indexed vectors (integer)
- `` `vector.similarity_function` `` — `'cosine'` or `'euclidean'` (string)
- `` `vector.default_search_expansion_factor` `` — the rerank-width multiplier:
  the scan keeps the best `factor x LIMIT` rows by estimated score and reranks
  those exactly. Higher is slower and more accurate. It is floored at 24 (the
  stored Neo4j default 3.0 is raised to the floor) and capped at 1000.

A vector index is schema metadata (name, label, property, dimensions,
similarity function); Relate builds no ANN structure. Top-k search scans the
indexed vectors with a bounded top-k heap, so cost grows linearly with the
number of indexed vectors and every returned score is exact. A BINARY-quantized
index (the DDL default) is served by a two-stage scan: a cheap RaBitQ prune
keeps a rerank window of `factor x LIMIT` rows, then those survivors are
rescored exactly — the standard overfetch design, nothing after (ADR-0801).
Every returned score is exact; the returned ids are approximate, and recall is
set by the expansion factor. On real embeddings (Cohere Embed v3, 200 held-out
queries) recall@10 measured 1.000 at the floor at both 100,000 x 1024 and
1,000,000 x 1024, and recall@20 1.000 at 100,000 and 0.9997 at 1,000,000
(per-query minimum 0.95); unstructured and degenerate data recall is lower,
so raise the factor when it matters. Indexes with
`vector.quantization.type: 'NONE'` or `'SCALAR'` keep the exact scan, and
`RELATE_VECTOR_COMPANION=off` turns the companion off for every index that
would use it. A filtered `SEARCH` (the inner `WHERE` over the index's
`WITH [...]` properties) pre-filters the candidate scan on those properties
and scores only the surviving rows — a selective filter costs ~the
survivors, not the whole label; the companion's approximate sweep is
gated the same way (a one-bit-per-id survivor mask skips non-survivors'
popcount work), and `RELATE_VECTOR_FILTER_FIRST=off` sends
filtered searches back to score-everything-then-filter. The Neo4j HNSW
tuning keys (`vector.hnsw.m`, `vector.hnsw.ef_construction`) are accepted
and reported for compatibility but do not change the scan.

## Read an index's dimension and similarity function

The default `SHOW INDEXES` columns show `type: VECTOR` but not the
dimension or similarity function (the same shape as Neo4j). They are in the
`options` column, under `indexConfig`; read them with `YIELD options`:

```cypher
SHOW INDEXES YIELD name, type, options
WHERE type = 'VECTOR'
RETURN name,
       options.indexConfig['vector.dimensions'] AS dimensions,
       options.indexConfig['vector.similarity_function'] AS similarity;
```

```text
name  dimensions  similarity
emb   4           COSINE
```

The similarity function is reported upper-case.

## Top-k nearest neighbor search

```cypher
CALL db.index.vector.queryNodes('article_embeddings', 5, $queryVector)
YIELD node, score
RETURN node.title, score;
```

`db.index.vector.queryNodes(indexName, k, queryVector)` returns the top `k`
nodes ordered by similarity score descending. `YIELD node, score` binds the
result columns.

## Hybrid: vector search + graph traversal

```cypher
MATCH (a:Article)
WITH a, vector.similarity.cosine(a.embedding, [0.1, 0.2, 0.3, 0.4, 0.5]) AS score
WHERE score > 0.7
MATCH (author:Person)-[:WROTE]->(a)
RETURN author.name, a.title, score
ORDER BY score DESC;
```
