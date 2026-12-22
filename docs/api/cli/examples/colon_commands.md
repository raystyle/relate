# Example: run a cypher-shell script, with its transaction, unchanged

A `cypher-shell` file puts shell commands on their own lines with a leading
`:`. Relate accepts that spelling (ADR-0946), so the same file runs through
`relate` as it is. A `:begin` … `:commit` block is one transaction:

```bash
cat > load.cypher <<'CYPHER'
:begin
MERGE (:Person {id: 1});
MERGE (:Person {id: 2});
RETURN 1 / 0 AS boom;
:commit
CYPHER

relate query --database ./people < load.cypher   # fails, exit 1
relate query --database ./people "MATCH (p:Person) RETURN count(p) AS c"
```

The failing statement stops the run and the open transaction is rolled back
as a unit, so the count is `0` and no half of the block was kept. Running the
same file again fails the same way with the store untouched. Remove the
failing line and the block commits both nodes; because the statements `MERGE`,
running the fixed file twice still leaves two nodes. A script that needs one
transaction wraps itself in `:begin` and `:commit`; there is no `--atomic`
option.

The CLI integration test `a_cypher_shell_file_is_one_transaction_and_a_failed_run_is_safe_to_retry`
in `surfaces/relate-cli/tests/integration/e2e_colon_commands.rs` runs this
file against the binary.
