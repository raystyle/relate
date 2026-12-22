# Vector Similarity Search

This guide covers practical patterns for using vector embeddings with Relate.

## Store embeddings on nodes

Build the embedding with the two-argument `vector()` constructor:

```cypher
CREATE (:Article {
  title: 'Graph Theory',
  embedding: vector([0.12, -0.34, 0.56, 0.78, -0.91], 5)
});
```

The omitted coordinate type is the **default stored kind, FLOAT16**: two bytes
per coordinate, each coordinate rounded to the nearest binary16 (`0.1` reads
back `0.0999755859375`), with a non-finite or out-of-range coordinate refused
rather than clamped. The importer's `vector{dimensions:N}` header without
`coordinateType`, and a legacy unkinded Arrow `vector-v1` marker over a float
child, store the same kind. Declare `coordinateType` when exact FLOAT32/FLOAT64
storage matters: `vector([0.12, -0.34, 0.56, 0.78, -0.91], 5, FLOAT32)`.

A plain list property is **not** a vector: it stays a list (about 48 bytes per
coordinate resident), so a list is the shape for data used as a list:

```cypher
CREATE (:Article {
  title: 'Graph Theory',
  embedding: [0.12, -0.34, 0.56, 0.78, -0.91]
});
```

The engine never infers a stored type from a vector index or a later DDL. To
convert an existing list property, rewrite it explicitly:

```cypher
MATCH (a:Article)
WHERE a.embedding IS :: LIST<FLOAT>
SET a.embedding = vector(a.embedding, size(a.embedding));
```

## Find top-K similar items

Use `ORDER BY ... DESC LIMIT k` to find the most similar items:

```cypher
MATCH (a:Article)
WITH a, vector.similarity.cosine(a.embedding, $queryVector) AS score
WHERE score > 0.5
RETURN a.title, score
ORDER BY score DESC
LIMIT 10;
```

Pass the query vector as a parameter from the host language (Python embedding API shown here):

```python
result = db.execute(query, {
    "queryVector": [0.12, -0.34, 0.56, 0.78, -0.91],
})
```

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

## Index-backed search: the SEARCH clause

The examples above score every candidate (`vector.similarity.cosine` + `ORDER
BY`). With a vector index, the `SEARCH` clause does the top-K lookup (and the
candidate scan) inside the engine:

```cypher
CREATE VECTOR INDEX article_embed FOR (a:Article) ON a.embedding WITH [a.topic];

MATCH (a:Article)
SEARCH a IN (VECTOR INDEX article_embed FOR $queryVector LIMIT 10)
SCORE AS similarity
RETURN a.title, similarity;
```

The relevance score is not an implicit variable: `SCORE AS <var>`, written
after the search's closing parenthesis, declares it — a `RETURN score`
without one is an `UndefinedVariable` error (the
[syntax reference](../reference/cypher-syntax.md#search) has the full
grammar).

`search` filters candidates by the index's `WITH [...]`-declared properties
with simple comparisons joined by `AND` — applied before the ranking and the
`LIMIT`, so the filter cannot be starved by non-matching near neighbours. The
filter is also the scan's pre-filter: the exact search evaluates the declared
predicates on the candidate population first and scores only the surviving
rows, so a selective filter's cost follows the surviving rows, not the whole
label (served from a declared `RANGE` index or the engine's lazy equality
postings when one covers the predicate, else one property read per label
row). On a BINARY-quantized index (the default) the companion's approximate
sweep is gated the same way: the survivor set is computed first as a
one-bit-per-id mask from the served candidate list, and the popcount sweep
skips every non-surviving row, so a selective filter's estimate pass costs
~the survivors' codes plus one bit test per coded row. Which rows can be
returned is unchanged either way:

```cypher
MATCH (a:Article)
SEARCH a IN (VECTOR INDEX article_embed FOR $queryVector
             WHERE a.topic = 'graph'
             LIMIT 10)
SCORE AS similarity
RETURN a.title, similarity;
```

The plan shows both halves of this. `EXPLAIN` marks an eligible filtered
search's `MATCH` operator `filter-first: eligible` in its details — the
static gate (a single-label node vector index with at least one property
filter, the engine switch on), never a claim about the run. `PROFILE`
reports what actually served: the scan operator's
`VectorScanFilterFirst` counter is `1` when the pre-filter engaged and `0`
beside a nonzero `VectorScanValue` when the run declined to score-first
(pending writes in the view, a served candidate list past the engagement
bound, a non-property filter). See
[ADR-0894](../adr/0894-filter-first-plan-visibility.md).

Filtering on a property the index does not declare in `WITH [...]` raises
`WrongPropertyForVectorSearchFilter`. `SKIP` is not allowed on vector searches
(full-text only). For keyword search over text properties, `CREATE FULLTEXT
INDEX` plus `SEARCH ... IN (FULLTEXT INDEX ...)` covers the term-matching case —
see the [Cypher syntax reference](../reference/cypher-syntax.md#search).

## Hybrid: vector + full-text

A hybrid query composes the two index kinds by chaining `MATCH ... SEARCH`
clauses through `WITH` — one `SEARCH` per `MATCH`, and the second search
intersects with the first: a candidate that differs from the already-bound
variable is dropped, not re-bound.

```cypher
MATCH (a:Article)
SEARCH a IN (VECTOR INDEX article_embed FOR $queryVector LIMIT 50)
WITH a
MATCH (a) SEARCH a IN (FULLTEXT INDEX article_text FOR 'graph database' LIMIT 50)
SCORE AS text_score
RETURN a.title, text_score;
```

Semantics, matching Neo4j:

- semantic recall (vector) then exact term filtering (full-text), or the
  reverse order — each `MATCH ... SEARCH` narrows the rows the next sees
- the intersection can be empty; a full-text term matching none of the vector
  candidates yields no rows
- two `SEARCH` clauses in the *same* `MATCH` are a syntax error

For rank-fusion hybrid retrieval (combining both ranked lists with weighted
reciprocal rank fusion rather than intersecting them), see Neo4j's
[hybrid search guide](https://neo4j.com/developer/genai-ecosystem/hybrid-search/) --
the same WRRF pattern composes over the `SEARCH` clause's `SCORE AS` output.

The `COMBINE` source specification (preview `hybrid-search`, ADR-0379) fuses
the lists inside one `SEARCH`. Its plan shows what each source did: `EXPLAIN`
marks every vector source the filter-first gate accepts
`(filter-first: eligible)` inside the `COMBINE (…)` details, and `PROFILE`
reports one record per source — its path, kind, index, candidates fetched
and the scan facts of its kind (a vector source's serving path including
`filter_first`; a fulltext source's postings read, documents scored and
corpus warm or built) — beside the fused set's size and workspace charge
(ADR-0897). Nothing about rows, order or scores changes with `PROFILE`.

To see each source's own score on the row, give the source a `SCORE AS`
alias (ADR-0953); it reports the score that source ranked the entity with,
`null` when the source did not rank it inside its own window:

```cypher
MATCH (c:Concept)
SEARCH c IN (
  COMBINE (
    VECTOR INDEX concept_embedding FOR $queryVector LIMIT 10 SCORE AS vectorScore,
    FULLTEXT INDEX concept_text FOR $queryText LIMIT 10 SCORE AS textScore
  ) USING WRRF
) SCORE AS fused
WHERE vectorScore >= 0.8
RETURN c.id, vectorScore, textScore, fused;
```

The fused score, ranking and tie order are the same with or without the
aliases. A predicate on an alias filters the windowed rows after the fusion;
it does not pull deeper ranks in. Runnable:
[Per-source scores in a `COMBINE`](../api/rust/examples/combine_source_scores.md).

## Hybrid: vector search + graph traversal

Find similar articles, then traverse to find their authors:

```cypher
MATCH (a:Article)
WITH a, vector.similarity.cosine(a.embedding, [0.1, 0.2, 0.3, 0.4, 0.5]) AS score
WHERE score > 0.7
MATCH (author:Person)-[:WROTE]->(a)
RETURN author.name, a.title, score
ORDER BY score DESC;
```

## Threshold-based filtering vs. top-K

**Threshold** — return everything above a similarity score:

```cypher
MATCH (d:Document)
WITH d, vector.similarity.cosine(d.embedding, $query) AS sim
WHERE sim > 0.8
RETURN d.title, sim;
```

**Top-K** — return the K most similar regardless of absolute score:

```cypher
MATCH (d:Document)
RETURN d.title, vector.similarity.cosine(d.embedding, $query) AS sim
ORDER BY sim DESC
LIMIT 5;
```

## Choosing a distance function

| Function | Use case | Notes |
|---|---|---|
| `vector.similarity.cosine(a, b)` | Text, normalized embeddings | Rebounded to `[0, 1]`; `1.0` = same direction. Ignores magnitude. |
| `vector.similarity.euclidean(a, b)` | Ranking by absolute distance | `1 / (1 + squaredEuclideanDistance)`, rebounded to `(0, 1]`. |
| `vector_distance(a, b, metric)` | Thresholds on a raw metric | `metric` is `EUCLIDEAN`, `EUCLIDEAN_SQUARED`, `MANHATTAN`, `COSINE`, `DOT` or `HAMMING`; lower = closer. |

`vector_distance(..., DOT)` returns the negated dot product, so a larger dot
product (more aligned) is a smaller distance. The similarity functions accept a
plain list of numbers; `vector_distance` takes a constructed `vector(...)` value.

## Vector index search with CALL procedure

Create a vector index and use `db.index.vector.queryNodes` for top-K nearest neighbor search:

```cypher
CREATE VECTOR INDEX article_embeddings
FOR (a:Article) ON (a.embedding)
OPTIONS {indexConfig: {`vector.dimensions`: 384, `vector.similarity_function`: 'cosine'}};
```

```cypher
CALL db.index.vector.queryNodes('article_embeddings', 5, $queryVector)
YIELD node, score
RETURN node.title, score;
```

This returns the 5 most similar nodes ordered by cosine similarity score (descending).

## Vector utility functions

`vector_dimension_count(v)` reports a vector's dimensionality and
`vector_norm(v, metric)` its distance from the origin (`EUCLIDEAN` or
`MANHATTAN`). Both, like `vector_distance`, take a constructed `vector(...)`
value:

```cypher
WITH vector([3, 4], 2, INT8) AS v
RETURN vector_dimension_count(v) AS dims, vector_norm(v, EUCLIDEAN) AS len;
// Returns 2 and 5.0
```

Use `vector()` to construct a first-class vector value from a list and its
dimensionality; the coordinate type is optional and defaults to FLOAT16.
Declared kinds are `FLOAT32`, `FLOAT64`, `INT8`, `INT16`, `INT32` and `INT64`:

```cypher
RETURN vector([0.1, 0.2, 0.3], 3) AS v;         // FLOAT16 (the default)
RETURN vector([0.1, 0.2, 0.3], 3, FLOAT32) AS v;
```

:::tip
A vector index is schema metadata, not an ANN structure: top-k search is a
full scan over the indexed vectors (bounded top-k heap), so there is no
approximate-recall trade-off, and cost grows linearly with the number of
indexed vectors (ADR-0256). The scan accumulates in 32-bit floats and
rounds the score to `f32`, so a score is within a bounded error of the
exactly computed one (ADR-0842); the default binary-companion search
rescoring keeps the exact `f64` score, and a host with ARM FEAT_FHM may
narrow a FLOAT16 cosine query to 16 bits, which can reorder candidates
whose scores differ by less than the bound. The Neo4j HNSW tuning keys are
accepted for compatibility but do not change the scan. The index is
configured via `OPTIONS` on `CREATE VECTOR INDEX` — set
`` `vector.dimensions` `` and `` `vector.similarity_function` ``
(`cosine` or `euclidean`) inside `indexConfig`.
:::
