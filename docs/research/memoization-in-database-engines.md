# Memoization in database engines — verified survey and re-ranked sites

What other engines and papers do to avoid evaluating the same thing twice, what
each mechanism keys on, when it stops paying, and which of Relate's candidate
memoization sites that evidence favours. Every claim below was read in an opened
primary source, and the source is linked beside it. Claims that could not be
opened are listed in the last section, not stated. Quotes are at most 25 words,
as returned by the fetcher (the PDFs were read as extracted text).

Relate today: one budgeted memo framework wired into two sites (frontier
admission, `datetime(text)`; ADR-0640, ADR-0657) plus separate ad hoc caches (the
`IN` list index, the compiled-regex cache, several node-id set structures).

## Result in one paragraph

Three mechanisms recur, and they pay for different reasons. **Per-distinct-binding
reuse of a correlated inner side** (PostgreSQL Memoize, decorrelation in the
unnesting paper, expensive-predicate caching) has the largest measured effect and
the best-documented failure mode: a wrong distinct-count estimate. **Evaluating a
function once per distinct input value** (Velox peeling and base-vector memo,
ClickHouse dictionary evaluation, expensive-method caching) is cheap and safe but
only pays when the function is not cheap and the inputs repeat. **Plan-time common
subexpression and subplan sharing** (ClickHouse, Velox, Spark) costs nothing at
run time and changes no results when volatile and throwing expressions are skipped.
Cross-query result recycling pays enormously on repeated read-only workloads and
nowhere else, and its invalidation is unsolved in the pipelined variant. No
surveyed engine documents one memo API with one key type: each mechanism has its
own key, scope and budget.

## Correlated inner sides

### PostgreSQL — Memoize node (version 14)

**Mechanism.** A node above a parameterized scan caches the inner rows per
parameter tuple. Key: the parameter values (`MemoizeKey`, compared by datum image
or equality operator). Memory: `work_mem * hash_mem_multiplier`; entries are
evicted least-recently-used and never spilled. If one entry cannot fit, the node
goes into a bypass mode and stops caching that scan. Entries record whether they
are complete, because a semi-join may stop early; a `singlerow` option completes
an entry after one tuple for unique joins.

**Planner.** Chosen on cost, "primarily driven off of what the expected cache hit
ratio will be". The estimate is `((calls - ndistinct) / calls) * (entries that
fit / max(ndistinct, entries that fit))`; when the distinct estimate is only a
default, the code assumes no hits because that is "too risky".

**Limits.** The authors name the failure: things go bad when the distinct estimate
is "significantly lower than the actual number of distinct values". The commit
gives no measured numbers. Correlated subqueries were left out at first because
the call count is not known when the subplan is planned.

Sources: <https://github.com/postgres/postgres/commit/9eacee2e62d89cab7b004f97c206c4fba4f1d745>,
<https://raw.githubusercontent.com/postgres/postgres/master/src/backend/executor/nodeMemoize.c>,
<https://raw.githubusercontent.com/postgres/postgres/master/src/backend/optimizer/path/costsize.c>,
<https://www.postgresql.org/docs/14/release-14.html> ("useful if only a small
percentage of rows is checked on the inner side").

### Unnesting arbitrary queries (BTW 2015)

**Mechanism.** Not a cache: a rewrite that removes the dependent join. Compute
the domain of distinct bindings of the free variables, "evaluate T2 only once for
every distinct variable binding, and then use a regular join". Applies to any
query; the paper keeps nested evaluation as the better plan "if the outer side is
very small and the inner side can be evaluated using an index lookup".

**Measured** (HyPer, 1,000 students and 10,000 exams): 1 ms unnested against
51 ms nested for the first query, 42 ms against 408 ms for the second;
PostgreSQL took 1,300 ms and 12,099 ms. TPC-H SF1 query 4: "7ms with unnesting,
and 157,616ms without."

**Versus a runtime cache.** The paper does not discuss a cache (no occurrence of
either word). Unnesting runs the inner side once per distinct binding as an
ordinary join; a per-binding cache keeps the per-row invocation shape and skips
the work on a hit. That comparison is this note's, not the paper's.

Source: <https://15799.courses.cs.cmu.edu/spring2025/papers/11-unnesting/neumann-btw2015.pdf>
(a course copy; the publisher host failed TLS).

### Expensive predicates and methods (SIGMOD 1993, 1996)

**Mechanism.** The 1993 paper orders and moves expensive restrictions by rank and
assumes "the system caches the return values of all functions for at least the
duration of a query", value-based: "simply storing the results of a function on a
set of argument values". It notes that SQL systems of the time did not cache
subquery-predicate results. Its measured example ran 20 min 34 s of CPU for the
naive plan against 2.66 s for the rank-ordered plan.

The 1996 paper compares three ways of not recomputing a method on a repeated
input: in-memory memoization, sorting, and a spilling "Hybrid Cache". Result:
"Hybrid Cache always dominates memorization", and memoization "breaks down when
faced with many values, since the main-memory hash table quickly becomes very
large". It treats correlated subqueries as an expensive method and states a real
trade-off between decorrelation and caching, since forming the duplicate-free
input costs about what building the cache does.

Sources: <https://15721.courses.cs.cmu.edu/spring2019/papers/23-optimizer2/hellerstein-sigmod1993.pdf>,
<https://sigmodrecord.org/?smd_process_download=1&download_id=8227>.

## Per-value evaluation inside a batch

### Velox

**Mechanism, three layers.** (1) Compile time: common subexpressions across all
expressions in one expression set "can be calculated just once". At run time a
shared-subexpression cache is keyed on the identity of the input vectors of the
expression's fields and keeps the row set and values, so only missing rows are
computed; it is valid only within one batch, and only for deterministic
expressions with at least one input. (2) Peeling: with dictionary-encoded inputs,
"deterministic expressions are calculated on distinct values only", provided all
inputs share the same dictionary wrapping. (3) Cross-batch memo: results on a
base vector are reused for later batches; keyed on the base-vector identity of a
single dictionary field, started only after the same base is seen at least twice,
and cleared under memory pressure.

Sources: <https://velox-lib.io/docs/develop/expression-evaluation.html>,
<https://vldb.org/pvldb/vol15/p3372-pedreira.pdf> (section 4.3.1), the Velox
`Expr.cpp` and `Expr.h` on GitHub.

### ClickHouse

**Dictionary evaluation — in source, not in the documentation.** The
LowCardinality page says only that dictionary encoding "significantly increases
performance of SELECT queries". The source does the work: when a function allows
it, a call with exactly one full LowCardinality column and all other arguments
constant is run on the dictionary and the result is mapped back through the row
indexes. Scope: one block per call; key: the dictionary position; a function opts
out per function. Otherwise the columns are expanded to full columns.

**Common subexpressions — a plan-time pass.** `ActionsDAG::deduplicateSubtrees`
groups structurally equal nodes and rewrites children onto one representative. It
skips non-deterministic functions, inputs, placeholders and array joins, and
merges functions only when result types and argument classes match. Scope: static,
per expression DAG.

Sources: <https://clickhouse.com/docs/sql-reference/data-types/lowcardinality>,
`src/Functions/IFunction.h`, `IFunction.cpp` and `src/Interpreters/ActionsDAG.cpp`
on GitHub master.

### Spark

**Mechanism.** Subexpression elimination keys expressions by structural height and
semantic equality and counts uses; only deterministic expressions enter; it is on
by default (`spark.sql.subexpressionElimination.enabled`). Plan level:
`spark.sql.exchange.reuse` and `spark.sql.execution.reuseSubquery` make the planner
"find out duplicated" exchanges and subqueries and reuse them. The Photon paper
names common subexpression elimination only as something code generation offers,
and says Photon "can take advantage of optimizations such as shuffle/exchange/
subquery reuse" inherited from the plan.

Sources: Spark `EquivalentExpressions.scala` and `SQLConf.scala` on GitHub;
<https://people.eecs.berkeley.edu/~matei/papers/2022/sigmod_photon.pdf>.

## Result recycling across queries

**Mechanism.** The column-store recycler keeps the full materialised result of an
operator instruction, keyed by an exact instruction match with arguments matched
bottom-up through lineage; a selection can be answered from a wider cached one.
Admission: keep-all or a per-template credit scheme. Eviction: LRU, or a benefit
policy `cost × weight`. Invalidation: updating a column invalidates every copy and
derivation of it; the paper recommends the design for low-volatility workloads.
**Measured** (sky-survey batch): 785 s to 14 s over a 100-query batch with an
unlimited pool, about 38% of naive time with a 1 GB pool. **Does not pay:** a
benchmark query whose invocations all differ ("not efficient"), about 3 ms of
overhead per query, and instructions that are "just too cheap".

The pipelined-engine follow-up keys an exact plan-subtree match in a graph of past
query trees and materialises a subtree result chosen by `cost × reuse / size`. On
a TPC-H throughput test it gained 10% with 4 streams and 55% with 64, up to 79%
with 256. It states that "a result has to appear at least three times in a
workload for the recycler to benefit", that it "performs badly for results that
only occur twice", and that maintenance under updates is out of scope.

**Status of the original.** The recycler is described in its project's issue
tracker as "alpha-release code" and enabled by hand with a named optimizer
pipeline. The current optimizer source tree has no recycler file and the default
pipeline does not mention it. Removal itself is inferred from that, not stated.

Sources: <https://ir.cwi.nl/pub/16695/16695D.pdf>,
<https://ir.cwi.nl/pub/21352/21352A.pdf>,
<https://github.com/MonetDB/MonetDB/issues/3649>.

## Sharing across traversals and recursion

### Multi-source breadth-first search

**Mechanism.** Concurrent searches on one core share per-vertex bit fields, one bit
per search: "Set unions A ∪ B become binary or operations A | B". A vertex reached
at the same level by many searches is processed once. Applies to small-world
graphs: on a 1M-vertex social graph with 512 searches, "more than 70% of the
vertices in levels 3 and 4 can be shared among at least 100 BFSs". **Measured:**
all-vertices closeness centrality ran "between 12.1x and 88.5x" faster than the
baselines. **Limits:** the graph must fit in memory; the three bit fields cost
`P × 3 × N × ω` bits, with ω bounded by the register width. The extracted text
does not state the no-benefit regime beyond the small-world framing.

Source: <https://www.vldb.org/pvldb/vol8/p449-then.pdf>, read as extracted text.

### Kuzu — information passing and frontiers

**Mechanism.** Source on master (archived repository, last commit October 2025):
the semi-mask operators mark node offsets into per-table Roaring bitmaps and merge
them by fast union; a pull request describes the mask as "a lot more light
weighted" than the alternative and as automatically handling "duplicate ids". The
frontier header keeps visited state as an iteration number per node (a sentinel
for unvisited), with a sparse map form, a dense atomic-array form, and a pair that
switches to dense adaptively. The conference paper describes the join-level
semi-join filter ("accumulate-semijoin-probe") and says nothing about recursive
frontiers.

Sources: <https://github.com/kuzudb/kuzu> (`semi_masker.cpp`, `semi_masker.h`,
`gds_frontier.h` at commit 89f0263c), <https://github.com/kuzudb/kuzu/pull/3621>,
<https://www.cidrdb.org/cidr2023/papers/p48-jin.pdf>.

### Tabling and semi-naive evaluation

**Tabling.** Only predicates declared tabled are tabled; the key is a variant
check ("a subgoal p(a,X) will reuse the variant subgoal p(a,Y), but not the
subsuming subgoal p(X,Y)"). It guarantees termination for the bounded term-size
class and "can factor out redundant subcomputations", but "tabling should be used
sparingly" and "can actually increase the complexity of a query"; call
subsumption "imposes an overhead of about 25%" when nothing subsumes.

**Semi-naive.** Evaluate "the differential of φ instead of the entire φ at each
step". For linear rules, using only the new tuples suffices; for non-linear rules
"applying naive evaluation only to the 'new tuples' is an incorrect method", and
the paper says the general case had not been implemented.

Sources: <https://arxiv.org/html/1012.5123v1> (tabling),
<https://sigmodrecord.org/publications/sigmodRecord/8606/pdfs/16856.16859.pdf>
(semi-naive; first 100k of 120.7k characters read).

### Factorised databases

**Mechanism.** Joint results and aggregates are kept as factorised expressions
along a variable order, with a cache "keyed on the context of A": useful "when
key(A) is strictly contained in anc(A)". The size gap against flat results can be
an exponent; some variable orders give "no asymptotic saving". The one reported
speed-up is for regression learning in a preliminary prototype. This concerns
result and aggregate representation, not a runtime memo of subquery calls.

Source: <https://www.cs.ox.ac.uk/dan.olteanu/papers/os-sigrec16.pdf>.

## What other engines do not have

- **Umbra and HyPer.** The 2020 Umbra paper, read in full as text, has no
  occurrence of common subexpressions, subplan reuse or subquery caching. Its
  correlated-subquery answer is the unnesting rewrite above.
- **Memgraph.** Documents a query-plan cache keyed by the normalised query
  (literals become placeholders), invalidated on schema change, sized by
  `--query-plan-cache-max-size`. No expression or result memoization is documented
  (<https://memgraph.com/docs/querying/query-plan>).
- **FalkorDB.** Documents `CACHE_SIZE`, "The max number of queries for FalkorDB to
  cache" (default 25), and the source stores cloned execution contexts per graph.
  No result or compiled-expression cache is documented
  (<https://docs.falkordb.com/getting-started/configuration>).

Relate already has the plan-cache equivalent (ADR-0503), so neither graph engine
offers a mechanism to copy.

## Survey claims, checked

The earlier source survey read local clones of DuckDB (commit `94a1663a`),
PostgreSQL (`7bb8cc2`), SQLite (`2c54312`) and Kuzu (`89f0263`). Spot-check on
those trees: every file and opcode the survey names exists
(`flatten_dependent_join.cpp`, `common_subplan_optimizer.cpp`,
`execute_function.cpp`, `nodeMemoize.c`, `OP_Once`, `OP_OpenDup`,
`sqlite3_get_auxdata`, `semi_masker.cpp`, `gds_frontier.h`), and the
PostgreSQL Memoize header matches the survey's description. The semantics of the
DuckDB and SQLite sites were not re-read.

| Previously unverified | Verdict | Evidence |
| --- | --- | --- |
| ClickHouse function once per dictionary entry | Source only; not in docs; narrow condition | one LowCardinality column, other arguments constant |
| ClickHouse common subexpression elimination | Verified, plan time | `deduplicateSubtrees`; 100k of 240k characters read |
| Velox | Verified, three layers | batch-scoped shared cache, peeling, adaptive base-vector memo |
| Umbra / HyPer | Not found for caching or sharing | unnesting only |
| MonetDB recycler | Verified in two papers; status inferred | alpha code, not in default pipeline |
| Spark / Photon | Spark verified; Photon inherits plan reuse | no mechanism of its own |
| Memgraph, FalkorDB | Plan cache only | nothing to copy |
| Paper claims: unnesting, MS-BFS, recycler | Verified from the text | numbers above |

## Re-ranked sites

Ranked by expected payoff for Relate on the evidence above, with the condition
that has to hold. Payoff is about speed on graph-shaped workloads; a site that is
mostly structure ranks last.

1. **Correlated subquery memo per distinct imported binding** (`CALL`, `EXISTS`,
   `COUNT`, `COLLECT`, `OPTIONAL MATCH` with a pure inner side). Largest measured
   effect in the literature (orders of magnitude for the structural form; a hit
   ratio argument for the cache form), and the earlier survey found two
   neighbouring engines re-run the inner side per outer row. Conditions: inner side pure and read-only; budgeted; and
   adaptive disable or bypass, because the one documented failure is a wrong
   distinct estimate. Do not rely on a planner estimate alone: PostgreSQL falls
   back to "no hits" when it has only a default.
2. **Per-distinct-entity evaluation** under many-to-many expansions, including the
   dictionary variant. Cheap and safe, but it pays only for expressions that cost
   more than the probe: the recycler papers find cheap instructions not worth
   caching, and the memo break-even rule already in ADR-0640 (about 2x for id
   keys, 4-5x for hashed keys) is the right gate. Take Velox's lesson: start the
   cache only after the same base is seen twice. ClickHouse's dictionary form is
   narrow (one column, constant others), so do not generalise it.
3. **Row-variant common subexpression elimination** as a plan-time rewrite. Three
   engines do it; it costs nothing at run time. Payoff per query is modest and
   bounded by how often an expression repeats across clauses. Skip volatile and
   throwing expressions, and keep error order unchanged. Lowest risk of the
   speed sites.
4. **Repeated identical subplan materialisation.** The evidence is
   plan-level reuse in Spark and the cross-query recycler papers; the recycler
   figures need repetition ("at least three times") and materialisation costs
   memory. Cypher queries are likely to repeat a whole `WITH` or `CALL` body only
   rarely (a judgement, not measured), so the hit rate is probably low. Decline when the body appears once, and bound the
   materialisation.
5. **One key-dispatched memo API.** No surveyed engine has one; each mechanism
   keeps its own key, scope and budget. Its payoff is structure, not speed, and
   it enables sites 1 and 2. Do the smallest slice those sites need (a key kind
   and a scope, one budget path) rather than folding in every existing cache
   first.
6. **Node-id set family.** Not memoization. The verified prior art is the
   iteration-stamped visited state with a sparse-to-dense switch and Roaring
   semi-masks in Kuzu, and bit-parallel sharing in multi-source search, which
   Relate already has (ADR-0753). Take the inventory first, decide on measured
   memory, and settle the dependency question before any compressed tier.

Not recommended now: cross-query result recycling (needs repetition, and
invalidation is unsolved for pipelined execution), tabling (documented to add cost
when unsubsumed, and no Relate site has been identified for it), and a new
semi-naive path (the paper limits it to linear rules).

## Not verified

- The original tabled-evaluation paper (ACM returned 403); the tabling claims come
  from a later system paper.
- The MonetDB documentation pages (blocked by an access wall) and the recycler's
  removal date; both papers cover the 2009-2013 designs only. The SIGMOD 2009
  version of the recycler paper was not read, only the journal version.
- Spark's per-row against per-batch scope and the key of plan-level reuse
  (the rule source returned 404); FalkorDB's cache key.
- The rest of ClickHouse's `ActionsDAG.cpp` (about 140k characters) and any
  name-based merge elsewhere in the planner.
- The latest-master version of the Kuzu frontier header (the commit read is the
  archived tip as recorded), and the Kuzu blog posts (host did not resolve).
- Umbra and HyPer beyond the 2020 paper and the unnesting paper: absence from one
  text is not absence from the system.
- The multi-source BFS text was read as extracted text and its no-benefit regime
  is not stated beyond the small-world framing; the semi-naive paper was read to
  about 83%.
- The 1996 expensive-methods paper's benchmark numbers were not extracted, and the
  factorised-databases speed-up is a preliminary prototype figure.
- Quotes from pages summarised by a fetcher are as that fetcher returned them;
  PDFs read as extracted text were not checked against page images.
