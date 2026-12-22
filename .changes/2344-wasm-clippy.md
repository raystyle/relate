### Notes

- CI: the `wasm` stage lints the wasm32 target with clippy (`-D warnings`) instead of only type-checking it, including the `wasm_bindgen_test` suites; code behind `cfg(target_arch = "wasm32")` was previously never linted (ADR-0988).
