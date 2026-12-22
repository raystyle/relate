---
type: adr
area: engine
claim: 77f1dda2a7e542af90baad59cb15dc89d0adaae7
date: 2026-12-09
deciders: Relate maintainers
name: 0843-engine-aware-traversal-depth-limit
status: accepted
tags:
  - memory
  - pattern-matching
  - wasm
title: Engine-aware traversal-depth admission and raised ceiling
REFERENCES:
  - "[[adr/0186-match-clause-shortest-path-bfs]]"
  - "[[adr/0466-traversal-depth-admission-limit]]"
  - "[[adr/0758-gpm-walk-explicit-stack-machine]]"
---

# 0843: Engine-aware traversal-depth admission and raised ceiling

## Context

[ADR-0466](./0466-traversal-depth-admission-limit.md) introduced a uniform
500-hop default (`MAX_TRAVERSAL_DEPTH`) and 2,000-hop ceiling
(`MAX_TRAVERSAL_DEPTH_CEILING`) on every explicit variable-length hop bound
(`*1..N`, `*..N`, `{1,N}`) at statement admission. Two premises drove those
numbers:

1. **Per-hop native call-stack recursion.** Every variable-length walker
   recursed one native stack frame per hop, aborting the process at roughly
   2,700 hops on debug WebAssembly's 16 MiB stack. The 2,000 ceiling existed
   solely to stay below that abort threshold.
2. **Uniform front-end enforcement regardless of execution engine.** The
   admission check rejected every explicit bound above `max_traversal_depth`
   even on shortest-path selectors (`ANY SHORTEST`, `ALL SHORTEST`,
   `SHORTEST k`, `SHORTEST k GROUPS`) and `shortestPath(...)` /
   `allShortestPaths(...)` expressions — despite those queries executing on
   the iterative BFS shortest-route engine
   ([ADR-0186](./0186-match-clause-shortest-path-bfs.md)), which already
   explores unbounded `[*]` patterns without a hop cap.

Both premises no longer hold:

- [ADR-0758](./0758-gpm-walk-explicit-stack-machine.md) converted the GPM
  walk engines (`gpm::walk_machine`, `shortest_route::trail_walk`, and
  `shortest::class_walk`) to explicit heap-stack machines.
- The last remaining recursive walker (`pattern_walk::walk_var_length`,
  shared by the classic variable-length expander and the eval-side pattern
  predicate / pattern comprehension walker) has likewise been converted to
  an explicit heap stack (`Vec<VarWalkFrame>`), verified on a 1 MiB worker
  stack.

No traversal engine in Relate uses per-hop native call-stack recursion
anymore. Meanwhile, real workloads — such as `MATCH p = ANY SHORTEST (:C
{id: 0}) ((a:C)-[:NEXT_TO]->(b:C)){1,600} (:C {id: 600}) RETURN length(p)`
on the WASM surface — were still being rejected at admission by the 500-hop
DFS guardrail even though they execute as `O(V + E)` BFS.

## Decision

1. **Exempt trail-or-stricter shortest-path selectors and functions from the
   hop-depth admission limit.** At statement admission
   (`relate_front::validate::structure::traversal`):
   - A `PatternPath` whose selector is `ANY SHORTEST`, `ALL SHORTEST`, or
     `SHORTEST k [GROUPS]` (including `MATCH p = shortestPath(...)` and
     `MATCH p = allShortestPaths(...)`, which set
     `is_shortest_path_function`) is exempt from `max_traversal_depth`
     unless the enclosing `MATCH` uses `REPEATABLE ELEMENTS` or the path
     explicitly specifies `WALK` mode.
   - Expression-form `shortestPath(...)` and `allShortestPaths(...)`
     (`ExprKind::ShortestPath`) are likewise exempt.
   - Under `DIFFERENT RELATIONSHIPS` (default trail semantics) and stricter
     modes (`ACYCLIC`, `SIMPLE`), a path cannot repeat relationships, so
     depth is naturally bounded by the live relationship count `|E|` and
     execution runs on the iterative BFS shortest-route engine (or, if
     declined, the explicit-stack GPM walk). Under `WALK` or
     `REPEATABLE ELEMENTS`, relationships may repeat arbitrarily up to `N`,
     so explicit bounds remain subject to `max_traversal_depth`.
2. **Keep `MAX_TRAVERSAL_DEPTH = 500` as the default for general
   enumeration.** Non-shortest-path explicit bounds (`MATCH (a)-[*1..N]->(b)`,
   quantified path patterns without a shortest-path selector, pattern
   predicates, pattern comprehensions, and `WALK` / `REPEATABLE ELEMENTS`
   patterns) retain the 500-hop default as an anti-DoS guardrail against
   accidental exponential DFS enumeration.
3. **Raise `MAX_TRAVERSAL_DEPTH_CEILING` from `2,000` to `10,000`.** With
   per-hop native stack recursion eliminated across every walker, the 2,000
   ceiling is no longer needed for WASM stack safety. Raising the ceiling to
   10,000 lets callers opt into deep explicit walks (e.g. long chains or
   ported analytical queries) via `--max-traversal-depth`,
   `RELATE_MAX_TRAVERSAL_DEPTH`, or `OpenOptions::max_traversal_depth`
   without risking a native stack overflow on any supported surface.
4. **Update stale comments and user-facing docs.** Replace the outdated
   "recursive walker / native stack overflow" explanations in
   `relate-core::traversal`, `relate-front::validate::structure::traversal`,
   CLI `--help`, and the API/reference docs with the accurate framing: the
   limit is a traversal-work safety guardrail, every walker runs on an
   explicit heap stack, and trail-or-stricter shortest-path queries are
   exempt.
5. **Small-stack deep-walk verification.** Maintain 1 MiB worker-stack tests
   covering both a 600-hop `ANY SHORTEST` query under the default 500 limit
   and a 3,000-hop general variable-length walk (above the retired 2,000
   ceiling and the historical ~2,700 debug-WASM abort threshold).

## Alternatives considered

- **Remove `MAX_TRAVERSAL_DEPTH` and `MAX_TRAVERSAL_DEPTH_CEILING`
  entirely.** Rejected: even without a stack-overflow crash, an accidental
  `REPEATABLE ELEMENTS ((a)-[e]->(b)){1,1000000}` or unboundedly deep DFS
  bound on a cyclic graph is a CPU/memory DoS hazard. Keeping a 500 default
  and a raisable 10,000 ceiling preserves fast admission-time protection
  while unblocking deep chains.
- **Exempt `WALK` and `REPEATABLE ELEMENTS` shortest-path selectors too.**
  Rejected: `shortest_route` declines `WALK` and `REPEATABLE ELEMENTS`
  because repeated edges can produce arbitrarily long paths; leaving them
  under `max_traversal_depth` keeps the `REPEATABLE ELEMENTS {1,1000000}`
  guardrail intact.
- **Keep the 2,000 ceiling and only add the shortest-path exemption.**
  Rejected: 2,000 was derived purely from the now-eliminated recursive
  walker's debug-WASM abort (~2,700 hops). Keeping an obsolete stack ceiling
  blocks legitimate non-shortest-path chain queries above 2,000 hops for no
  technical reason.

## Consequences

- `MATCH p = ANY SHORTEST (:C {id: 0}) ((a:C)-[:NEXT_TO]->(b:C)){1,600}
  (:C {id: 600})`, `ALL SHORTEST`, `SHORTEST k`, and `shortestPath(...)` /
  `allShortestPaths(...)` under default trail semantics succeed out of the
  box without raising `max_traversal_depth`.
- General explicit variable-length bounds above 500 still fail fast at
  admission with `TraversalDepthExceeded` (surface-neutral wording), and
  callers can raise the limit up to 10,000.
- `ADR-0466`'s 2,000 ceiling and uniform shortest-path rejection are
  superseded by this ADR; `ADR-0466` carries a **Later references** note
  pointing here.
