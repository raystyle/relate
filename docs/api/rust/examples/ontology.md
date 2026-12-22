# Ontology example

Run with `cargo run -p relate --example ontology`.

The example opts in by setting `RELATE_PREVIEW=ontology` before
`Database::open` (ADR-0378): the four `db.ontology.*` procedures are
preview-gated, so without that opt-in every call fails with:

```text
semantic error: SemanticError: preview feature 'ontology' is not enabled: set RELATE_PREVIEW=ontology
```

`SHOW PROCEDURES` omits the four rows while the opt-in is off and lists
them once it is set. Deployments that manage the ontology opt in
through any of the three additive sources (ADR-0719): the variable in
the host or server environment, the typed `OpenOptions.preview` field
(see [the preview opt-in example](preview_opt_in.md)), or a
`relate.yaml` with `preview: [ontology]` committed beside the store.

The `db.ontology.*` procedures (ADR-0121, ADR-0226, ADR-0227, ADR-0229,
ADR-0378) manage the store's single ontology document, their contracts
revised (ADR-0667 — see the
[ontology procedures reference](../../../reference/ontology-procedures.md)).
In the example: `set` validates a YAML document in the published
Ontology Graph Spec 1.1.0 shape and stores its canonical form; `get`
returns it re-rendered in the requested format (`yaml` by default,
`json`); `apply` converts it to the database's current graph type with
`ALTER CURRENT GRAPH TYPE SET` semantics and answers its delta row — the
applied model's name, the constraints created and dropped, and the parts
without a graph-type equivalent — failing when existing data violates it
before anything is applied; and a `null` `set` argument clears the stored
ontology, the same clear `drop` pushes. A relationship `type` the
document declares across several `relationships` entries — one type,
several endpoint pairs — defines no graph type at all: the document
applies, the type still seeds the vocabulary, and its relationships stay
writable under any labels, with no endpoint or property rows enforced for
it (ADR-0668). The stored document is the sole source of truth,
reachable only through the procedures on `neo4j`: the opt-in adds no
namespace (ADR-0830), so `SHOW DATABASES` lists the two CE rows with it
set as without it.
