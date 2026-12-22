---
type: adr
area: engine
claim: fb280c1492264de17c7271e47da6b3fc4227d378
date: 2026-12-21
deciders: the maintainers
name: 0979-planning-polls-the-statement-token
status: accepted
tags:
  - cancellation
  - statement-timeout
  - planning
title: Planning polls the statement's cancellation token through an armed thread-local
REFERENCES:
  - "[[adr/0692-statement-timeout]]"
  - "[[adr/0111-engine-bounded-execution]]"
  - "[[adr/0259-query-execution-stack-provisioning]]"
---

# ADR-0979: Planning polls the statement's cancellation token through an armed thread-local

## Context

The statement deadline (ADR-0692) and a host's cancel arm a
`CancelToken` before a statement runs, but only execution polls it:
parse, lowering, binding and planning ran to completion whatever the
budget. A statement whose planning is superlinear in its nesting held its
worker past `--timeout` indefinitely (nested `EXISTS { … }` took time
doubling per level; depth 26 ran 9 s under a 2 s timeout, depth 28 more
than 100 s). The walk itself is fixed on its own, but any later
superlinear planning pass would again escape the documented contract that
the timeout bounds the statement.

## Decision

1. **The token is armed for a statement's admission only.** Every running
   statement admits through one helper (`admit_running`: the worker body,
   a stale-plan retry and the asserted-stack fast path), which arms the
   statement's token with `relate_core::arm_planning_poll`, runs the
   admission (parse, lowering, binding, planning) and disarms on return.
   Execution is never armed: its runtime walks must not read a pruned
   result, and execution already polls the token itself.
2. **The clause-tree walk polls it.** `walk_query_at`, the one descent
   every planner-side walk of the IR rides, asks `planning_pruned()` per
   visited body. The answer reads the token every 64th call and **latches
   true** once it is cancelled; a pruned walk returns without descending,
   so a superlinear recursion collapses to one return per open frame.
3. **The stage boundary fails the statement.** At the end of
   `admit_running`, `check_planning()` returns the
   typed cancellation error, rewritten as `TimedOut` when the deadline was
   the cause, exactly as an execution-time cancellation is. A pruned walk's
   result is incomplete and is never consumed: the boundary check runs
   before any consumer, and no walk descends after the latch.

The poll state is an explicit enum (`Unarmed`, `Armed`, `Tripped`), not
booleans.

### Why an armed thread-local and not a parameter or a visitor budget

- **Reach.** The walks run from nine call sites in three engine crates
  behind pure functions whose signatures return name sets, not results.
  A budget parameter means changing every one of those APIs and each
  caller above them; a missed site is silently unbounded. The one descent
  (`walk_query_at`) is where all of them already meet, so one poll there
  covers present and future walkers.
- **Where "ambient" is safe.** Planning runs on the connection's worker
  thread by contract (ADR-0259), and the guard scopes the token to one
  statement and restores on drop (including a nested arm). A walk on a
  thread nothing armed (a test, a tool) polls nothing and behaves exactly
  as before.
- **No new error path.** The walks return `ControlFlow<B>` for the caller's
  own `B`, which a generic descent cannot construct; pruning plus the
  boundary check keeps every walk's signature and the "walk never fails"
  contract, with one place that turns cancellation into an error.

## Consequences

- **A behavioural change, not a breaking one.** The signatures, error
  variants and wire shapes are unchanged, and the contract already said the
  timeout bounds the statement. What changes is the set of statements it
  ends: a statement that used to finish after a slow parse or plan, past its
  budget, now fails with `TimedOut` (or `Cancelled`). Only a caller that
  sets a timeout, and whose statement spent longer than that timeout
  planning, can observe it; the served default (30 s) is far above any
  planning time but the pathological ones this closes. Every surface's
  statement-timeout section states that the budget covers planning.

- A statement cancelled or past its deadline during planning ends within
  one poll stride of the token firing, on every surface.
- The walk gains one thread-local access per visited body when armed (a
  counter bump; the token is read every 64th body).
- The plan-only paths (`classify`, `explain_plan`) were not armed by the first change; see Later references.
- A planning stage that does not use the shared descent (a hand recursion,
  the parser) is bounded only by the boundary check after it; each such
  stage found superlinear is given its own poll point on the same
  mechanism.
- No wire or API shape changes: the existing `Cancelled` / `TimedOut`
  errors, now also raised for a statement cancelled while planning.

## Later references

- `classify` and `explain_plan` (the HTTP `READ` gate and the MCP tools plan through `classify`) now run under a statement token: the connection's statement deadline and cancel handle are armed over it and the same planning poll is armed around their admission, so they end at the planning boundary with `TimedOut` / `Cancelled` like a running statement. No signature changes; the mechanism is this ADR's.
