#!/usr/bin/env python3
"""Select a namespace over Bolt with the official Neo4j driver (ADR-0117).

Start the server first — behind the `--bolt-identity` compat shim,
because the current python driver validates the HELLO `server` agent and
rejects anything not starting `Neo4j/` (ADR-0293):
  cargo run -p relate-cli -- serve --host 127.0.0.1 --bolt 7687 --database :memory: --bolt-identity Neo4j/5.26.0
The port comes from RELATE_BOLT_PORT_IDENTITY (scripts/bolt-smoke.sh
exports it beside the spawn; unset is a configuration error).
"""
from _topology import bolt_uri
from neo4j import GraphDatabase
from neo4j.exceptions import ClientError

def main():
    driver = GraphDatabase.driver(
        bolt_uri("RELATE_BOLT_PORT_IDENTITY"), auth=("neo4j", "unused"))
    # `database_` is sent as `db` in the auto-commit RUN extra. Routed to
    # `system`, the administration set runs (ADR-0116 §2): SHOW DATABASES
    # lists the two namespaces.
    records, _, _ = driver.execute_query("SHOW DATABASES", database_="system")
    assert sorted(r["name"] for r in records) == ["neo4j", "system"], records
    # A data query routed to `system` fails: it holds no graph.
    try:
        driver.execute_query("MATCH (n) RETURN count(n) AS c", database_="system")
        raise AssertionError("a data query on system must fail")
    except ClientError as e:
        assert "The following unsupported clauses were used: MATCH." in str(e), e
    # The selection does not carry over: this RUN is back in `neo4j`, and
    # the failed query above left the driver usable.
    records, _, _ = driver.execute_query(
        "CREATE (p:Probe {name: 'Ada'}) RETURN p.name AS name"
    )
    assert records[0]["name"] == "Ada"
    # An unknown database fails with the CE text and Neo4j's code
    # (LABS-323 finding D-46).
    try:
        driver.execute_query("RETURN 1 AS n", database_="nosuch")
        raise AssertionError("database_='nosuch' must fail")
    except ClientError as e:
        assert "Graph not found: nosuch" in str(e), e
        assert e.code == "Neo.ClientError.Database.DatabaseNotFound", e
    driver.close()
    print("ok")

if __name__ == "__main__":
    main()
