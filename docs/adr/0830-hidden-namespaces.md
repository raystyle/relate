---
type: adr
area: engine
claim: 67b2e890a07262205092f201b87f9c9461fbd7e7
name: 0830-hidden-namespaces
status: accepted
tags:
  - namespaces
  - ontology
title: Hidden namespaces, with `system_ontologies` the first
REFERENCES:
  - "[[adr/0116-fixed-namespaces-community-edition-semantics]]"
  - "[[adr/0229-remove-system-ontologies-cypher-surface]]"
  - "[[adr/0276-store-level-databases-catalog]]"
  - "[[adr/0378-ontology-procedures-preview-gate]]"
  - "[[adr/0554-dash-bearing-element-id-segment]]"
SUPERSEDES:
  - "[[adr/0593-system-ontologies-visibility-preview-gate]]"
---

# ADR-0830: Hidden namespaces, with `system_ontologies` the first

## Context

Of [ADR-0116](./0116-fixed-namespaces-community-edition-semantics.md)'s three fixed namespaces, [ADR-0229](./0229-remove-system-ontologies-cypher-surface.md) left
`system_ontologies` listed but not queryable: it holds no
graph, every statement routed there fails 42N17, and the ontology
document it names lives behind the `db.ontology.*` procedures, which
run on `neo4j`. [ADR-0593](./0593-system-ontologies-visibility-preview-gate.md) then tied its visibility to the `ontology`
preview opt-in. With the opt-in set, callers still see a database they
can do nothing with: `SHOW DATABASES` lists it, `USE` and connect
accept it, and the only answer is a refusal. No Neo4j edition lists
such a database either.

The store still needs the namespace: the durable databases catalog
([ADR-0276](./0276-store-level-databases-catalog.md)) carries its entry, and older stores must keep opening.
Other internal namespaces may follow the same shape.

## Decision

A fixed namespace is either **listed** or **hidden**. One table in the
namespace registry holds that fact, and every consumer reads it from
there. `system_ontologies` is hidden always, whatever the preview set.
A future hidden namespace adds its row and nothing else.

- **Hidden means not nameable by callers.** `SHOW DATABASES` omits the
  row and the named `SHOW DATABASE` form finds nothing. `USE`, session
  connect (typed and by name), `set_namespace`, `ALTER DATABASE` and
  every surface's namespace input (CLI `--namespace`, Python, C ABI)
  treat the name as unknown, with each site's ordinary unknown-database
  error. Help text, error hints and docs do not list it.
- **Hidden namespaces have no element-id segment.** An id naming one
  would let `db.nameFromElementId` return the name. `rl-onto`
  ([ADR-0554](./0554-dash-bearing-element-id-segment.md)) is retired: no element ever carried it, since the namespace
  holds no graph. An id using it now reads as naming no database.
- **The store keeps the namespace.** The durable catalog entry, its
  format and catalog-name matching are unchanged. Stored-name matching
  sees every namespace. Caller-facing resolution sees only listed ones.
- **The not-queryable gate is retired.** Nothing can route a statement
  to a hidden namespace, so ADR-0229's 42N17 gate and its authored text
  are deleted.
- **The preview coupling is removed.** The `ontology` opt-in gates the
  `db.ontology.*` procedures only, as [ADR-0378](./0378-ontology-procedures-preview-gate.md) first had it. The
  namespace-to-feature mapping goes away.

## Alternatives considered

- **Keep [ADR-0593](./0593-system-ontologies-visibility-preview-gate.md)'s opt-in visibility.** Rejected: under the opt-in
  the listing still advertises a database whose every answer is a
  refusal.
- **Remove the variant from the public namespace type.** Rejected:
  breaks the public API and the catalog's typed keys for no caller
  benefit. Hiding gives the same observable result.
- **A per-namespace check at each site.** Rejected: the same fact spelled
  in several places drifts. One table, derived predicates.
- **Keep the 42N17 gate as defence.** Rejected: unreachable code that
  still advertises the procedures by name.

## Consequences

- **Breaking for opt-in users:** `system_ontologies` no longer shows
  with `ontology` set; `USE system_ontologies` and the `rl-onto` id
  route fail as unknown. A changelog fragment records it.
- The `db.ontology.*` procedures are unaffected: same gate, same
  target, same stored document.
- Existing stores open unchanged; the listing is the two CE rows.
- The spec harness's multi-database scenarios see two rows with or
  without the opt-in.
