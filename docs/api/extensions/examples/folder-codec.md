# Example: a folder of files as a store

A `kind: codec` extension opens a folder of foreign files as a live,
writable store ([ADR-0834](../../../adr/0834-folder-codec-extensions.md)).
First-party codecs ship separately as installable packages; this
walkthrough uses the repository's test-only `lines` codec
([`testing/relate-codec-fixture`](../../../../testing/relate-codec-fixture/)),
which reads every visible `*.txt` file as a `:File {path}` node joined to
one `:Line {text}` node per non-blank line by `HAS_LINE {order}`. Any
installed codec works the same way with its own `format`.

The runnable test forms are
[`e2e_folder_codecs.rs`](../../../../surfaces/relate-cli/tests/integration/e2e_folder_codecs.rs)
(open, edit, reopen by the recorded codec),
[`e2e_folder_codec_gate.rs`](../../../../surfaces/relate-cli/tests/integration/e2e_folder_codec_gate.rs)
(commit-time refusals, the committed ontology) and
[`e2e_serve_folder_codec.rs`](../../../../surfaces/relate-cli/tests/integration/e2e_serve_folder_codec.rs)
(`serve`), which build and install the same child.

## Install the codec

```bash
cargo build --release -p relate-codec-fixture --bin lines-codec
mkdir -p /tmp/lines-codec
cp testing/relate-codec-fixture/package/extension.json /tmp/lines-codec/
cp target/release/lines-codec /tmp/lines-codec/
relate extension install lines-codec --from /tmp/lines-codec
relate extension check /tmp/lines-codec
```

The check ends with the codec handshake:

```text
manifest: ok (lines-codec 0.1.0, protocol relate-codec/1)
executable: ok (lines-codec)
initialize: ok (relate-codec/1, format lines, files txt)
pin: not from a GitHub source (unmarked)
```

## Query and edit

```bash
mkdir -p ./notes
printf 'alpha\nbeta\n' > ./notes/a.txt
relate -d ./notes --snapshot-format lines \
  "MATCH (:File {path: 'a.txt'})-[r:HAS_LINE]->(l:Line) RETURN r.order, l.text ORDER BY r.order"
relate -d ./notes "MATCH (l:Line {text: 'beta'}) SET l.text = 'BETA'"
relate -d ./notes \
  "MATCH (f:File {path: 'a.txt'}) CREATE (f)-[:HAS_LINE {order: 3}]->(:Line {text: 'gamma'})"
```

The first open records the codec in the `.relate/` sidecar
(`codec_name: "lines"`). Every later open, and `serve`, finds it without
the flag. The checkpoint writes `a.txt` back as `alpha\nBETA\ngamma\n`; a
file whose content did not change is never rewritten.

## The committed ontology

A store may carry an ontology: at the folder's root (`ontology.yaml` or
`ontology.json`; having both refuses the open), or wherever `relate.yaml`
points:

```yaml
# notes/relate.yaml
version: 1
folder:
  ontology: schema/model.yaml
```

The ontology is the store's graph type: a loaded file that breaks it
refuses the open. It is sent to a codec that asks for it
(`wantsOntology`), and with `relate.yaml` it is the store's own file —
never handed to the codec as data, and an edit to either while the store
is open refuses the next commit.

## Serve it

```bash
relate serve --database ./notes --http 7474
```

The served store opens with its recorded codec. Every write from any
surface passes the same commit gate as the CLI's.

## Failures

```text
$ relate -d ./notes --snapshot-format toml "RETURN 1"
Error: unknown snapshot format 'toml' (expected parquet or json or markdown, or an installed codec format: lines)
```

A store whose recorded codec is not installed fails the open and names it
(exit 2). The `lines` codec refuses at commit, so every commit is checked
before it reaches the WAL (ADR-0837) — against the writes pending since
the last checkpoint, reading only the files the codec names. An edit the
codec cannot write back fails its own statement (exit 6), and nothing is
written:

```text
$ relate -d ./notes "MATCH (l:Line {text: 'BETA'}) SET l.owner = 'ops'"
folder codec 'lines': unsupported: a :Line carries only 'text', not 'owner'
```
