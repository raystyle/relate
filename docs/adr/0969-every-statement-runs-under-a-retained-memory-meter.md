---
type: adr
area: engine
claim: 4b0414a45f9632ba33b639504d17c4d2f08e658d
date: 2026-12-21
deciders: Relate maintainers
name: 0969-every-statement-runs-under-a-retained-memory-meter
status: proposed
tags:
  - executor
  - memory
  - security
  - testing
title: Every statement runs under a retained-memory meter with a default cap
REFERENCES:
  - "[[adr/0352-drop-processing-byte-limits]]"
  - "[[adr/0452-workspace-limit-enables-admission]]"
  - "[[adr/0463-expression-allocation-budget]]"
  - "[[adr/0555-operators-stream-rows-never-accumulate]]"
  - "[[adr/0796-scoped-thread-safe-token-ledger-and-parallel-morsel-agg]]"
  - "[[adr/0817-graph-capacity-refusal-names-request-and-flag]]"
  - "[[adr/0871-profile-peak-working-set-per-operator-and-statement]]"
  - "[[adr/0958-code-shape-rules-are-an-xtask-gate]]"
---

# 0969: Every statement runs under a retained-memory meter with a default cap

## Context

A statement's memory is bounded today by three mechanisms that were built
at different times and do not form one guarantee.

- [ADR-0463](./0463-expression-allocation-budget.md) caps **one
  allocation** an expression builds. It deliberately keeps no
  statement-wide running total, and `charge_expression` only refuses and
  records telemetry. `charge_retained` extends the same check to one
  retaining container's running size.
- The logical workspace ledger (`TokenLedger`, `WorkspaceCharge`,
  [ADR-0796](./0796-scoped-thread-safe-token-ledger-and-parallel-morsel-agg.md),
  [ADR-0871](./0871-profile-peak-working-set-per-operator-and-statement.md)) is a statement-wide
  meter of retained bytes, charged by group tables, distinct sets, sort and
  top-k buffers, join build sides and the other retaining structures
  [ADR-0555](./0555-operators-stream-rows-never-accumulate.md) names. It is
  installed for a statement only when the shared workspace pool is
  configured ([ADR-0452](./0452-workspace-limit-enables-admission.md),
  which states the engine invents no default pool) or the statement is
  profiled, where it tracks without a cap. With neither, no ledger is
  installed and every charge is a no-op.
- [ADR-0352](./0352-drop-processing-byte-limits.md) dropped a per-query
  byte limit because a byte estimate is not resident memory, and a
  conservative charge refuses work that would have fit.

So by default a statement that retains memory the executor forgot to
charge runs until the allocator fails, and nothing checks that the ledger
tracks what an operator really holds. An audit of the bug history for this
decision read the fixes of 50 resource and hang bugs: five are the kind
the meter in this ADR would have flagged (a `collect` that left spare
slots per row uncharged to the ledger, collect and percentile bytes billed
to the expression cap but not to the ledger, a fused map retained outside
the pool, a range charged at the next power of two so lists under the cap
were refused, and a kernel that materialised every multi-hop binding),
eight are partly in scope, and 37 are not: retention that was charged but
needless, memory outside any statement (a follower, a request decoder, the
store's open path), and time or stack bugs. The largest group of the 37, retention that was charged and refused loudly but never
needed to be held, is not an accounting error at all: a meter, even a
perfect one, reports it faithfully. It is a violation of
[ADR-0555](./0555-operators-stream-rows-never-accumulate.md), and is caught
by a different tool, the flatness oracle of point 4. The meter is a
completion of the accounting, not a remedy for every memory bug, and the cap in point 6
bounds the same retained state for the deployments that never configured
a pool. Input decoding before a statement starts is outside it. No test today
says that the meter tracks what a plan operator really retains, in either
direction.

## Decision

A statement always runs under a retained-memory meter, the meter is held
to the memory the operators really retain by a measured oracle, and a
default cap on it is on unless a deployment opts out. This completes the
ledger that exists; it does not add a second meter.

1. **One meter, retained bytes.** The statement's ledger of retained
   logical workspace bytes is the meter. Transient per-allocation values
   keep the ADR-0463 per-allocation cap and are not summed into the
   statement total: adding transients would over-count and refuse work that
   fits. `charge_retained` feeds the ledger, so the retaining container's
   running size and the statement meter are one fact.
2. **Always installed.** A statement without a configured pool or PROFILE
   gets a statement-scoped ledger as well. The cross-statement pool of
   ADR-0452 is unchanged and stays opt-in; this is the per-statement bound.
   If measurement shows the always-installed ledger costs too much, a
   counter-only ledger (no pool call per quantum) serves the statements
   with no pool.
3. **Every retaining path is charged, and a test proves the meter against
   the allocator.** A counting-allocator oracle runs each plan operator
   over a scaled input and checks the meter's peak against the allocator's
   real retained peak, from both sides: a meter below the real peak is an
   uncharged path; a meter far above it is an over-charge that will refuse
   work that fits. The operators are enumerated from the physical plan's
   variants with an exhaustive match, so an operator added without a case
   or a stated reason fails to compile. Because worker threads of a
   parallel morsel run allocate too, the oracle counts process-wide inside
   a scoped measurement window and runs its cases serially in one binary,
   not through a thread-local counter.
4. **A flatness oracle for the ADR-0555 rule.** Two separate tools, not
   one: the meter of points 1 to 3 says how many bytes a statement
   retains and whether that number is true; the flatness oracle says
   whether an operator should retain at all. Every plan operator is
   classified, by the same exhaustive match, as a declared breaker (sort,
   collect, distinct, a join's build side, aggregation, and the others
   ADR-0555 names), a non-breaker, or an operator with no retaining state.
   The oracle runs each case at N and 8N input rows in the same
   measurement window; a non-breaker's real peak must stay flat
   (`peak(8N) <= peak(N) * 1.5 + a small constant`), and a breaker's
   meter must track its real peak. A non-breaker that grows with its input
   is a streaming regression whether or not it is charged. The oracle
   starts report-only and becomes an assertion in a later change, with
   seeded canaries: re-introducing a known materialisation must fail it.
5. **A shrink-only ratchet on uncharged retaining constructs.** The
   executor has on the order of a thousand raw allocation sites, almost all
   transient, so a ban on raw `Vec`/`HashMap` is not possible. The code
   shape gate ([ADR-0958](./0958-code-shape-rules-are-an-xtask-gate.md))
   gets a rule that counts retaining constructs in marked positions
   (operator state fields, row vectors that cross operator boundaries)
   that do not use the charged types, holds the count against a seeded
   allowlist, and lets it only shrink.
6. **A default per-statement cap.** The cap is one knob,
   `statement_memory_limit` (`--statement-memory-limit SIZE`,
   `RELATE_STATEMENT_MEMORY_LIMIT`, `OpenOptions`, the wasm open
   parameter), with the graph cap's grammar and resolution order. It is
   on by default; an explicit opt-out value turns it off. A refusal is the
   existing typed capacity error naming the request and the flag
   ([ADR-0817](./0817-graph-capacity-refusal-names-request-and-flag.md)).
   The numeric default is recorded in this ADR before it moves to
   `accepted`, from the measured peak of the query-latency suite and the
   spec harness plus headroom, never chosen in advance.

**Requires owner approval of the default value and the contract change.**
Point 6 changes a behavioural contract on every surface: a statement that
retains more than the default today succeeds or fails on the allocator and
afterwards fails with a typed refusal. It is the one point that must be
approved explicitly, in this ADR and in the pull request that lands it.
Points 1 to 5 add accounting, tests and a ratchet and change no result.

**Relation to earlier decisions.** This partially supersedes
[ADR-0352](./0352-drop-processing-byte-limits.md) for the retained memory
of one statement: that ADR's finding that an estimate is not resident
memory is answered by point 3, which measures the meter against the
allocator instead of trusting an estimate, and its concurrency caps stay.
It partially supersedes the "no statement-wide running total" decision of
[ADR-0463](./0463-expression-allocation-budget.md) for retained containers
only; the per-allocation cap for transient values is unchanged. It
supersedes the "no default pool" sentence of
[ADR-0452](./0452-workspace-limit-enables-admission.md) only for the
per-statement bound, not for the shared pool. Each of those ADRs gets a
**Later references** note when this one is accepted.

## Alternatives considered

- **Keep admission opt-in and only fix the charging gaps.** Rejected: the
  gaps are found by bugs, one at a time, and the default process still runs
  to an allocator failure. A meter nobody has to turn on is the one that
  holds.
- **Sum transient allocations into the statement total.** Rejected: a
  transient value is dropped before the statement ends, so the sum
  over-counts, which is the false-refusal class above.
- **Estimate bytes up front instead of metering retained state.**
  Rejected: this is the ADR-0352 failure; the estimate is not resident
  memory.
- **A global cap on the process allocator.** Rejected: it refuses by
  failing an arbitrary allocation, not with a typed error at a statement
  boundary, and it cannot say which statement was too large.
- **Ban raw collections in the executor.** Rejected as unenforceable (see
  point 5); the ratchet makes the uncharged set only shrink.

## Consequences

- Retaining operators and structures are accounted in one place; a new one
  is either charged or visible as a ratchet entry.
- The oracle gives a number per operator for how far the meter is from the
  allocator. Those numbers set the default cap and may show operators that
  need their charge corrected before the cap is safe to turn on. Corrected
  charges can change which statements near a cap are refused; that is the
  purpose, and is released with the default.
- The always-installed ledger has a cost on every statement. It is gated by
  the query-latency bands before the default is turned on.
- Slices land in this order, each after this ADR is accepted unless stated:
  the measurement harness (meter against allocator, and flatness at N and
  8N) and the audit of uncharged sites change no behaviour and land first,
  report-only; the flatness assertion with its seeded canaries follows;
  unifying `charge_retained` with the
  ledger and closing audited gaps, one operator family per change; the
  always-on ledger and the default cap, which needs the approval above;
  the ratchet. The flatness oracle and the meter are independent: either
  can land and be gated without the other, and the cap does not wait for
  the flatness assertion.
- Storage-side memory (open-time peak, checkpoint decode) and cancellation
  latency that is not memory growth are not covered by this meter and keep
  their own gates.
