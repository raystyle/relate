---
type: adr
area: engine
claim: c975b775c6a9c4838e7bb7a8bb68b1a95984a374
date: 2026-12-13
deciders: Relate maintainers
name: 0916-plan-warnings-carry-notification-severity
status: accepted
tags:
  - observability
  - planner
title: A plan node's warnings carry the severity of their notification kind
REFERENCES:
  - "[[adr/0363-query-notifications]]"
  - "[[adr/0344-query-plan-node-tree-and-per-operator-metrics]]"
  - "[[adr/0359-single-plan-renderer-at-the-boundary]]"
  - "[[adr/0400-plan-table-presentation-lives-with-consumer]]"
---

# ADR-0916: A plan node's warnings carry the severity of their notification kind

## Context

A plan node's typed warnings (`CartesianProduct`, `AllNodesScan`,
`LabelDisjunctionScan`, `EstimationMiss`) appear in two outputs: the plan
(the `Warnings` column and footer of the table, the `warnings` list on the
node in the plan JSON) and the statement's notifications. The notification
for each of these kinds is `INFORMATION`
([ADR-0363](./0363-query-notifications.md), matching Neo4j for
`CartesianProduct`), while the plan calls the same finding a warning. An
application that reads both must pick "information" or "warning", and either
choice contradicts one output. The plan's entry carries only the warning's
name, so the plan alone cannot say how serious the finding is.

The two outputs already share one classification: each warning projects to a
notification kind, and the kind's row holds the severity. The plan simply
does not expose it.

## Decision

1. **Each entry of a node's `warnings` list gains a `severity` field**,
   `INFORMATION` or `WARNING`, read from the severity of the notification
   kind the warning projects to. There is no second severity table: the plan
   asks the notification kind's row.
2. **Names stay.** The `Warnings` column, the `Warnings:` footer and the
   `warnings` key keep their names and shape. `warnings` means the findings
   attached to an operator, of any severity; the entry's `severity` is
   authoritative for how serious one is, and agrees with the severity of the
   matching notification.
3. **Notification severities do not change.** The kinds keep the severities
   ADR-0363 gives them, including Neo4j parity for `CartesianProduct`.
4. **The text table is unchanged.** The column and footer carry the message
   only; severity is a machine-readable field.
5. **Notification kinds that are not plan warnings** (for example
   `MissingIndex`) are not in `warnings` and need no change.

## Consequences

- The field is additive: a reader that ignores unknown keys is unaffected;
  a reader that compares whole warning maps sees one more key. The plan JSON
  grows by one short string per warning on warned operators only.
- The plan JSON on every surface that exposes `warnings` (the Rust API, the
  C ABI and its language clients, Bolt, HTTP, the CLI) carries the field,
  because they all pass the same serialized node through.
- Tests pin, for every warning variant, that the plan entry's severity equals
  the severity of its notification, so a new warning cannot disagree.
- Docs: the plan-warnings sections of the CLI, Bolt, HTTP and Rust specs and
  the plan JSON description name the field; a changelog fragment.

## Alternatives considered

- **Raise these kinds to `WARNING`.** Rejected: it breaks the Neo4j parity
  ADR-0363 chose (code and severity as Neo4j reports them) for every driver
  that reads the notification.
- **Drop or rename the `Warnings` column and the `warnings` key.** Rejected:
  it breaks the plan JSON shape and the table for a naming mismatch that a
  per-entry field resolves.
- **A severity table in the plan layer.** Rejected: a second table beside
  the notification rows would drift; the plan derives from the row.
