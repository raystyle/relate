### Notes

- Eleven executor release assertions (a column's buffer length, the
  string-block capacity, property-batch buffer pairing, a posted node id's
  sign, the frontier and chain-pairing checks, SEARCH round growth and three
  catalog-row checks) became switchable internal invariant checks
  (ADR-0983). Shipped and default builds are unchanged: the messages, the
  panic locations and the generated code of the executor are identical.
