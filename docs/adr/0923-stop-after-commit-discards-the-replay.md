---
type: adr
area: engine
claim: 61c19aae9f234428234b31311821791877338a0b
date: 2026-12-15
deciders: Relate maintainers
name: 0923-stop-after-commit-discards-the-replay
status: accepted
tags:
  - executor
  - bolt
  - http
title: a consumer's stop after a committed write discards the rest of the replay
REFERENCES:
  - "[[adr/0682-engine-batch-consumer]]"
---

# a consumer's stop after a committed write discards the rest of the replay

No new vocabulary is introduced: `BatchFlow::Stop`, the replay, the
summary and its bookmark keep the names [ADR-0682](./0682-engine-batch-consumer.md)
and the engine already use.

## Context

[ADR-0682](./0682-engine-batch-consumer.md) hands a statement's batches to
a caller-supplied consumer. Decision 2 says the consumer can answer *stop*,
the walk ends and the statement is cancelled. Decision 6 keeps a statement
that writes unstreamed and defers its stop semantics to a later ADR.

A write with a `RETURN` therefore materializes its result, commits, and
only then **replays** the rows to the consumer in bounded batches (the
consumer the engine never engaged, in batches of at most `BATCH_ROWS`). The
commit comes first: by the time the first replayed row reaches the consumer
the write is durable and the summary carries its bookmark.

Today a `Stop` answered during that replay returns the cancelled error. The
caller is told a statement was cancelled whose effect is already committed.
Bolt's `DISCARD` and an HTTP client that disconnects both reach the engine
as `Stop`, so a client that merely wants fewer rows sees a cancelled write
that in fact happened.

Neo4j's auto-commit transaction commits when the result stream ends.
Cancelling before that point (a `RESET` or a terminate) rolls the
transaction back. `DISCARD` of the remaining records is a normal outcome:
the server skips the rest, the transaction still commits and the client
receives a success summary. A client can never be told "cancelled" for a
write that committed.

## Decision

1. **Stop after the commit point is a discard.** When a consumer answers
   `Stop` during the replay of a write that has already committed, the
   engine stops sending rows, drops the unsent remainder and returns `Ok`
   with the statement's summary: the bookmark is set and the write is
   durable. It is not an error and not a cancellation.
2. **The fact is typed.** "Already committed" is the result's own bookmark
   (an auto-commit write that committed carries one), not a flag the
   replay derives or a string match.
3. **A cancel token after the commit point is ignored.** The replay does
   not consult the cancel token; a token that fires once the write has
   committed neither rolls anything back nor turns the answer into an
   error. Cancelling a statement means stopping it before its commit.
4. **Everything else keeps cancel-on-Stop.** A read-only statement has
   nothing durable, so `Stop` still ends it as cancelled. A statement
   inside an explicit transaction has no bookmark until `COMMIT`, so a
   `Stop` during its replay is still cancelled and the transaction stays
   the caller's to roll back or commit. `EXPLAIN` and catalog commands
   produce no committed write and are unchanged.
5. **One replay loop.** Replay of a materialized result is one batch loop
   shared by the executor's terminal and the connection's collector, each
   layer keeping its own memory charge. The discard rule lives in the
   connection layer, where the commit fact is known.

## Consequences

- A consumer that stops early on a committed write gets a success summary
  and a durable write, as Neo4j answers a `DISCARD` after the commit.
  Bolt and HTTP clients that discard or disconnect on such a statement see
  success, not a cancelled error.
- The behavior change is narrow: an auto-commit write that committed and
  whose `RETURN` produced more rows than one batch, when the consumer
  answers `Stop`. Reads, explicit transactions, `EXPLAIN` and catalog
  commands are unchanged.
- It refines [ADR-0682](./0682-engine-batch-consumer.md) decision 2 (stop
  cancels the statement) for the one case it could not yet describe: a stop
  after the commit. It does not stream writes before the commit, so
  decision 6's reasons (rows from a statement that did not happen,
  publication guard held across the statement) stand.
- No new memory or per-row cost: the replay's batch chunking and charge
  paths do not change.
- The `BatchFlow::Stop` documentation and `docs/api/rust/spec.md` state
  the rule and its one exception once.

## Open questions

None.
