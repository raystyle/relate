# Classify example

Run with `cargo run -p relate --example classify`.

`Connection::classify` is the access gate's classifier: it plans the
statement **as sent** — no `EXPLAIN` keyword wrapped around the caller's
text — with the call's parameters bound, and returns the `EXPLAIN` run's
result shape: the plan-derived `header.query_type` (ADR-0162/ADR-0332), the
structured plan tree (ADR-0359) and the plan-time notifications (ADR-0363),
with no columns or rows of its own. Classification never executes what it
plans: a planned write leaves the graph untouched, and a caller-typed
`PROFILE` takes the same plan-only path (a `PROFILE` statement executes
through normal dispatch only when actually run), so a gate can classify
`PROFILE CREATE (n)` as the write it wraps without creating anything. A
caller-typed `EXPLAIN` needs no special handling — its inner statement is
what plans.

Because the statement is parsed as sent, a syntax error echoes the caller's
own text with the caret at the caller's own column — byte-identical to the
error `Connection::query` reports for the same statement — instead of
quoting an `EXPLAIN`-prefixed text the caller never sent.

The MCP tools' read/write gate and the HTTP Query API's `READ` transaction
guard classify through it. The example checks the query type of a read and
a write, binds a parameter, proves both write forms execute nothing, and
asserts the syntax-error text equals the plain run's.
