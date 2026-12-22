### Notes

- `relate-front` and `relate-parser` no longer carry any `#[allow]` and deny `clippy::allow_attributes` at the crate root: the first slice of converting every suppression to a reasoned `#[expect]` (ADR-0963).
