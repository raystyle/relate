# Namespace example

Run with `cargo run -p relate --example namespace`.

Every store has two fixed namespaces callers can name (ADR-0116 §1,
ADR-0830): `neo4j` (the user data graph) and `system` (SHOW commands,
supported administration commands and procedure calls only). The example
connects with the default `neo4j` session namespace, writes user data,
selects a namespace with `USE`, opens a `system` session with
`Database::connect_namespace("SYSTEM")` (names match case-insensitively),
runs `SHOW DATABASES` there (two rows), connects with a typed `Namespace`
(`Database::connect_typed` — no name parsing, ADR-0150), switches a
connection's session namespace with `Connection::set_namespace` between
transactions, and shows that the hidden `system_ontologies` name fails
like an unknown one (`Graph not found`). Each `QueryResult` reports the
namespace its statement ran in (ADR-0117 §7).
