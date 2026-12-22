# storage-codec-structured examples

Each folder here is a store you can open with the `structured` folder
codec ([ADR-0863](../../../docs/adr/0863-folder-codec-file-selection-and-spec-mappings.md)):
some data files, the `ontology.yaml` that maps them, and a `relate.yaml`
that names the codec (`folder: {codec: structured}`,
[ADR-0896](../../../docs/adr/0896-a-store-names-its-folder-codec.md)), so
`relate -d <folder>` opens it with no flag once the codec is installed. The mapping uses
the Ontology Graph Spec's own `extensions.data_source_tables` and
`extensions.data_source_mappings`. Each table is a view over the files
its glob selects. Its `custom.relate` member says how to read them, and
`NODE` and `RELATIONSHIP` mappings turn its rows into nodes and
relationships, in the Ontology Graph Spec 2.0 shape: a node mapping names
its `identifying_properties` (or `identifying_columns`), and a
relationship mapping matches its ends through `from_node_identifier` and
`to_node_identifier`. The full contract is in
[the `structured` mapping contract](../../../docs/api/extensions/structured-mapping.md).

`run.sh` runs the example from start to finish. It builds `relate` and the
codec, installs the codec into a throwaway `XDG_CONFIG_HOME`, and copies
the folder into a throwaway git repository. Then it runs the statements in
`statements.txt`, in order: two queries and one write. A blank line ends a
statement, and a statement's leading `--` lines are the flags it runs with
(none needs one: the folder's `relate.yaml` names the codec). Last, it
prints `git diff`. The diff shows the minimal edit the write made. The
script fails when the write changes no file, and `RELATE_KEEP=1` keeps the
work directory. The CLI end-to-end suite
([`e2e_structured.rs`](../../../surfaces/relate-cli/tests/integration/e2e_structured.rs))
opens the same folders and runs the same `statements.txt`.

```bash
extensions/relate-storage-codec-structured/examples/csv-people/run.sh
```

## csv-people: three CSV files joined

`people.csv`, `companies.csv` and `knows.csv`. Each node mapping names
its `identifying_columns` (`person_id`, `company_id`), and each
relationship end names a `node_column`. The codec converts both to the
properties those columns map (`id`), so a node's key and every join read
properties a write can fill. `WORKS_AT` is a foreign key: the
`company_id` cell of a person's own row, so a person with an empty cell
works nowhere. `KNOWS` is a join table: each `knows.csv` row is one
relationship, with `since` read as a `DATE`.

The write moves a person to another company and changes their email,
which rewrites two cells of one `people.csv` row. It also adds a `KNOWS`
relationship, which appends the row `5,3,2026-12-11` to `knows.csv`.
Every other byte stays the same.

## csv-shop: several CSV files joined

`customers.csv`, `orders.csv`, `products.csv` and `order_items.csv`. A
CSV table needs no `custom.relate`: its id is its file glob, and its
columns come from the header row. `PLACED` is a foreign key: the
`customer` column of an order's own row. `CONTAINS` is a join table:
each `order_items.csv` row is one relationship, with `qty` as its
property. Cells are read as the types the ontology declares, so the
`DATE` column becomes a date. Order ids stay strings (`0012`) because
they are declared `STRING`.

The write sets a product's price, which rewrites one cell, and adds an
item to an order, which appends one `order_items.csv` row. Every other
byte stays the same.

## dotenv-codeowners: line files

`.env` and `CODEOWNERS` are `lines` tables. A `template`
(`{name}={value}`, `{pattern} {owners}`) splits each line into cells. A
line matching `skip` (`#*`), a blank line, or a line the template does
not fit is no row. These files are offered to the codec because the host
walk includes hidden files. The codec selects them by its table globs.

The write changes one setting, which re-renders one line. It also adds an
owner rule, which appends one line. Comments and blank lines stay. A placeholder
takes the shortest text up to the next literal and the last one takes the
rest. Because of this, aligned padding (`*.rs    @team`) stays in the
owners value.

## package-json: npm workspaces

The root `package.json` and two workspace packages. A JSON table selects
its rows with a `rows` path (default `$`, the whole file). Its columns
read `@`-paths (default the member named like the column), `$key(n)` (the
entry name the n-th `.*` binds) or `$file`. `dependencies` and `scripts`
are child tables of each file. Their rows are keyed by the package file
and the entry name, so `react` in two packages is two nodes.

The write bumps a version, which rewrites one value, and adds a
dependency, which adds one `"zod": "^3.23.8"` member to `dependencies`. JSON
stays JSON. A new dependency names its package file (`package:
p.path`), which picks the file it goes in.

## docker-compose: YAML

A compose file with services, their ports, and `depends_on` lists. A
port is keyed by its mapping (a published port is unique on the host).
`EXPOSES` is the port row's own `$key(0)`, and `DEPENDS_ON` is a join table
over the `depends_on` items. Every table reads the one
`docker-compose.yml` (a `files` glob with no wildcard), so a new port or
service has a file to go in. The write changes an image, adds a port to
one service, and adds a new service as a dependency. YAML comments, quoting and key order stay.
A new list item lands after the last one, and a new service lands as a
new `services` entry.

## ontology-spec: Ontology Graph Spec documents as data

`models/*.yaml` are Ontology Graph Spec documents, read as data. Their
node types, properties and relationship types become `NodeType`,
`Property` and `RelType` nodes. `FROM` and `TO` are the `from.node` and
`to.node` cells of a relationship type's own row. The store's own
`ontology.yaml` maps them, and it is never data, so the tables select only
`models/`. The write renames a relationship type and adds a property to a
node type.
