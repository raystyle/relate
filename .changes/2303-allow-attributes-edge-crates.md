### Notes

- Lint policy (ADR-0963): `relate-ffi`, `relate-load` and `relate-arrow` carry no `#[allow]` in `src/`; each waiver is a reasoned `#[expect]` or was unneeded and is removed, and the crate roots deny `clippy::allow_attributes` and `allow_attributes_without_reason`. The `dead_code` allowances in `relate-load/tests/common` stay: they are cfg-dependent per test binary.
