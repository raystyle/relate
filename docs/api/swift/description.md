# Swift client — description

`Relate` is the embed API for iOS and macOS apps (ADR-0433). It links the
engine in-process as a static XCFramework, so an app gets a durable openCypher
graph with no server and no network: point `Database(path:)` at a directory in
the app's container and the store survives relaunches through its WAL and
Parquet checkpoints.

The package is a thin, hand-written Swift layer over the same tabular C ABI v2
the JavaScript, Java and Go clients wrap: the typed value walker decodes every
cell into a typed `CypherValue` (temporals, points, vectors and durations as
Swift values, not strings to re-parse), the typed params builder binds them
back without JSON, and every failure arrives as one typed error shape carrying
the Neo4j code, GQLSTATUS, stage and retryable flag. Every `QueryResult`
carries the shared result metadata — query type, resolved namespace, mutation
counters, notifications, the structured plan, the statement's bookmark and the
engine's elapsed time with its `parseMs` / `planMs` / `executeMs` phase split
(ADR-0491) — so a Swift caller can tell reads from writes, see which namespace
a `USE`-routed statement ran in, show `EXPLAIN`/`PROFILE` plans, and see which
phase a slow statement spent its time in. `Connection.classify(_:_:)`
(ADR-0773) plans a statement as sent and never executes it — the access
gate's classifier: the result carries the plan-derived query type, the
structured plan and the plan-time notifications, no rows, and a syntax
error throws the same text `query` reports.

Values meet the platform's own types at the edge: a `Foundation.Date` binds
as a `DATETIME` and reads back as the same instant, a `[Float]` embedding
binds as a `FLOAT32` vector, a point is built from a latitude and longitude
or a `CLLocationCoordinate2D`, and a Core ML output array becomes a vector
directly. An app stores what it has without formatting it into text first.

Results read the same way. A `QueryResult` is a collection of records, and a
record's typed accessor (`try record.get("title", as: String.self)`) converts
strictly, naming the column, the type asked for and the kind found when they
disagree. Parameters take Swift values as they are: strings, numbers,
optionals, arrays, dates and an app's own raw-value enums.

A `Statement` is the value form of a query: text plus parameters, built
once, comparable and safe to pass between actors. Written as a string
literal it binds whatever it interpolates as a parameter, so a value can
never become part of the statement text. `Codable` models go both ways: an
`Encodable` value becomes a map parameter, and records, nodes and relationships
decode into `Decodable` types by column or property name.

The concurrency model is the C ABI's, checked by the Swift 6 compiler: a
`Database` may be shared across tasks and actors, a `Connection` may not. An
app does not have to manage that itself. `try await db.read { … }` and
`try await db.write { … }` run a synchronous body on connections the
database owns — one writer and a small set of readers, each on its own
queue — so a view model can await them from the `MainActor`, a list can
keep reading while an import writes, and no transaction is ever held across
a suspension. The synchronous `connect()` API remains for command-line tools,
tests and code that wants to own its connection. The iOS example in
[`examples/ios-snotel`](../../../examples/ios-snotel/) uses the asynchronous
calls and live queries throughout.

Two hooks let an app watch its own store. A trace handler sees every
statement with its timings and parameter names, not values (its statement
text holds any literal spliced into it, and its error may quote a value),
which replaces the logging wrapper apps otherwise write around each query;
statements also appear as signpost intervals in Instruments. A commit stream
reports each committed write with the tags its writer attached, so a view
model can refresh when the data it shows changes, without every write having
to go through one controller.

Most views do not need the stream itself. `db.values { … }` is a read that
runs again after a commit, as an asynchronous sequence, and `@LiveQuery` is
that sequence as a SwiftUI property: a view declares the statement it shows
and is redrawn when a write changes the answer.

A store also opens from the bytes of a `.rl` bundle — a downloaded
artifact, an attachment, a buffer another library hands over — with no
host file on the source side. `Database(bundleBytes:)` is a read-only
view whose reads answer and whose writes refuse, and
`Database.clone(bundleBytes:to:)` publishes those same bytes as a new
writable store at a path of the app's choosing. A fetched bundle becomes
a local store without a temp-file lifecycle: the bytes are read-only
input the store never mutates, a malformed bundle is a typed error
rather than an empty database, and a refused clone never leaves a
destination behind.

For iOS apps, `Database.defaultStoreURL(named:)` is the store's place in
Application Support (not Documents), and `Database.provision(at:from:)`
copies a store shipped in the app bundle there on first launch — atomically,
writable, and with `completeUntilFirstUserAuthentication` protection so the
app can write while the device is locked after its first unlock. A
`Migrator` then brings the schema to the version the build expects:
idempotent index and constraint statements every launch, versioned data
steps once each. Call
`checkpointInBackground()` after bulk loads and when the app moves to the
background, so the next launch opens from a snapshot instead of replaying
the WAL. An app and its extensions that share a store put it in their App
Group container; only one process may hold the store writable at a time.
[Relate in an iOS app](../../guides/ios-apps.md) walks through all of this
in one small app.

## Read-only scope

An application that stores user-supplied Cypher and runs it later can run each statement on its own writable connection with the engine's read access mode armed: `Connection.withReadOnly(_:)` (ADR-0887) restores the previous mode when the scope ends, and a write inside it is refused at admission, before any work, with the `Neo.ClientError.Statement.AccessMode` error. It composes with the statement timeout (and a row bound the host applies itself) into the untrusted-query recipe, without a second read-only handle that sees a frozen snapshot.
