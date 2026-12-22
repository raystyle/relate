# Transaction metadata example

Run with `cargo run -p relate --example tx_metadata`.

`CALL tx.setMetaData(map)` attaches a map to the current transaction and
`CALL tx.getMetaData()` reads it back. An autocommit statement is its own
transaction, so a map set in one is readable by the rest of that statement
and gone afterwards. An explicit transaction (`Connection::begin`) keeps the
map for every later statement; a second `tx.setMetaData` replaces it rather
than merging, and `commit` or `rollback` ends it. With nothing set,
`tx.getMetaData()` answers the empty map. A non-map argument fails with
`InvalidArgumentType`, and `null` with `InvalidArgumentValue`. See the
[Cypher reference](../../../reference/cypher-syntax.md#transaction-metadata-txsetmetadata-and-txgetmetadata).
