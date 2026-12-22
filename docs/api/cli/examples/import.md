# Example: build a store from CSV files

Run from any directory (`relate` on `PATH`):

```bash
dir=$(mktemp -d) && cd "$dir"
printf 'id:ID(Person),name,age:int\n1,Ada,36\n2,Bob,41\n' > people.csv
printf ':START_ID(Person),:END_ID(Person)\n1,2\n' > knows.csv

relate import -d ./store --nodes Person=people.csv --relationships KNOWS=knows.csv --pretty
relate -d ./store "MATCH (a:Person)-[:KNOWS]->(b:Person) RETURN a.name, b.name"
```

The first command prints one JSON report (counts per label and type, the
resolved schema, `rejected`, `elapsed_ms`, `peak_rss_bytes`) and exits 0; the
store opens with a clean WAL and a uniqueness constraint (and its range index) on `Person(id)`. The second
returns `Ada` and `Bob`. Running the import again exits **5**, because the
target exists.

Declare the model in the store too (`--graph-type`): the id column becomes a
key, the other properties are typed and optional, and the relationship gets a
pattern; no row is checked again:

```bash
relate import -d ./typed --nodes Person=people.csv --relationships KNOWS=knows.csv --graph-type
relate -d ./typed "SHOW CURRENT GRAPH TYPE"
relate -d ./typed "CREATE (:Person {id: 1})"      # refused: duplicate key
relate -d ./typed "CREATE (:Person {id: 3, age: 'x'})"  # refused: age is an integer
```

Validate without writing (`--check`), keep going past bad rows (`--on-error
skip`), or read over http(s) and from Parquet:

```bash
relate import -d ./s2 --nodes Person=people.csv --check
relate import -d ./s3 --on-error skip \
  --nodes Person=https://example.com/people.parquet \
  --relationships KNOWS=https://example.com/knows.csv
```

Several files per label go in one comma-separated spec or a glob:
`--nodes 'Person=people_*.csv'`.

Remote Parquet with plain column names (a public S3 object over https) is
mapped to header cells inline; only the mapped columns are imported, and the
file's own types are used:

```bash
relate import -d ./so --pretty --nodes 'Tag={tagId:ID(Tag)=Id; name=TagName; uses=Count},http://us-prd-motherduck-open-datasets.s3.us-east-1.amazonaws.com/stackoverflow/parquet/2023-05/tags.parquet'
relate -d ./so "MATCH (t:Tag) RETURN t.name, t.uses ORDER BY t.uses DESC LIMIT 3"
```

The same mapping as a file (`--nodes Tag=tags_map.csv,tags.parquet`):

```
tagId:ID(Tag),name,uses:int
Id,TagName,Count
```

Quote names that hold spaces or separators: `{"id:ID(P)"="the id"; who="full name"}`.
`s3://` URLs are not read. A private object works through a presigned URL
(quote it: it holds `?` and `&`; presigned links expire):

```bash
url=$(aws s3 presign s3://my-bucket/people.parquet --expires-in 3600)
relate import -d ./g --nodes "Person=$url"
```

Embeddings come in as `VECTOR` values: declare the type in the header (quote it, it holds a
comma), with `;`-separated coordinates in CSV or a numeric list column in Parquet. The
vector index is a separate statement:

```bash
cat > docs.csv <<'CSV'
id:ID(Doc),title,"emb:vector{coordinateType:float,dimensions:3}"
1,Intro,0.5;0.25;1.0
2,Index,0.1;0.9;0.4
CSV
relate import -d ./docs --nodes Doc=docs.csv
relate -d ./docs "CREATE VECTOR INDEX doc_emb FOR (d:Doc) ON (d.emb) OPTIONS {indexConfig: {`vector.dimensions`: 3, `vector.similarity_function`: 'cosine'}}"
```

`coordinateType` is optional: `"emb:vector{dimensions:3}"` stores the vector as
FLOAT16 (two bytes per coordinate, each coordinate rounded), while
`coordinateType:float` or `double` keeps FLOAT32/FLOAT64 exactly. `dimensions`
is always required.

Points come in as `POINT` values: declare `point` in the header, with each cell a Cypher map
(quote it, it holds commas). `point{crs:wgs-84}` is a default CRS for cells that name none; a
cell's own `crs` wins. The point index is a separate statement:

```bash
cat > places.csv <<'CSV'
id:ID(Place),name,"loc:point{crs:wgs-84}"
1,Copenhagen,"{longitude: 12.57, latitude: 55.68}"
2,Malmo,"{longitude: 13.00, latitude: 55.60}"
CSV
relate import -d ./places --nodes Place=places.csv
relate -d ./places "CREATE POINT INDEX place_loc FOR (p:Place) ON (p.loc)"
relate -d ./places "MATCH (p:Place) WHERE point.distance(p.loc, point({longitude: 12.5, latitude: 55.7})) < 10000 RETURN p.name"
```

A full graph from public Parquet, with the column mapping for every file, is in
[the Stack Overflow example](stackoverflow.md).
