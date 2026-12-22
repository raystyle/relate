# Ontology Procedures Reference

The `db.ontology.*` procedures manage the store's single ontology document:
one Ontology Graph Spec document for the user database `neo4j` — the sole
stored source of truth; no graph is derived from it, and no database
exposes it
([ADR-0116](../adr/0116-fixed-namespaces-community-edition-semantics.md),
[ADR-0120](../adr/0120-ontology-document-persistence.md),
[ADR-0121](../adr/0121-ontology-procedures.md),
[ADR-0226](../adr/0226-ontology-mappings.md),
[ADR-0227](../adr/0227-ontology-document-format.md),
[ADR-0228](../adr/0228-ontology-list-property-types-closed.md),
[ADR-0229](../adr/0229-remove-system-ontologies-cypher-surface.md),
[ADR-0364](../adr/0364-ontology-spec-main-gate.md),
[ADR-0378](../adr/0378-ontology-procedures-preview-gate.md),
[ADR-0667](../adr/0667-ontology-procedure-parity.md),
[ADR-0744](../adr/0744-ontology-spec-read-range-gate.md),
[ADR-0830](../adr/0830-hidden-namespaces.md)). No database
argument — each procedure acts on the database it is executed against
(the session database or the `USE` target). The procedures' code ships
in every build: all CLI bundles, the Rust crate, the language bindings,
Bolt and the WASM artifact (ADR-0121 §6); only callability is gated,
because calling them requires the `ontology` preview opt-in (ADR-0378).
Once the opt-in is set, any caller may run every procedure — there is no privilege check (ADR-0121 §4).
Enabling the preview on a served store — `relate serve` exposing Bolt,
HTTP or MCP — exposes the four procedures, including the store-level
writers (`set` and `drop`), to every connected client.
`SHOW PROCEDURES` lists all four once the opt-in is set, and omits them
while it is not (see [Preview gate](#preview-gate)).

The four procedures' contracts — signatures, arguments, result columns,
error behavior, the stored document's form and the transaction rules —
are revised
([ADR-0667](../adr/0667-ontology-procedure-parity.md)): `SHOW
PROCEDURES` is the live rendering of the signatures and modes, and this
reference documents what the signatures do not: the
preview gate, the namespace rule, the accepted document shape, the storage
and checkpoint behavior, and `apply`'s validate-first data check. Since
[ADR-0744](../adr/0744-ontology-spec-read-range-gate.md) §4 the document
engine behind the procedures is the published spec library
(`ontology-graph-spec`): the accepted shape below is the shape the
library's embedded schema and core validation enforce, the canonical
form is the library's own encode, and the validation rows are the
library's texts. Always-on cost, measured at the library swap
(ADR-0744 §4), locally on the development host: the release WASM bundle
(`scripts/build-wasm.sh --mode release`, wasm-opt -Oz) grew from
7,338,237 to 8,496,988 bytes (+1,158,751, +15.8% raw; ~738 KB of it is
the `schema-validation` feature — jsonschema with the published schema
embedded — and ~421 KB the crate itself with its YAML reader; the
brotli-shipped delta is smaller). The pre-swap CI reference baseline
was 4,929,088 bytes on the CI host.

## Preview gate

The four procedures require `RELATE_PREVIEW=ontology` (ADR-0378) — the
one procedure family ADR-0371's registry gates without extending syntax,
because its contract tracks a non-final external spec. `Database::open`
resolves the comma-separated list once; unset or empty means off, and an
unknown name is a fail-closed open error. While the feature is off, every
`db.ontology.*` call fails with:

```text
semantic error: SemanticError: preview feature 'ontology' is not enabled: set RELATE_PREVIEW=ontology
```

`SHOW PROCEDURES` omits the four rows while the feature is off — in every
composed form — and lists them with unchanged signatures and modes once it
is on, so discovery never advertises a procedure that cannot be called. The
gate governs callability, not stored state: a store holding an ontology
still opens, replays (including `MDBWAL02` segments), checkpoints and
reloads with the gate off, and the stored document is served again once the
store is reopened with the opt-in. WASM builds have no process environment,
so they cannot enable the feature; the procedures are unreachable there
until a programmatic opt-in exists. The code itself still ships in every
build — no Cargo feature and no `cfg`.

The opt-in gates the procedures and the capability row below only; it
adds no database. `SHOW DATABASES` lists the two CE rows, `neo4j` and
`system`, with the feature on or off (ADR-0830).

## Capability listing

The same opt-in adds one row to `dbms.listCapabilities()`
(ADR-0561's listing of the engine's own capabilities):
`ontology.supported_version`, a STRING whose value is the highest
Ontology Graph Spec version this engine accepts — the same pin the
procedures validate against, today `2.0.0` (raised to 1.1.0 by
[ADR-0487](../adr/0487-ontology-graph-spec-1-1-0-bump.md), to 1.2.0 by
[ADR-0810](../adr/0810-ontology-graph-spec-1-2-0-bump.md), to 2.0.0 by
[ADR-0874](../adr/0874-ontology-graph-spec-2-0-0-bump.md); the ceiling
of the released-version read range
[ADR-0744](../adr/0744-ontology-spec-read-range-gate.md)). The entry
mirrors Neo4j's own capability of that name (ADR-0741), so ontology
tooling reads the supported spec version from either engine; the value
cannot drift from what `db.ontology.set` accepts because both read the
one pin. While the opt-in is off the row is absent and the listing
answers its four always-on rows unchanged — a content row, not a call
gate: `dbms.listCapabilities()` itself stays callable with the gate
closed. (Neo4j declares its row internal and lists it through the admin
`dbms.listAllCapabilities()`; Relate has only the public listing, so the
row appears there.)

```cypher
CALL dbms.listCapabilities() YIELD name, value
WHERE name = 'ontology.supported_version' RETURN value
```

## Procedures

The four procedures — `set`, `get`, `drop`, `apply` — and their contracts
are revised
([ADR-0667](../adr/0667-ontology-procedure-parity.md)): the
signatures, arguments and result columns are what `SHOW PROCEDURES`
renders under the opt-in, the error behavior is the current one, and
`apply` answers one result row describing what the statement applied.
What this reference adds on top of the live catalog is the accepted
document shape (below), the namespace and transaction framing, the
storage behavior, and `apply`'s validate-first data check.

### `db.ontology.set(ontology :: STRING)`

`ontology` is the document as a string, in JSON or YAML 1.2 (YAML is a JSON
superset; both syntaxes denote the same document and behave identically
after parsing). The accepted shape is the published Ontology Graph Spec
document (ADR-0364, raised to 1.1.0 by ADR-0487, to 1.2.0 by
[ADR-0810](../adr/0810-ontology-graph-spec-1-2-0-bump.md), to 2.0.0 by
[ADR-0874](../adr/0874-ontology-graph-spec-2-0-0-bump.md)), accepted from
any released version's canonical URI (today 1.0.0, 1.1.0, 1.2.0 and
2.0.0, re-stamped to the latest at `set`; ADR-0744). `set` runs the
document through the codec before anything is committed (ADR-0667):
a `null` or empty argument clears the stored ontology — the same clear
`drop` pushes — and a non-empty argument is validated and stored in the
codec's canonical form. An
invalid document fails the statement with the codec's user-facing
envelope, before any commit; a document whose canonical form exceeds
16 MiB is refused by the object envelope (ADR-0086, ADR-0120 §3). What
`set` does with a member the published shape does not carry — the
pre-bump spellings included — is the revised handling
([ADR-0667](../adr/0667-ontology-procedure-parity.md)).

#### Document shape

The shape is the published library's own contract (ADR-0744 §4): the
rows below name what its embedded JSON Schema and core validation
accept, and every refusal text a submission sees is the library's.

| Construct | Accepted shape |
| --- | --- |
| Root | required `schema`, `version`, `id`; `name` and `description` strings; `nodes` and `relationships` maps; `extensions`. `version` is any string, carried verbatim and never compared numerically. The root is closed: `$schema` and `$id` are not document members. |
| Node | keyed by node id; nullable `label` (shorthand for `labels.identifier`; a `label` naming a *different* label than `labels.identifier` is carried — both members survive); `labels` with nullable `identifier`, `implied`/`optional` string arrays and `extensions`; `properties` and `constraints` maps; `extensions`; `description`, `aliases`, `reference`. No `name` member since 1.1.0. |
| Relationship | keyed by relationship id; required `type`, `from`, `to` (a type-less entry fails validation — the library's schema requires the member); `properties` and `constraints` maps; `extensions`; `description`, `aliases`, `reference`. No `name` member since 1.1.0. |
| Endpoint (`RelationshipTarget`) | no required members; optional `node` and `label` strings; nullable `count`, `min_count`, `max_count` integers — the core validation refuses a negative count and a `count` combined with `min_count`/`max_count`. |
| Property | keyed by property id; optional `type` from the closed `Neo4jType` enum (absent defaults to `ANY`); nullable `dimension`; nullable `must_exist`, `unique`, `key` — a set flag expands into a constraint at decode, an explicit `false` is preserved; `one_of` array of strings or `pattern`, not both; `aliases` string array (descriptive); `description`, `reference`, `pattern`; `extensions`. No `name` member since 2.0.0 — removed, not deprecated: a property's database name is its id. A document still carrying the member is refused by the facade's direct set (the structural gate) and accepted-but-dropped by `set` (the codec's decode) — the stored form never carries one ([ADR-0874](../adr/0874-ontology-graph-spec-2-0-0-bump.md)). |
| Constraint | id-keyed map, one shape for node and relationship owners; required `type` (`EXISTS`, `KEY`, `PROPERTY_TYPE` or `UNIQUE`) and `properties` (string array; an `EXISTS`/`PROPERTY_TYPE` entry covers exactly one property, and every listed property must be declared on the owner); nullable `name`; `extensions`. |
| Extensions | closed objects: node `indexes` map plus optional `display` and `custom`; relationship `indexes` map and `custom`; property, labels and constraint `custom` only; document `data_source_tables` and `data_source_mappings` maps plus `custom`, and since 2.0.0 `tools` — a map of `Tool` entries (required `type`, `name`, `description`, `query`; optional `parameters`, each a `ToolParameter` with a closed `ToolParameterType` enum) declaring queries the ontology's tooling may surface, carried data the converter compiles to nothing; since 1.2.0 every data-source mapping entry (node, relationship, query) also carries `custom`; since 2.0.0 a `RELATIONSHIP` mapping entry may identify its endpoints by columns (`IdentifierMapping` entries, keyed by `relationship_column`) as an alternative to `from_node`/`to_node`, and the library's core validation checks mapping references — a mapping's node, relationship, table and column references must resolve inside the document ([ADR-0874](../adr/0874-ontology-graph-spec-2-0-0-bump.md)). A `custom` payload is booleans, integers, floats, strings, lists and maps with string keys — nulls are refused. |

A main-shaped document, abbreviated:

```yaml
schema: https://neo4j.com/docs/ontology-graph-spec/2.0.0/schema.json
version: "1"                     # string, not an integer
id: movies
nodes:
  Person:
    label: Person                # shorthand for labels.identifier
    properties:
      id:
        type: STRING
        key: true
      name:
        type: STRING
        must_exist: true
      role:
        type: STRING
        one_of: [actor, director]  # string items only
    constraints:
      person_role:
        type: EXISTS
        properties: [role]
        name: Person role
  Movie:
    label: Movie
    properties:
      title:
        type: STRING
        must_exist: true
relationships:
  ACTED_IN:
    type: ACTED_IN
    from: { node: Person }
    to: { node: Movie, max_count: null }
    properties:
      scene_id:
        type: STRING
    constraints:
      acted_in_scene:
        type: UNIQUE
        properties: [scene_id]
extensions:
  custom:
    owner: data-team
```

`one_of` items are strings; a non-string item is rejected. The
`Neo4jType` enum uses the spaced spellings `LOCAL TIME`, `LOCAL DATETIME`,
`ZONED TIME` and `ZONED DATETIME`; the pre-bump bare `TIME`, `DATETIME`,
`LOCALTIME`, `LOCALDATETIME` and `BYTES` tokens fail validation. Node,
relationship and property `aliases` are all accepted and descriptive.
Nullable fields accept `null` and mean "no value"; a `false` flag means
"not asserted" and is preserved in the stored form; names and
descriptions carry the library's length bounds (256 characters for a
name, 1024 for an element description, 64 Ki for the document's). How a
validated token converts at `apply` — which kinds widen, which
constructs have no graph-type equivalent — follows the revised mapping
([ADR-0667](../adr/0667-ontology-procedure-parity.md)); `apply`'s result
row reports the parts it skipped.

The canonical form `set` stores is the published library's own compact
JSON encode (ADR-0744 §4): the schema's members in the schema's order,
the `label` shorthand and the `key`/`unique`/`must_exist` flags expanded
into named constraint entries, an explicit `false` flag preserved, an
all-default `labels` object omitted, and an accepted older version's URI
re-stamped to the latest. The generated constraint entries carry the
library's spellings — the entry id `<kind>_<element>_<property>` and the
database name `<property>_<label>_<kind>` (the identifying label for a
node, the relationship type for a relationship; `_` doubled inside a
token, truncated to 800 UTF-16 units). A document's explicit constraint
entry whose id collides with a flag-derived id resolves the library's
way: the derived entry replaces it under that id.

The `set` path drops unknown members (ADR-0667) — a typo'd member never
reaches the store — while the direct facade
(`Database::commit_ontology_set`) and the markdown vault's committed
file reject them through the published schema. The validation rows a
refused submission sees are the library's texts: a schema violation
(closed shapes, required members, enums) from its embedded JSON Schema,
a core issue (resolving cross-references, cardinality sense, length
bounds) from its core validation set, each rendered as
`[<code>] <message> (<path>)` under the envelope head `The ontology
document failed validation.` — the first five rows, then an
ellipsis-and-count suffix. A decode failure renders the library's serde
message under the `decode` code. The envelope heads stay Relate's.

The cutover is a read range over the released spec versions
(ADR-0364 §1's exact-URI rule, raised to 1.1.0 by ADR-0487 §1, widened by
[ADR-0744](../adr/0744-ontology-spec-read-range-gate.md)):
a document whose `schema` URL names any released Ontology Graph Spec
version at its canonical base — today 1.0.0, 1.1.0, 1.2.0 and 2.0.0,
the list read from the library's own version facts — is accepted,
with the URL read the way the published spec library reads it
(surrounding whitespace, trailing slashes and a missing `schema.json`
are normalized away). An accepted older version is re-stamped: `set`
stores it in the canonical form the equivalent 2.0.0 document produces,
so the URI a reader sees is always the latest one. An unreleased or
unknown version — or a URL at any other base, including the retired
draft line — fails at the gate, and resubmitting a content-conforming
document is the migration. One removed member bites older submissions:
the property display `name` is gone in 2.0.0 — `set` (the codec path)
accepts such a document and drops the member, so the stored canonical
form never carries property `name`s, while the Rust facade's direct
`commit_ontology_set` refuses it at the structural gate
([ADR-0874](../adr/0874-ontology-graph-spec-2-0-0-bump.md)).
The shapes are not versioned: validation
always checks the latest published schema, so an older version's URI
never revives its retired members — `set` drops a 1.0.0-only member (a
node `name`, a constraint `label`, `tables`/`mappings`) from the stored
canonical form, and the typed gate behind the facade's direct set and
the vault's committed file fails the document on that member. A stored
older-URI document opens, renders in `get` as stored
and `apply`s like a same-shape latest document; the gate and structural validation
are set-time policy (ADR-0364 §4) only for documents that fail them.

A `set` replaces any currently stored ontology. The stored form — what
the codec keeps and what `get` re-renders from — is the library's
canonical form (above).

### `db.ontology.get(format = "yaml" :: STRING) :: (ontology :: STRING)`

Returns the stored document in the requested format, or `null` when no
ontology is set — exactly one row either way. The `format` argument and
the rendering of the stored document follow the revised contract
([ADR-0667](../adr/0667-ontology-procedure-parity.md)).

`get` reads the document the calling transaction sees; the transaction
framing is the revised one (ADR-0121 §3, as amended by
[ADR-0667](../adr/0667-ontology-procedure-parity.md)).

### `db.ontology.drop()`

Removes the stored ontology and succeeds when none is set.

### `db.ontology.apply()`

Converts the stored ontology to a CIP-176 graph type and applies it to
`neo4j` with `ALTER CURRENT GRAPH TYPE SET` semantics, replacing the
current graph type (ADR-0226 §2). The result row and the conversion's
skip reports are part of the revised contract
([ADR-0667](../adr/0667-ontology-procedure-parity.md)). It is the one
operation that interprets the stored document: a stored document that no
longer decodes, or fails validation, fails here with its own envelope —
never an internal error.

`apply` validates first, then commits (ADR-0226 §3): before any catalog
change it scans the calling transaction's captured `neo4j` snapshot against
every constraint the resulting graph type derives — key constraints check
presence and uniqueness, unique constraints check uniqueness, `NOT NULL` /
`must_exist` checks presence, the property-type constraints derived from
`type` declarations check every present value (including vector dimensions),
and endpoint constraints check that every relationship touches the
identifying labels. The first violation fails
the statement with a data-violation error naming the constraint and the
offending element's element id; no graph-type change commits, and inside an
explicit transaction the transaction's other work is untouched. Validation
and the catalog write are computed from the same captured snapshot and
commit atomically. Unlike `apply`, a bare `ALTER CURRENT GRAPH TYPE SET`
does not validate existing data.

The enforceable/descriptive split frames the conversion (ADR-0226 §2):
**enforceable** fields compile into the graph-type body, **descriptive**
fields never do — `description`, `aliases`, `reference`,
`labels.optional`, endpoint `count`/`min_count`/`max_count`, `one_of`,
`pattern`, every extension, the document metadata (`version`, `name`,
`description`) and the constraint and index `name` fields. A property's
display `name` is removed in 2.0.0 — its resolved name is its id — and
the ADR-0826 skip-report shape is unchanged: the report still carries
the property id cell and the name cell, and the two now always carry the
same value ([ADR-0874](../adr/0874-ontology-graph-spec-2-0-0-bump.md) §2).
Which enforceable fields map to which graph-type constructs — the type
widening, the flag-derived constraints, the endpoint forms — and which
parts are skipped as having no equivalent follow the revised mapping
([ADR-0667](../adr/0667-ontology-procedure-parity.md), the skip report's
structure per [ADR-0826](../adr/0826-ontology-apply-skipped-report-structure.md));
the result row reports the skipped parts. The descriptive fields
remain available through `db.ontology.get` — the stored document is the
sole source of truth, and no graph is derived from it (ADR-0229 §3).

Validation accepts every document the published library's schema and
core validation accept (ADR-0744 §4); `apply` fails loudly when a valid
document cannot be expressed as a CIP-176 graph type
(ADR-0364 §3) — a construct the conversion cannot express is a named
failure, never a silent coercion, while a part that merely has no
graph-type equivalent is skipped and reported. The shapes the old
converter refused at `apply` that the library's core validation refuses
at validation — an endpoint naming no declared node, an empty
constraint property list, a multi-property `EXISTS`, a constraint
property the owner does not declare — are validation failures now; the
converter's own refusals (a node without an identifying label, an
endpoint with neither a node nor a label, an endpoint label the
referenced node does not have, the empty-string relationship type, a
`PROPERTY_TYPE` constraint) stay at `apply`, naming the construct.

Relationship declarations resolve by type (ADR-0668): a type declared
once — or by entries restating one resolved endpoint pair identically —
defines one edge type spec, and a restatement of a declared pair with a
different declaration is a named failure, never a silent first-wins. A
type declared across several distinct endpoint pairs defines no graph
type at all: nothing enforces for the type, its relationships stay
writable under any labels, the type still seeds the load's vocabulary,
and the result row reports it as skipped. Two node entries sharing one
identifying label are a named failure too — one label, one node type.

## Namespace rules

Each procedure acts on the database it is executed against — the session
database or the `USE` target (ADR-0227 §1) — which must be `neo4j`
(ADR-0121 §2):

- Executed against `system`, the procedures fail with
  `Ontologies can only be stored for the user database 'neo4j'.`
- An unknown `USE` target fails at routing with 42N00 before the procedure
  surface is reached (ADR-0116 §3).

## Transaction rules

- The transaction rules for `set` and `drop` — which transactions they
  run in and what one may share with them — are revised
  ([ADR-0667](../adr/0667-ontology-procedure-parity.md)).
- A statement that calls `set` or `drop` may not write anything else;
  otherwise it fails with `Writing to more than one database per
  transaction is not allowed.` (42N03).
- `get` reads the document the calling transaction sees (see above).
- `apply` writes only `neo4j` and may run in explicit transactions.

## No ontology database

The stored document has no database of its own (ADR-0830): the store
keeps an internal catalog entry for it, but no caller can name it — `SHOW
DATABASES` lists only `neo4j` and `system`, with the opt-in on or off.
No graph is derived from the stored document (ADR-0229 §3 supersedes
ADR-0120 §2): the document is reachable only through the
`db.ontology.*` procedures above — `get` reads it, and `apply` turns it
into `neo4j`'s current graph type. The ADR-0226 §1 document→graph mapping
is not shipped; it is revived from git history when Neo4j publishes its
mapping.

## Storage behavior

The format follows the content (ADR-0120 §8): a store that never sets an
ontology stays byte-for-byte in the pre-ontology format and readable by
older binaries.

- The first committed `set` rotates the WAL to segments with the `MDBWAL04`
  magic: a segment created while the store holds an ontology — committed or
  still pending in the WAL — starts with `MDBWAL04`, and other segments
  start with `MDBWAL03`.
- A Parquet checkpoint of a store holding an ontology publishes one
  immutable `ontology/<128-bit-hex>.json` object and a manifest with
  `ontology_path` at `format_version: 10`; without an ontology the manifest
  stays at 9. A JSON checkpoint carries the document inline as the
  `graph.json` `ontology` field, written with `value_encoding: 5` (encoding
  4 plus that field); without an ontology it keeps 4.
- Reopening a store loads the stored document — a committed but not yet
  checkpointed `set` survives reopen through WAL replay. Nothing is
  derived from it at open (ADR-0229 §3); open still screens the folded
  document's syntax and value model, so a corrupt record fails open instead
  of deferring the failure to the first procedure that touches it. A
  pre-bump document is expected at rest and opens: the open
  path runs only the syntax/value-model screen — UTF-8, one document, the
  JSON-equivalent value model, the depth cap — never the version gate or
  the structural validator (ADR-0364 §4).
- After a `drop`, a checkpoint and WAL recycling, the store returns to
  `MDBWAL03` segments, manifest v9 and `value_encoding` 4, and older
  binaries can open it again.
- Older binaries fail closed on an ontology-carrying store — at the
  `MDBWAL04` segment, the v10 manifest or `value_encoding: 5` — before
  modifying any data (ADR-0114). A pre-bump ontology-aware binary likewise
  refuses a main-shape document at open, through its own stored-document
  validation and with no version-marker change; the bytes are intact and
  become readable again after upgrading (ADR-0364 §4).

One limitation: a `--read-only=live` reader does not refresh the ontology document
or any state derived from it while it follows the WAL. The store-level
document is written only at open and by the commit pipeline; the follow
paths apply records to the graph — an ontology op carries no graph
mutation, since no graph is derived from the document
([ADR-0229](../adr/0229-remove-system-ontologies-cypher-surface.md) §3) —
and reload the graph and WAL on a gap, never the document slot. A follower
therefore keeps seeing the ontology as of its own open until it
reconnects; reopening converges (the stored document is folded back out of
the snapshot or the WAL at open).

See the [storage engine guide](../guides/storage-engine.md) for the full
version-marker table.

## Examples

The statements below run in CI: they are exactly the ones the Rust API
example [`relate/relate/examples/ontology.rs`](https://github.com/relatedb/relate/blob/main/relate/relate/examples/ontology.rs)
executes (paired narrative:
[`docs/api/rust/examples/ontology.md`](../api/rust/examples/ontology.md)),
which the CI "Documented Rust API examples" job builds and runs on every
change (AGENTS.md §2).

Each statement needs the opt-in: the Rust example sets
`RELATE_PREVIEW=ontology` before `Database::open` (ADR-0378), and the CLI
form puts it in the process environment:

```sh
RELATE_PREVIEW=ontology relate query --database graph.rl \
  'CALL db.ontology.get() YIELD ontology RETURN ontology'
```

Without it, the call fails with the preview error above.

A small ontology in YAML — one node type with a key property, in the
published document shape:

```yaml
schema: https://neo4j.com/docs/ontology-graph-spec/2.0.0/schema.json
id: example
version: "1"
nodes:
  Person:
    label: Person
    properties:
      id:
        type: STRING
        key: true
```

`version` is a string; an integer fails validation.

Store it from a parameter (`set` validates the published spec version and
the schema shape, and stores the codec's canonical form):

```cypher
CALL db.ontology.set($ontology);
```

Read it back — the default `get` renders the stored form as YAML,
`'json'` as JSON:

```cypher
CALL db.ontology.get() YIELD ontology RETURN ontology;
CALL db.ontology.get('json') YIELD ontology RETURN ontology;
```

The opt-in adds no database (ADR-0830):

```cypher
SHOW DATABASES YIELD name RETURN name;   -- neo4j, system: with the opt-in as without it
```

Apply the ontology as the database's current graph type. The call answers
one result row — the applied model's name else id, the constraints the
statement created and dropped, and the parts without a graph-type
equivalent. Each skipped part is one map — `element` (the ontology entry
id), `property` (the property id within the element, `null` for
element-level reports), `kind` (one of `NOT_REPRESENTABLE_TYPE`,
`NO_EQUIVALENT`, `EMPTY_ELEMENT`, `AMBIGUOUS_RELATIONSHIP_TYPE`) and
`message` (the human-readable report) — the list distinct and sorted by
message (ADR-0826). The derived key then gates writes — here a `Person`
without the key property `id` fails the `CREATE`:

```cypher
CALL db.ontology.apply() YIELD ontology, constraintsCreated, constraintsDropped, skipped;
// skipped: [{element: 'Person', property: null, kind: 'NO_EQUIVALENT', message: 'optional labels on Person'}, ...]
SHOW CURRENT GRAPH TYPE;
CREATE (:Person);                        -- fails: the derived key id gates writes
CREATE (:Person {id: 'p1'});
```

A `null` (or empty) `set` argument clears the stored ontology — the same
clear `drop` pushes; `get` then yields `null`:

```cypher
CALL db.ontology.set(null);
CALL db.ontology.get() YIELD ontology RETURN ontology;  -- null
```
