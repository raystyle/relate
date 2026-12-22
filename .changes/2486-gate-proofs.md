### Notes

- The CI gate's verdict expression now has a checked-in seeded proof (a failed and a cancelled needed job read red), and the wasm32 lint has a recorded seeded proof: a lint behind `cfg(target_arch = "wasm32")` passes the host clippy and fails the wasm32 stage.
