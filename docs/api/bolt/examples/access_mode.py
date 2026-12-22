#!/usr/bin/env python3
"""READ access mode over Bolt (ADR-0742): a write inside `execute_read`
or a READ session is refused with `Neo.ClientError.Statement.AccessMode`
before anything is written — the guarantee official drivers rely on.

Start the server first — behind the `--bolt-identity` compat shim,
because the current python driver validates the HELLO `server` agent and
rejects anything not starting `Neo4j/` (ADR-0293):
  cargo run -p relate-cli -- serve --host 127.0.0.1 --bolt 7687 --database :memory: --bolt-identity Neo4j/5.26.0
The port comes from RELATE_BOLT_PORT_IDENTITY (scripts/bolt-smoke.sh
exports it beside the spawn; unset is a configuration error).
"""
from _topology import bolt_uri
from neo4j import GraphDatabase, READ_ACCESS
from neo4j.exceptions import ClientError

# A private label keeps the example independent of sibling state: CI runs
# the doc examples sequentially against one shared :memory: server.
PROBE = "AccessModeProbe"
COUNT = f"MATCH (n:{PROBE}) RETURN count(n) AS c"


def main():
    driver = GraphDatabase.driver(
        bolt_uri("RELATE_BOLT_PORT_IDENTITY"), auth=("neo4j", "unused"))
    # execute_read begins its transaction with mode "r": a write in the
    # callback is refused with the AccessMode code drivers branch on.
    with driver.session() as session:
        try:
            session.execute_read(
                lambda tx: tx.run(f"CREATE (n:{PROBE})").consume())
            raise AssertionError("a write in execute_read was accepted")
        except ClientError as e:
            assert e.code == "Neo.ClientError.Statement.AccessMode", e.code
    # A READ session's auto-commit RUN carries mode "r" too.
    with driver.session(default_access_mode=READ_ACCESS) as session:
        try:
            session.run(f"CREATE (n:{PROBE})").consume()
            raise AssertionError("a write in a READ session was accepted")
        except ClientError as e:
            assert e.code == "Neo.ClientError.Statement.AccessMode", e.code
    # Reads still run in READ mode, nothing was written, and a plain
    # session keeps the writable default.
    with driver.session(default_access_mode=READ_ACCESS) as session:
        assert session.run(COUNT).single()["c"] == 0
    with driver.session() as session:
        session.run(f"CREATE (n:{PROBE})").consume()
        assert session.run(COUNT).single()["c"] == 1
    driver.close()
    print("ok")

if __name__ == "__main__":
    main()
