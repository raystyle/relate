#!/usr/bin/env python3
"""Read a statement's GQL statuses over Bolt 5.4 with the official Neo4j
driver (ADR-0363, ADR-0941).

Start the server first — behind the `--bolt-identity` compat shim,
because the current python driver validates the HELLO `server` agent and
rejects anything not starting `Neo4j/` (ADR-0293):
  cargo run -p relate-cli -- serve --host 127.0.0.1 --bolt 7687 --database :memory: --bolt-identity Neo4j/5.26.0
The port comes from RELATE_BOLT_PORT_IDENTITY (scripts/bolt-smoke.sh
exports it beside the spawn; unset is a configuration error).
"""
from _topology import bolt_uri
from neo4j import GraphDatabase

def statuses(summary):
    return [g.gql_status for g in summary.gql_status_objects]

def main():
    driver = GraphDatabase.driver(
        bolt_uri("RELATE_BOLT_PORT_IDENTITY"), auth=("neo4j", "unused"))
    # A statement with no notifications sends no `statuses` list: the driver
    # reports its own success status, nothing empty or malformed.
    _, summary, _ = driver.execute_query("RETURN 1 AS n")
    assert statuses(summary) == ["00000"], statuses(summary)
    # An unknown label is a warning with its own status, not the driver's
    # generic 01N42; EXPLAIN has no columns, so the result status is the
    # omitted result, after the warning (Neo4j's precedence).
    _, summary, _ = driver.execute_query("EXPLAIN MATCH (n:StatusesProbe) RETURN n")
    assert statuses(summary) == ["01N50", "00001"], statuses(summary)
    warning = summary.gql_status_objects[0]
    assert warning.is_notification, warning
    assert warning.diagnostic_record["_classification"] == "UNRECOGNIZED", warning
    # The legacy list is unchanged beside it.
    code = summary.notifications[0]["code"]
    assert code == "Neo.ClientNotification.Statement.UnknownLabelWarning", code
    # A profiled statement with a column and no rows leads with no data.
    _, summary, _ = driver.execute_query("PROFILE MATCH (n:StatusesProbe) RETURN n")
    assert statuses(summary) == ["02000", "01N50"], statuses(summary)
    driver.close()
    print("ok")

if __name__ == "__main__":
    main()
