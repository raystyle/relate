# Java client: ai.relatedb:relate

## Install

```xml
<dependency>
  <groupId>ai.relatedb</groupId>
  <artifactId>relate</artifactId>
  <version>0.1.0</version>
</dependency>
```

Gradle: `implementation("ai.relatedb:relate:0.1.0")`. Java 17+;
wraps the C ABI via JNA. The jar bundles the native library for all five
supported platforms — no environment variable, no library path.

The jars are not on Maven Central yet; until then build them from a repo
checkout: `cargo build -p relate-ffi --release`, then
`mvn -f clients/java/pom.xml install` (bundles the build host's library).

## Minimal usage

```java
import ai.relatedb.Database;

try (Database db = Database.open(":memory:");          // or "./mydata" / "./task.rl"
     Database.Connection conn = db.connect()) {         // or db.connect("system")
    Database.Result result = conn.query("RETURN $n AS n", java.util.Map.of("n", 1));
    // result.columns(): List<String>        // ["n"]
    // result.rows(): List<List<Object>>     // [[1L]] — positional, typed values
    // result.getQueryType(): QueryType READ | WRITE | READ_WRITE | SCHEMA (ADR-0162)
    // result.isWriteRouted(): boolean — true when write-routed (ADR-0937: writes, schema, dead writes, read-only LOAD CSV)
    // result.getNamespace(): Namespace NEO4J | SYSTEM (resolved)
    // result.getBookmark(): "relate:<n>" after an auto-commit write, else null
    // result.getNotifications(): List<Notification> — [] on a plain run
    // result.getPlan(): PlanDocument | null — EXPLAIN / PROFILE only
    // a seek-started MATCH nests display-only fused children (ADR-0622) — ordinary `children` entries; the wire plan marks them with `FusedInto`; this document adds `fused_into`/`fused_metrics` (null on a real operator)
    // PlanActual.memo: PlanMemo | null — expression-memo counters (probes, hits, inserts, refused, bytes, disabledCount; kinds on the root), null when no memo was probed (ADR-0654)
    // PlanActual.vectorScan: PlanVectorScan | null — {valueScan, companion, filterFirst}, the vector scans by serving path (ADR-0424) plus the sweep's filter-first engagements (ADR-0894), null when none ran; fulltextScan: PlanFulltextScan | null — {postingsRead, docsScored, corpusWarm, corpusBuilt, corpusCold, corpusRebuilt, corpusStatementBuilt, corpusDelta, corpusDocuments, buildEnumerateMs, buildReadTokenizeMs, buildAssembleMs} (ADR-0930, ADR-0973: how the corpus was served, including an exact-term hit ranked from a stale corpus plus the edited documents with no build, and where a build went; all zero on a warm serve); combine: PlanCombine | null — {fusedEntries, fusedBytes, sources: PlanCombineSource[]} on a COMBINE operator, each source {source, kind, index, candidates, vectorScan | fulltextScan} (ADR-0897); expandInto / hashJoin likewise (null unless that operator ran)
}
```

Cells hydrate typed (the value walker of ABI v2, ADR-0502): `Long` /
`Double` / `Boolean` / `String` / `null` / `List` / `Map`, nodes and
relationships as `Node` / `Relationship` records (element id — the primary
identity — plus the deprecated legacy numeric `id` / `startId` / `endId`
longs of ADR-0506, labels/type, properties), paths as `Path`, temporals
as `java.time` values, durations
as `DurationValue` (months, days, seconds, nanos), points and vectors as
`Point` / `VectorValue`. `conn.begin()` / `commit()` / `rollback()` are an
explicit transaction; `commit()` returns its bookmark (or null when the
transaction committed nothing). `Database.openReadOnly(path)` refuses
writes and checkpoints (the store must exist). Errors throw typed
exceptions — see gotchas.

## Android

`implementation("ai.relatedb:relate-android:0.1.0")` (an AAR: `arm64-v8a`
and `x86_64` natives, minSdk 26; needs Android Gradle Plugin 8.5.1+ for
16 KB page support). The `Database` API is identical; the loader resolves
`librelate_ffi.so` from the APK by name, with no extraction. Use this
artifact, not the plain `ai.relatedb:relate` jar, on Android.

## Gotchas

- **A folder store that names its codec opens with no codec argument** —
  the C ABI registers the installed `kind: codec` extensions at its first
  path open, so a store whose `relate.yaml` declares `folder.codec` (or
  whose sidecar records a codec) resolves it; an uninstalled codec or one
  outside the store's pin fails the open with a `StorageError`.
- **PROFILE `PlanActual.rows` is a `Long`:** `null` when the engine did not count the operator's rows (a fold with no tally, ADR-0866).

- **Metadata vocabularies are closed enums** — a `getQueryType()` /
  `getNamespace()` / `Notification` severity and category value outside the documented set throws
  `RelateException` (`ABI contract violated: ...`), like the Go client. The
  offending value echoed into the message is sanitized — non-printable
  characters arrive escaped and the value is bounded.
- **One transaction per connection** — a second `begin()` throws `already in a transaction`, and statements on a connection with an open transaction run inside it (no autocommit beside it). A failed statement fails the
  transaction (every later statement and commit is refused with
  `transaction failed; rollback required` until rollback). Concurrent work, or
  a read that must not join the transaction, goes on another `Connection` from the same `Database`: it reads only
  committed data and runs its own transactions.
- **Native library resolution** — the bundled resource
  `native/<key>/<library>` for the running platform is extracted once per
  version into the user cache (`~/Library/Caches/relate`,
  `~/.cache/relate` or `$XDG_CACHE_HOME`, `%LOCALAPPDATA%\relate`)
  and loaded from there. `-Drelate.native.cache=<dir>` moves the cache
  (read-only home, `noexec` mounts). `RELATE_LIB` overrides the bundled
  library — a development escape hatch only. The system library path is
  never searched.
- **Five platforms only** — `darwin-arm64`, `darwin-x64`, `linux-arm64`,
  `linux-x64` (glibc), `win32-x64`. Anything else fails at first use with
  `relate: unsupported platform os.name=…, os.arch=…`.
- **Classifier jars for smaller deployables** — `osx-aarch_64`,
  `osx-x86_64`, `linux-aarch_64`, `linux-x86_64`, `windows-x86_64` (the
  os-maven-plugin `${os.detected.classifier}` / Gradle osdetector
  vocabulary). Each carries one platform's native; depend on the fat jar
  **or** one classifier jar. A classpath missing the running platform's
  native fails with `relate: no bundled native library for platform
  <key> … add the classifier artifact ai.relatedb:relate:<ver>:<classifier>`.
- **Java 24+ warning** — JEP 472 prints a "restricted method" warning when
  JNA loads native code; `--enable-native-access=ALL-UNNAMED` silences it.
- **Typed ABI v2 required** — the client checks
  `relate_abi_version()` at first use; an older library fails with
  `incompatible librelate_ffi …`.
- **Interior-NUL map keys are refused** — a `String` value keeps its
  interior `\u0000`, but a map *key* holding one throws
  `RelateException`: the C ABI's `map_get` takes a NUL-terminated key,
  and the client refuses the read rather than silently return the value of
  whatever key the truncation lands on.
- **Bookmarks order numerically** — `"relate:<n>"` is not
  lexicographically ordered (`"relate:10"` sorts before
  `"relate:9"`); compare the numeric `n`.
- **Parameter binding is typed** — `query(cypher, Map<String,?>)` binds
  `Long`, `Double`, `Boolean`, `String`, `null`, `List`, `Map`,
  `java.time` temporals, `DurationValue`, `Point` and `VectorValue` (one
  putter per type). An unsupported Java type throws
  `IllegalArgumentException`; never concatenate untrusted input into the
  statement text.
- **Errors are typed, never message-sniffed** — the engine's code +
  GQLSTATUS drive the class: `TransientException` exactly when
  `isRetryable()` is true (the write-write conflict, the retryable
  workspace cap), `ClientException` for `Neo.ClientError.*`,
  `DatabaseException` for `Neo.DatabaseError.*`; every exception carries
  `getCode()`, `getGqlStatus()`, `getStage()` (the closed enum
  `RelateException.Stage`: `COMPILE` / `RUNTIME` / `INTERNAL`),
  `isRetryable()`, `getPosition()` (a `Position(line, column, offset)` record
  when the engine located the error in the statement, ADR-0824; null
  otherwise) and `getKind()` (the machine binding kind, ADR-0745:
  `"StorageError"`, `"SyntaxError"`, `"WriteConflict"` — branch on it,
  never on the message, which is the engine's own text for every engine
  error but the engine-internal variant, ADR-0745).
- **Close what you open** — `Database` and `Connection` are
  `AutoCloseable`; without `close()` a file store cannot be reopened in
  the same JVM. A failed commit ends the transaction (no rollback needed).
- **Library skill in the jar** — `.agents/skills/relate/SKILL.md`
  ships in every jar; library-skills.io scans npm/PyPI only, so copy it
  out by hand (`unzip -p <jar> .agents/skills/relate/SKILL.md`).
- **One writer process per database** — the CLI's single-writer rule
  applies; `:memory:` is ephemeral.

Full contract: `docs/api/java/spec.md` (packaging, load order, error text,
types, namespaces).
- **Cancel (ADR-0906):** `conn.cancel()` ends the running statement from another thread (`query` throws `RelateException`, message `query cancelled`), never waits for it, and does nothing between statements or after `close()`; repeat it from the canceller until the statement returns, since a cancel before the statement starts is dropped. A cancelled statement in an explicit transaction fails it: `rollback()`. Example: `docs/api/java/examples/Cancel.java`.
- **Statement timeout (ADR-0692):** `conn.setStatementTimeout(Duration)` bounds each statement on the connection (`Duration.ZERO` clears; the default is none). A statement past it throws `RelateException` (`query timed out after …`); the connection stays usable. The budget covers parsing and planning as well as execution (ADR-0979).
- **Read-only means a frozen snapshot** — the handle does not see later commits from a writer, and this client has no live (follow) mode (only the Rust engine and the CLI have). Reopen for a fresh view, or query `relate serve --read-only=live`, which tails the writer's WAL.
- **Read-only scope (ADR-0887):** `conn.readOnly(() -> ...)` runs the body with the connection armed read-only and restores the previous mode: a write is refused at admission with code `Neo.ClientError.Statement.AccessMode` (`42N02`), reads run, a transaction begun and ended inside is read-only, arming only narrows, and a read-only open keeps its own `42N18` refusal. Untrusted-query recipe: read-only scope + statement timeout + a row bound you apply.
- **Classification without execution (ADR-0773):** `conn.classify(cypher, params)` plans the statement **as sent** and never executes it: the `Result` carries `getQueryType()`, `getPlan()` and `getNotifications()`, no rows. `classify("PROFILE CREATE (n)")` answers `QueryType.WRITE` and creates nothing; a syntax error throws the same text `query` reports (no `EXPLAIN` prefix).
- **Bundle bytes open and clone (ADR-0835):** `Database.openBytes(byte[] bundle)` opens the store a `.rl` bundle's bytes carry as a read-only view — no host file, no lock, no filesystem touch; writes and checkpoints fail with the engine's read-only refusal (kind `WriteOnReadOnlyAccessDatabase`). `Database.cloneFromBytes(byte[] bundle, String dest)` publishes the same bytes into a new writable store at `dest` (suffix-inferred format, exclusive create, failure cleanup; a refused source never creates the destination). A null or empty bundle is the empty buffer the engine refuses as a store; a null `dest` refuses. 
Compiled example: `docs/api/java/examples/BundleBytes.java`.

- **Byte arrays (ADR-0915):** a `byte[]` parameter binds the engine's byte array and a result holding one is a `byte[]`; it stores as a property, a list holding one is refused.
