# Byte-array example

Run with `cargo run -p relate --example bytes_value`.

`Value::Bytes(Arc<[u8]>)` is the engine's byte array (ADR-0327, ADR-0915).
The example passes `Value::Bytes([0x00, 0x01, 0xFF])` as `$b` through
`query_with_params` and checks it comes back unchanged, also inside a list,
and that the column type is `BINARY`. It then stores it with
`CREATE (:Blob {b: $b})`, reads the property back as the same bytes, and
checks that a list holding a byte array (`CREATE (:Blob {bs: [$b]})`) fails
with `Error::TypeError` and writes nothing.
