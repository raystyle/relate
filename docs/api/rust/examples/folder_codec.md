# Example: a folder of foreign files as a live store

Run the [compiled Rust example](../../../../relate/relate/examples/folder_codec.rs)
from the repository root:

```bash
cargo run -p relate --example folder_codec
```

It implements `relate::folder_codec::FolderCodec` for a toy format — one
`<key> <name>` line per node in `*.names` files, a line it cannot read a
`CodecError::malformed` refusal. Its `CodecInfo` declares the `names`
extension, so the default `select` reads every `*.names` file. It opens a
temporary folder holding `people.names` and `more.names` with
`OpenOptions { folder_codec: Some(Arc::new(Names::new())), ..Default::default() }`.
The three lines load as three `:Person` nodes; a `SET`, a `DELETE` and a
`CREATE` then a checkpoint rewrite the files through the codec's `encode`:
each node stays in the file that holds it, the new node joins
`people.names` under the key the codec reports in `FolderPatch.keys`, and the file
the `DELETE` emptied is in `FolderPatch.deletes`. The reopen reads the
three names back. The codec's `refusal_point` is the default `RefusalPoint::Commit`, so a
`CREATE` whose name is not a string fails at commit with
`Error::CodecRefused` — its `check` refused a node of the `GraphDelta` the
commits since the last checkpoint leave, so nothing reached the WAL
(ADR-0837). The `.relate/` sidecar records `codec_name: "names"`, so a
later open without the codec resolves that name instead of guessing
(ADR-0834). The example then commits a `relate.yaml` naming the codec with
a pin — `folder: {codec: {name: names, version: ^0.1}}` — and opens the
store with `Database::open(uri)` alone: with no provider installed the open
refuses with `Error::CodecUnresolved(CodecResolveError::NoProvider { .. })`
naming `names`; after `relate::folder_codec::set_codec_provider` installs a
`CodecProvider` that resolves `names`, the same call opens the store and
reads the three names.
