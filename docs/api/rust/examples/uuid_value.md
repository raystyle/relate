# UUID example

Run with `cargo run -p relate --example uuid_value`.

`Value::Uuid(u128)` is the UUID kind (ADR-0747). The example passes
`Value::Uuid(uuid_parse("550e8400-e29b-41d4-a716-446655440000").unwrap())`
as `$u` through `query_with_params`, checks it comes back unchanged (the
crossing to the model value carries the kind), and that the column type
stamps `UUID`. It then stores it as a property, re-reads it, and checks the
plain wire form is the canonical hyphenated string.
