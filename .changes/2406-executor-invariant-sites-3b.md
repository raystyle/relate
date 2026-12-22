### Notes

- Ten more executor release assertions (property-batch buffer pairing, a
  posting's position count, a chunk's names-and-columns agreement, the
  full-text corpus field alignment and the frontier table shape) became
  switchable internal invariant checks (ADR-0983). Shipped and default builds
  are unchanged: the messages, the panic locations and the generated code of
  the executor are identical.
