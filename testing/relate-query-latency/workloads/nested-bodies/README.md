# nested-bodies — the nested-body call-shape corpus (REL8-3031)

Five IN-HOUSE queries over the SAME pinned graph-benchmark-ldbc SF0.1
store the `graph-benchmark-ldbc`, `pathdb`, `snb-bi`, `agg-stress` and
`equi-join` lanes run (`workloads/graph-benchmark-ldbc/`, ADR-0243 — no
new data), written as the **measuring net for the nested-body path**: the
cost of running a subquery once per row, directly (`CALL`) or through a
local function or procedure (ADR-0382, ADR-0813).

No other lane times this path. The 30-query ratchet has no nested body,
and a ~10% slowdown of it between releases went unseen until it was
measured by hand.

## Provenance and data

- Source: IN-HOUSE (2026-12-08), written for this workload. No external
  query was translated or copied.
- Data: the pinned graph-benchmark-ldbc store at SF0.1 (CC BY 4.0,
  `workloads/graph-benchmark-ldbc/data.sha256`): 327,588 nodes /
  1,477,965 relationships, of which this workload touches the 151,043
  `Comment` nodes and their `length` property (every comment has one).

## The five shapes

Every entry computes `sum(m.length * 2 + 1)` over `MATCH (m:Comment)` and
answers the same single row (10,205,169); they differ only in how the
expression is called:

| Entry | Call shape | Nested passes per row |
| --- | --- | --- |
| n01-inline-expression | the expression written inline (the control) | none |
| n02-expression-function | `DEFINE FUNCTION f(x) = x * 2 + 1`, expanded into the call site (ADR-0813) | none |
| n03-call-subquery | `CALL { WITH m RETURN m.length * 2 + 1 AS v }` | one |
| n04-query-function | `DEFINE FUNCTION f(x) { WITH x AS y RETURN y * 2 + 1 AS v LIMIT 1 }` (the ADR-0382 `COLLECT`-over-`CALL` rewrite; the `WITH` keeps it a query body, since a lone `RETURN … LIMIT 1` is expanded like n02, ADR-0924) | two |
| n05-procedure | `DEFINE PROCEDURE p(x) { RETURN x * 2 + 1 AS v }` with `CALL p(m.length) YIELD v` | two |

Because the five answer one row, the oracle holds one identical row per
entry: five entries that must agree cannot silently diverge. The lane
opens its store with the `local-callables` preview (a typed open option,
the one workload that needs one); no parameters, no seed policy.

## Measurements

Release build, reused store, `--repeats 4`, 2026-12-08, on a shared box at
load 14 (1-minute; the 5-minute average was still falling from ~43), so
read the table by its ratios, not its absolute milliseconds. Re-measure on
a quiet box before quoting an absolute.

`RELATE_QUERY_THREADS=1` (sequential execution), median ms:

| Entry | ms | vs n01 | vs n03 |
| --- | --- | --- | --- |
| n01-inline-expression | 46 | 1.0 | |
| n02-expression-function | 47 | 1.0 | |
| n03-call-subquery | 349 | 7.6 | 1.0 |
| n04-query-function | 836 | 18 | 2.4 |
| n05-procedure | 720 | 16 | 2.1 |

Per row (151,043 rows): the `CALL` subquery costs about 2.3 us, the
query function about 5.5 us and the procedure about 4.8 us.

**Thread count changes the ratios.** With every core (`RELATE_QUERY_THREADS=0`,
the default) the two function shapes are expression-level and fan out
across the parallel morsel workers (ADR-0791) while a clause-level `CALL`
stays sequential: the same run measures n03 at 515 ms and n04 at 314 ms,
so the query function runs at 0.6x the `CALL` subquery. A comparison
across the shapes therefore names its thread count: the lane's report does
not record it (its `config` holds the timeout and repeats only), so set
`RELATE_QUERY_THREADS` explicitly and note it with the run. The ratio
guard below pins it to one.

## Run it

```bash
cargo run --release -p relate-query-latency -- corpus nested-bodies --sf 0.1
# one thread, the pinned-ratio configuration:
RELATE_QUERY_THREADS=1 cargo run --release -p relate-query-latency -- corpus nested-bodies --sf 0.1
# the gated ratchet test (loads the graph-benchmark-ldbc SF0.1 graph):
RELATE_QUERY_LATENCY=1 cargo test --profile corpus -p relate-query-latency --test corpus nested_bodies
```

The lane reports timings and never gates on them (the flat 60 s per-entry
bound only catches a runaway nested evaluation). The 1,000,000-pass
nested-evaluation budget (ADR-0395, ADR-0670) is respected with room: n04
and n05 spend two passes per row, about 302,000 for the stream.

## The ratio guard

`relate/relate/tests/nested_body_shapes.rs` runs the same five statements
over a synthetic `Comment` stream in the ordinary test lane, one thread,
interleaved, and holds the shapes inside two-sided bands of each other
(expression function ~ inline expression, `CALL` subquery 5-9x the
expression function, query function ~ 2.2-2.6x and procedure ~ 1.7-2x the
`CALL` subquery). The ratios repeat within 5% on one machine and differ by up
to 2x between machines (the `CALL` subquery measured 9x the expression
function on a macOS dev box and 4.6x on the Linux CI runner), so the bands
cover both. It catches a shape falling back to the subquery rewrite or a
rewrite gaining or losing a nested pass, with no data to fetch. It cannot
see a uniform slowdown of all five shapes (the ratios cancel it): that
stays with this lane's absolute timings.

## Regenerating the oracle

The oracle is engine-self (no upstream answer exists): run the lane, check
that the five entries agree, and record the sum in
`oracle-sf0.1.json` with each query's `query_sha256` (the loader refuses
an oracle generated for different query text). A scale factor other than
SF0.1 fails loudly until its own oracle exists.
