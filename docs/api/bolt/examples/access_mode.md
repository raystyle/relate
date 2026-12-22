# Example: READ access mode over Bolt

The `BEGIN` and auto-commit `RUN` extras carry a transaction access mode
(`mode: "r" | "w"`, ADR-0742): under `"r"` the engine's plan gate refuses
a write, read-write or schema statement — before any work is done — with
`Neo.ClientError.Statement.AccessMode`, message `Writing in read access
mode not allowed. Attempted write to neo4j`, and nothing is written.
Official drivers arm it for `session.execute_read(...)` (the managed
read transaction's `BEGIN` carries `mode: "r"`) and for sessions opened
with `default_access_mode=READ` (the auto-commit `RUN` carries it). A
value that is not the String `"r"` or `"w"` is a malformed request;
`"w"` is the default and refuses nothing.

In one terminal, run from the repository root:

```bash
cargo run -p relate-cli -- serve --host 127.0.0.1 --bolt 7687 --database :memory: --bolt-identity Neo4j/5.26.0
```

In another terminal with the official Neo4j Python driver installed
(`python3 -m pip install neo4j`), export the topology the script reads
(`RELATE_BOLT_HOST=127.0.0.1 RELATE_BOLT_PORT_IDENTITY=7687`) and run the
[driver example](access_mode.py) from the repository root:

```bash
python3 docs/api/bolt/examples/access_mode.py
```

The example writes inside `execute_read` and inside a READ session and
asserts both are refused with the AccessMode code, that a READ session's
count of the probe label is still zero, and that a plain session keeps
the writable default. CI runs this same script in the `relate-bolt` job.
