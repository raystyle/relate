# .NET client — description

`Relate.Net` embeds Relate in C#, F# and Visual Basic applications through the
same typed C ABI as the other native language clients. There is no server,
network driver, or alternate engine. Use it for local graph queries and durable
stores inside a managed application.

The API uses disposable databases, connections and transactions; parameter
objects become typed builder entries. Results expose managed records, graph
entities, temporals, vectors and points plus the resolved namespace, query type,
mutation counters, bookmark, notifications, plan and timings. Structured
exceptions retain engine error codes and retryability.
`RelateConnection.Classify` (ADR-0773) plans a statement as sent and never
executes it — the access gate's classifier: the `QueryResult` carries the
plan-derived query type, the plan and the plan-time notifications, no
records, and a syntax error throws the same text `Query` reports.

A `.rl` bundle's bytes open with no host file (ADR-0835):
`RelateDatabase.OpenBytes(bytes)` opens the store the bytes carry as a
read-only view — no lock, nothing written on the source side, a malformed
container a typed storage error — and `RelateDatabase.CloneFromBytes(bytes,
destination)` publishes the same bytes into a new writable store
(suffix-inferred format, exclusive create, failure cleanup). See
[specification](spec.md#opening-from-rl-bundle-bytes-adr-0835).

This adopts [Peter Villadsen’s client](../../../clients/dotnet/UPSTREAM.md)
and its three-language contract suite. Its public API remains; it is
Apache-2.0 licensed ([ADR-0625](../../adr/0625-adopt-the-dotnet-client.md)).
Native builds come from this checkout, and each release publishes the package to
nuget.org as `Relate.Net` — all five RIDs in one package, keyless, through a
trusted-publishing policy on the release pipeline ([ADR-0652](../../adr/0652-publish-the-dotnet-client-to-nuget-via-trusted-publishing.md)).
Install it with `dotnet add package Relate.Net`.

See [specification](spec.md), [user guide](../../../clients/dotnet/docs/UserGuide.md)
and the [executable example](examples/Program.cs). Build requirements and
platform-specific native paths are in the [client README](../../../clients/dotnet/README.md).

## Read-only scope

An application that stores user-supplied Cypher and runs it later can run each statement on its own writable connection with the engine's read access mode armed: `RelateConnection.ReadOnly(body)` (ADR-0887) restores the previous mode when the scope ends, and a write inside it is refused at admission, before any work, with the `Neo.ClientError.Statement.AccessMode` error. It composes with the statement timeout (and a row bound the host applies itself) into the untrusted-query recipe, without a second read-only handle that sees a frozen snapshot.
