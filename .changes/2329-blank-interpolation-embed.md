### Fixed

- A blank interpolation embed (`s"{}"`, `s"{ }"`) now fails with a syntax error
  (`invalid expression in interpolated string`) instead of panicking the
  parser. Released builds up to 1.7.0 answered `internal error: query worker
  thread panicked` on the native surfaces (CLI, Python, the Bolt, HTTP and MCP
  servers, the C ABI), and on the browser WASM build the panic trapped the
  module (`WebAssembly.RuntimeError`), poisoning the engine until it was
  reopened.
