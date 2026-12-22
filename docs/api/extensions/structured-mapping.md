# Extensions — the `structured` codec's mapping

The full mapping contract of the first-party `storage-codec-structured`
package (format `structured`). Its place in the codec wire — `select`,
the ontology opt-in, the commit gate — is
[the extensions spec's `structured` section](spec.md#the-structured-mapping).
Decisions: [ADR-0863](../../adr/0863-folder-codec-file-selection-and-spec-mappings.md),
[ADR-0874](../../adr/0874-ontology-graph-spec-2-0-0-bump.md).

**Mapping list.** The codec uses the one `data_source_mappings` list. The
spec allows several lists (for example, an initial load and an incremental
one). With several, `extensions.custom.relate.mappings` must name the list
to use, and a missing name refuses the compile, listing the names.

**Tables.** A `data_source_tables` entry gives its `columns` by `name`.
How the codec reads files for the table lives under the table's
`custom.relate`:

| Member | Default | Meaning |
| --- | --- | --- |
| `files` | the table id | A glob over `/`-separated folder-relative paths: `*` matches within one segment, `**` matches zero or more whole segments, and `?` matches one character. Hidden files match like any other |
| `format` | by the glob's extension: `.csv`, `.json`, `.yaml`/`.yml` | `csv`, `lines`, `json` or `yaml`. Any other extension needs it (`.env`, `CODEOWNERS`) |
| `template` | — (`lines` only, required) | Literal text with one `{column}` placeholder per column. `{{` and `}}` are literal braces. Two placeholders need literal text between them. A placeholder takes the shortest run up to the next literal, and the last one takes the rest of the line |
| `skip` | — (`lines` only) | A wildcard over the whole line (`*` any run of characters, `?` exactly one) for lines that are no rows, such as `#*` |
| `rows` | `$` (`json`, `yaml` only) | A `$`-path where every value it selects is one row |

A setting on the wrong format is refused (`custom.relate.template is for
lines tables only`).

| Format | Rows | A column reads |
| --- | --- | --- |
| `csv` | Every record after the header row (RFC 4180: quoted fields, `""` escapes, CRLF or LF, a leading BOM) | Its header field of the same name, or `$file` |
| `lines` | Every line the template fits. Blank lines, `skip` lines and lines the template does not fit are no rows | Its placeholder, or `$file` |
| `json`, `yaml` | Every value `rows` selects | Its `custom.relate.path`, default `@.<name>` |

A column's `custom.relate.path` is an `@`-path under the row, or one of
three bindings. `$key(n)` is the entry name bound by the `n`-th wildcard
of `rows` (0-based), which must be `.*`. `$index(n)` is the item index
bound by the `n`-th wildcard, which must be `[*]`. `$file` is the file's
folder-relative path. Paths are a small, invertible subset of JSONPath,
and a column path holds no wildcard (map a list as a table of its own):

```
path   := root step*
root   := "$"                      the document root (a table's rows)
        | "@"                      the row (a column path)
step   := "." name                 a map member
        | "['" text "']"           a map member, quoted (\' and \\ escape)
        | "[" digits "]"           a list item
        | ".*"                     every map entry   (binds $key(n))
        | "[*]"                    every list item   (binds $index(n))
name   := [A-Za-z_][A-Za-z0-9_-]*
```

**Mappings.** `NODE` (`node`, `table`, `identifying_properties` or
`identifying_columns`, `properties`) and `RELATIONSHIP` (`relationship`,
`table`, `from_node_identifier`, `to_node_identifier`, `properties`) map
rows. Each property maps a column by name (`{column: …}`). A `QUERY`
mapping refuses the compile. `mode` and `depends_on` are accepted and
ignored. The spec library's mapping validation runs first (every node,
relationship, table and column reference resolves, every relationship
end is identified); the compile then checks what the codec needs to
write rows back:

- A table maps at most one node.
- A `NODE` mapping needs `identifying_properties`, each a mapped property
  declared `STRING` or `INTEGER`. `identifying_columns` are read as the
  properties those columns map (`identifying_columns: [person_id]` with
  `id: {column: person_id}` identifies by `id`); a column no property
  maps refuses the compile, naming it, since a write could not fill it.
- `from_node_identifier` and `to_node_identifier` list one
  `{node_property, relationship_column}` entry per identifying property
  of the end node, which needs a `NODE` mapping. A `{node_column,
  relationship_column}` entry is read as the property the end node's
  mapping maps from that column, refused the same way when none does.
- Every property and column must exist.

**Identity.** A node's codec key comes from its row. A CSV or line row's
key is `<file>#<identifying values>`: each value with `\` escaping `\`,
`,` and `$`, several joined by `,`, as in `orders.csv#0012` or
`grid.csv#1,a\,b`. A document row's key is `<file>#<concrete rows path>`,
as in `docker-compose.yml#$.services['web']`, so no CSV or line key spells
a document key. Keys stay stable when rows are reordered. Two rows keying
one node refuse the decode.

**Joins.** A relationship row resolves each end by matching its
`relationship_column` cells against the end node's identifying values,
first in the row's own file and then in the folder. A value that names
no node, or several nodes, refuses the decode, naming the row
(`orders.csv:2: :PLACED relationship: from key (9) names no :Customer`).
An empty end cell is no relationship. A relationship mapped from one end
node's own table, where that end's columns are the node's identifying
columns, is a foreign key: one cell (or cells) of the node's row, at most
one relationship per row. A relationship mapped from any other table is a
join table: each row is one relationship.

**Values.** A CSV or line cell is a string unless the ontology declares a
type for its property (`properties.<id>.type`). A declared type is parsed
from the cell text: `INTEGER` from `42`, `FLOAT` from `9.5` or `1e2`,
`BOOLEAN` from `true` or `false`, and a temporal type from its ISO-8601
text. So `0012` stays a string under `STRING`. An empty unquoted CSV field
or an empty line placeholder is absent. A quoted `""` is the empty string.
A text that spells no value of its declared type refuses the decode, naming
the row, the property, its column and the declared type, never the text, so a
secret in a `.env` line stays out of logs (`.env:3: property 'port' of
:EnvVar (column 'value') is declared INTEGER but its text spells no such
value`).
A document cell is typed by its syntax: a scalar decodes to a `STRING`,
`INTEGER`, `FLOAT` or `BOOLEAN`, and a list of scalars to a list. A path
that selects nothing, or a null, leaves the property absent. A map or a
nested list refuses the decode. A document value is read into its declared
type by lossless steps only:

| Declared | A document value that fits |
| --- | --- |
| `FLOAT`, `FLOAT32` | a float, or an integer, read as the float it equals (an integer that no float equals is refused) |
| `INTEGER`, `INTEGER8` … `INTEGER32` | an integer (the narrow widths read as `INTEGER`, as the graph type widens them) |
| `STRING`, `BOOLEAN` | a string; a boolean |
| `DATE`, `LOCAL DATETIME`, `ZONED DATETIME`, `LOCAL TIME`, `ZONED TIME`, `DURATION` | a string holding the type's ISO-8601 text (`2024-03-01`, `PT15M`), read as the temporal value |
| `LIST<…>` of any of the above | a list whose every item fits the item type |
| `ANY`, `LIST<ANY>`, or no declaration | every value, as decoded |

A token outside the ontology's type vocabulary refuses the compile. A
value no step fits refuses the decode, naming the file, the row path,
the property, its column, the declared type and the type the cell holds,
never the value (`docker-compose.yml#$.services['db']: property 'image' of
:Service (column 'image') is declared STRING but holds INTEGER`). A value keeps its file text until
its property is edited, so `x: 100` under `FLOAT` stays `100`.

**Files.** A non-UTF-8 file, a CSV whose header lacks a mapped column or
names it twice, a document that does not parse, and a document two tables
read in different formats (one `json`, one `yaml`) each refuse the decode,
naming the file. The document rules are the YAML kit's: a repeated key, a
number outside the 64-bit integer or finite float range, and an alias
expansion past the node budget all refuse. Plain scalars resolve per the
YAML 1.2 core schema. A value read through an alias is never edited. The
codec keeps no [codec state](spec.md#codec-state) and ignores `valueEncoding` and
`vectorProperties`.

## Write-back

The codec refuses at commit ([the commit gate](spec.md#the-commit-gate)). Its
`check` needs, in one round, the files the pending writes touch: the file
of every written, deleted or endpoint node's key, and the file that holds
the row of every node created since the last checkpoint and of every
join-table relationship at a written node. That file is the table's
`files` glob when it holds no wildcard, or the path the row's `$file`
column names (a property of the node or the relationship, or an end's
identifying value). A `$file` value that is no string, or names a file
the table's glob does not match, refuses the commit naming the column. A
table whose glob has a wildcard and whose row names no file leaves the row with no file the check can read, so the commit is
refused (`a :KNOWS relationship has no file to go in: table 'knows' reads
its files by a wildcard glob and the relationship names none`) — for a
join table, any write at a node its rows join refuses. The check admits
the commit only when an encode over the files it needs succeeds, and
answers that encode's refusal otherwise, so an edit the files cannot
express fails its own statement and nothing is written. The checkpoint's
`encode` writes the files.

`encode` matches every graph node to its row by key, and every
relationship to its row by its ends. It turns each difference into a
minimal edit: cell writes, row deletes and row appends. Every edit goes
through the YAML kit's one span splice, which refuses overlapping edits.
Every other difference refuses (`unsupported`) and names the node or
relationship:

| Graph change | Edit |
| --- | --- |
| SET or REMOVE a mapped property | CSV: rewrites the one field. The field is quoted when it was quoted before, when it is an empty string, or when it holds `,`, `"` or a line break, and a removed property leaves the field empty. Lines: rewrites the placeholder text. A line break is refused, and the readback refuses text that the template would split differently. Documents: sets, adds or removes the member the column path names. A temporal value is written as its ISO text |
| SET a property mapped from the row's own `$key(n)` (its last wildcard) | Renames the entry; refused when the name is taken |
| A property mapped from `$file`, `$index(n)` or an outer `$key(n)` | Never written: it is the row's place. A value other than where the edits leave the row (such as an item's new index after an earlier item is deleted) is refused, naming the column (`… column 'file': $file is the row's place, which an edit does not move`) |
| CREATE a node | Appends a row. CSV and lines: a new last line in the file's own line break, in the one file the table reads, or the file a `$file` column names. Documents: a new entry (named by the `$key` property) or a new last item in the collection the row path and the bound cells name, which must exist |
| DELETE a node | Removes its row: the whole line, or the entry or item. Later items move, and the patch reports their new keys. A row that is the whole file (`rows: $`) is refused |
| CREATE, DELETE or re-point a foreign-key relationship | Writes, empties or rewrites the end columns of the owning row; refused for a second relationship from one row |
| CREATE or DELETE a join-table relationship | Appends or removes its row. A new row goes in the table's one literal file or the file its `$file` column names |
| SET or REMOVE a relationship property | Writes its row's cell |
| An unmapped property, a label change, a node of an unmapped label, a relationship no mapping writes, two nodes with one key | Refused |

YAML keeps every comment, the key order and the layout outside the
edited spans. JSON files stay JSON. Untouched rows stay byte-identical.
Before answering, the codec decodes the edited files again and refuses
unless they read back as the requested graph, with every node under the
key the edits give it.

## Example

`people.csv`, `companies.csv` and `knows.csv`, mapped by the store's
`ontology.yaml` (the
[`csv-people`](../../../extensions/relate-storage-codec-structured/examples/csv-people/)
example). The `company_id` cell of a person's row is the foreign key of
`WORKS_AT`; each `knows.csv` row is one `KNOWS`:

```yaml
schema: https://neo4j.com/docs/ontology-graph-spec/2.0.0/schema.json
version: "1"
id: people
nodes:
  person:
    labels: {identifier: Person}
    properties: {id: {type: INTEGER}, name: {type: STRING}, email: {type: STRING}}
  company:
    labels: {identifier: Company}
    properties: {id: {type: STRING}, name: {type: STRING}, city: {type: STRING}}
relationships:
  works_at: {type: WORKS_AT, from: {node: person}, to: {node: company}}
  knows:
    type: KNOWS
    from: {node: person}
    to: {node: person}
    properties: {since: {type: DATE}}
extensions:
  data_source_tables:
    people.csv:
      source: local
      columns: [{name: person_id}, {name: name}, {name: email}, {name: company_id}]
    companies.csv:
      source: local
      columns: [{name: company_id}, {name: name}, {name: city}]
    knows.csv:
      source: local
      columns: [{name: person_id}, {name: friend_id}, {name: since}]
  data_source_mappings:
    people:
      - {type: NODE, node: person, table: people.csv, identifying_columns: [person_id],
         properties: {id: {column: person_id}, name: {column: name}, email: {column: email}}}
      - {type: NODE, node: company, table: companies.csv, identifying_columns: [company_id],
         properties: {id: {column: company_id}, name: {column: name}, city: {column: city}}}
      - type: RELATIONSHIP
        relationship: works_at
        table: people.csv
        from_node_identifier: [{node_column: person_id, relationship_column: person_id}]
        to_node_identifier: [{node_column: company_id, relationship_column: company_id}]
      - type: RELATIONSHIP
        relationship: knows
        table: knows.csv
        from_node_identifier: [{node_column: person_id, relationship_column: person_id}]
        to_node_identifier: [{node_column: person_id, relationship_column: friend_id}]
        properties: {since: {column: since}}
```

`MATCH (p:Person {id: 3}) SET p.email = 'grace@globex.test'` rewrites one
field. `MATCH (a:Person {id: 5}), (b:Person {id: 3}) CREATE
(a)-[:KNOWS {since: date('2026-12-11')}]->(b)` appends the line
`5,3,2026-12-11` to `knows.csv`. `CREATE (:Robot {name: 'r2'})` is
refused at commit (no mapping writes a `:Robot`), and no file changes.
The same mapping in `identifying_properties: [id]` /
`{node_property: id, relationship_column: …}` form reads alike. A line
table reads `.env` with
`custom.relate: {files: .env, format: lines, template: "{name}={value}", skip: "#*"}`.
A YAML table reads compose services with
`custom.relate: {files: docker-compose.yml, rows: "$.services.*"}` and a
`name` column at `custom.relate.path: $key(0)`. A wildcard glob such as
`**/docker-compose.yml` reads every compose file in the folder too, but a
new service row, or a `depends_on` join row, then needs a `$file` column
naming its file, or the commit is refused.
