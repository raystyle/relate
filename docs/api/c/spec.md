# C ABI — spec

Header (the contract, source of truth):
[`relate.h`](../../../surfaces/relate-ffi/include/relate.h).
Library: `librelate_ffi` (crate `relate-ffi`, builds as `staticlib`
and `cdylib`). Set `RELATE_LIB` to the shared library path for language
clients. The ABI is **version 2** — the typed ABI of ADR-0502 — and
`int relate_abi_version(void)` returns `2`. After the first public
release the ABI is additive-only: a version bump means symbols were
removed or signatures changed.

There is **one API**: the tabular database/connection pair. Result cells
cross through the typed value walker (§ The value walker), parameters
through the typed params builder (§ The params builder), and every
failure travels with the call that failed (§ Error channel). One canonical
entry point per operation (ADR-0220).

Empty URIs honor `RELATE_SNAPSHOT_FORMAT`. Persistent URIs honor
`RELATE_CHECKPOINT_INTERVAL_SECS` and `RELATE_LOGICAL_GRAPH_SIZE_LIMIT`.

## Compatibility gate (ADR-0960)

CI classifies every change to `surfaces/relate-ffi/include/relate.h`
against the merge base (`python3 scripts/check_c_abi.py --base origin/main`).
Additive changes pass: new functions, enum members, typedefs and constants.
Breaking changes fail: a removed or changed prototype (parameter names are
ignored), a removed enum member or changed value, any struct field change,
and a removed or changed typedef or constant. A break passes only with the
`api-break-approved` label applied by a maintainer other than the author.

## Platform requirements

The Linux `librelate_ffi` builds are glibc builds: the release builds them
in the same pinned baseline container as the CLI binaries and gate-checks
each shipped `.so` with the CLI's floor script, so any Linux the CLI
spec's [Platform requirements](../cli/spec.md) covers loads the library
too — the floor value and its distro list live there, in the installer and
in the release gate as one literal. The Android natives are a separate
bionic build (ADR-0750); musl Linux is not a glibc floor and is not
supported.

## Usage

```c
#include "relate.h"

relate_database db = NULL;
relate_connection conn = NULL;
relate_query_result r = NULL;
char *err = NULL;                       /* out-param errors: start NULL */

if (relate_database_open(":memory:", &db, &err) != RELATE_OK) { /* *db is NULL */ }
if (relate_connect_namespace(db, NULL, &conn, &err) != RELATE_OK) { /* *conn is NULL */ }
if (relate_query_params(conn, "RETURN 1 AS n", NULL, &r, &err) == RELATE_OK
        && !relate_result_is_error(r)) {
    int64_t n = 0;
    relate_value_int(relate_value_at(r, 0, 0), &n);   /* 1 */
}
relate_destroy_result(r);
relate_disconnect(conn);
relate_database_close(db);
```

The lifecycle: open a database, connect one or more connections (each in a
session namespace), run statements through `relate_query_params`, destroy
every result, disconnect every connection, close the database. Every
fallible call reports through the error channel below — there is exactly one
error shape and it travels with the call that failed.

## Error channel

One error shape, two delivery points (ADR-0502 §2, ADR-0745). The shape is
a JSON object — no C structs cross the ABI:

```json
{"code":"Neo.ClientError.Statement.ArithmeticError","gql_status":"22G03","stage":"runtime","retryable":false,"kind":"TypeError","message":"type error: / by zero"}
```

| key | type | meaning |
| --- | --- | --- |
| `code` | string | the Neo4j status code (`Neo.<Classification>.<Category>.<Title>`) |
| `gql_status` | string | the GQLSTATUS (five characters) |
| `stage` | `"compile"` \| `"runtime"` \| `"internal"` | parse/plan failure, execution failure, or a failure the engine never saw: a NULL or poisoned handle, a caught panic, an argument that failed to decode, a params-builder refusal |
| `retryable` | bool | the drivers' transient test: `true` exactly when re-running the same work may succeed |
| `kind` | string | the machine-readable binding kind (ADR-0745): `"StorageError"`, `"SyntaxError"`, `"WriteConflict"`, … — the failure class to branch on without parsing the message; `"InternalError"` for the boundary's own failures. The two create-mode refusals (ADR-0890) carry their own kinds — `"StoreNotFound"` for a `MustExist` open of a store that is not there, `"StoreAlreadyExists"` for a `MustNotExist` open (and every clone/snapshot/restore destination refusal) onto one that is — both under the storage family's unchanged class and code |
| `message` | string | the engine's own `Display` text through the in-process embedder's policy (ADR-0745) — the internal stage's storage, locked and IO messages cross, naming the store the embedding host itself supplied, while the engine-internal variant keeps the fixed `internal error` (its text is engine internals, including the panic payloads the engine's own containment wraps into it); the boundary's own message for a NULL/poisoned handle or a refused argument; the fixed `internal error` for a caught panic |
| `line`, `column`, `offset` | integer, optional | where a located error points in the statement (ADR-0824), after `message`: the 1-based line, the 1-based character column and the byte offset of the offending text's start. Present only for an error the engine raised at a source position (most semantic rejections of a statement, ADR-0867); absent, never `null`, otherwise. Positions are statement-relative. The `message` text is unchanged: render the position from these fields. Clients that decode the shape must ignore keys they do not know |

The classification — `code`, `gql_status`, `stage`, `retryable` — comes from
the engine's single table (`relate::error_info`), and `kind` from the one
binding table (`relate::binding_error_metadata`, ADR-0745); Bolt, HTTP, the
CLI, Python and this ABI all derive from them, so a client never
classifies an
error itself. A `point()` argument rejection carries its site's `gql_status` (`22N20` dimension, `22N21` unknown srid/crs, `22N23` latitude, `22N24` non-finite, `22G03` wrong type) under `Neo.ClientError.Statement.ArgumentError`, not `42000`. The message is the in-process embedder's policy (ADR-0745): the engine's own text crosses for every engine error but the engine-internal variant — the same text Python and wasm surface — because the embedding host owns the process and supplied the store path the storage messages name, while `Error::Internal`'s text (engine internals, including wrapped panic payloads) and caught panics keep the fixed `internal error`; the remote boundaries (Bolt, HTTP) keep ADR-0260's genericized text for the whole internal stage. The one text class that stays behind every boundary is a caught panic's payload: the message is the fixed `internal error`, and the payload is logged to the host's stderr only when `RELATE_FFI_LOG=1` is set in the environment (read once per process) — the embedding application's stderr is its channel, so redaction is the default. Never branch on
`message` text; parse the JSON once into a
typed error, branch on `kind`, and map `retryable` to the client's transient class.

Where a failure comes back:

| failure | status | where the shape is |
| --- | --- | --- |
| a statement fails (syntax, type, arithmetic, constraint, conflict, missing parameter, …) | `relate_query_params` / `relate_classify_params` returns **`RELATE_OK`**, `*out` is an **error result** | `relate_result_is_error(r) == 1` and `relate_result_error_json(r)` — result-owned, **do not free**; destroy the result as usual |
| `relate_query_params` / `relate_classify_params` itself fails (NULL/poisoned connection, caught panic, an argument that failed to decode such as invalid UTF-8, a list builder passed as params) | `RELATE_ERROR`, `*out` is NULL | the trailing `char **error_json` out-param — caller-owned, free with `relate_free_string` |
| any other fallible status call: `database_open`, `database_open_read_only`, `connect_namespace`, `conn_set_namespace`, `conn_set_statement_timeout`, `conn_cancel_handle`, `conn_set_access_mode`, `conn_begin`, `conn_commit`, `conn_rollback`, `checkpoint`, every params putter | `RELATE_ERROR` | the trailing `error_json` out-param — caller-owned |
| a walker accessor refuses | NULL / -1 / `RELATE_ERROR` | none — the return value is the whole report (see the walker) |
| `relate_database_close(NULL)` / `relate_disconnect(NULL)` | `RELATE_ERROR` | none — these two calls have no `error_json` out-param |

**The one trap:** a failing statement returns `RELATE_OK`. After every
`RELATE_OK` from `relate_query_params` or `relate_classify_params`, test
`relate_result_is_error` before reading cells.

**Opting out.** Pass NULL for an `error_json` out-param and the call reports
through its status alone.

**Initialize the out-param to NULL** before the call. v2 writes it only on
failure; a stale pointer from an earlier call must not be freed twice.

**Async safety.** There is no thread-local slot. The error belongs to the
call (out-param) or to the result handle the call returned, so a call run on
a worker thread reports its own error to whoever reads that call's outputs.

See [`examples/error_channel.c`](examples/error_channel.c).

## Query input limits (ADR-0257)

Every statement passed to `relate_query_params` or `relate_classify_params` is subject to two hard input limits, enforced in the engine's parser before any planning or execution:

- **Query text size: 4 MiB (4 194 304 bytes).** The cap counts the UTF-8 bytes of one statement's text and is checked before lexing: a text of exactly 4 194 304 bytes is accepted, 4 194 305 bytes is refused.
- **Nesting depth: 500.** Parser nesting (parenthesized expressions, list and map literals, `NOT` and unary-minus chains, function arguments, `CASE`, subqueries and similar) is capped at 500 levels; the front-end lowering boundary enforces the same cap again. The enclosing clause occupies levels of the 500, so the deepest nesting that is accepted depends on the construct and on the clauses around it (between 497 and 501 of the construct itself, for example 499 nested parentheses in `RETURN`), and one level more is refused.

A refused statement is a **statement failure** (see the error channel above): the call returns `RELATE_OK` with an error result, `relate_result_is_error(r)` is 1, and `relate_result_error_json(r)` carries `"kind":"SyntaxError"`, `"code":"Neo.ClientError.Statement.SyntaxError"`, `"gql_status":"42N06"`, `"stage":"compile"` and a message that names the exceeded limit. The process never aborts and the connection stays usable.

## Ownership rules

The return type is the rule: **mutable `char *` is caller-owned,
`const char *` is owned by Relate** (result-owned until the owning
handle is destroyed).

| Handle / pointer | Owner | Free with |
| --- | --- | --- |
| `relate_database` | caller | `relate_database_close` (NULL ⇒ `RELATE_ERROR`, no detail) |
| `relate_connection` | caller | `relate_disconnect` (NULL ⇒ `RELATE_ERROR`, no detail) |
| `relate_cancel_handle` | caller | `relate_cancel_handle_free` (NULL is a no-op); may outlive its connection |
| `relate_query_result` | caller | `relate_destroy_result` (NULL is a no-op) |
| every `relate_value` handle (roots and children) | **the result** | nothing — `relate_destroy_result` frees them all; no per-value free exists |
| `char *` from `error_json` out-params | caller | `relate_free_string` |
| `char *` bookmark from `relate_conn_commit`'s `bookmark_out` | caller | `relate_free_string` |
| `const char *` from `relate_column_name`, `relate_result_error_json`, `relate_result_bookmark`, the result metadata accessors, and every string a value accessor returns | the result | nothing — valid until `relate_destroy_result`; do **not** free |
| a `relate_params` root | caller | `relate_params_free` (also frees every child; NULL and child handles are a no-op) |
| strings and arrays passed to a params putter | — | copied at put time, never retained; caller's buffers may be released immediately |

`relate_free_string` and `relate_params_free` accept NULL as a
no-op. A value handle or a result-owned string must never be touched after
the `relate_destroy_result` that owns it — copy anything you keep into
client-owned memory first.

## Symbol table

Every function the header declares. `relate_status` is
`RELATE_OK = 0` / `RELATE_ERROR = 1`.

### Version and free

| Function | Returns | Notes |
| --- | --- | --- |
| `relate_abi_version(void)` | `int` | `2` for the typed ABI |
| `relate_free_string(char *s)` | `void` | frees a caller-owned string; NULL-safe |

### Database and connection

| Function | Returns | Notes |
| --- | --- | --- |
| `relate_database_open(const char *uri, relate_database *out, char **error_json)` | status | `":memory:"`, a Native directory, or a `file://…` / `*.rl` URI; `*out` NULL on error. The first path open (this or `relate_database_open_read_only`) registers the folder codec extensions installed on the machine as the process's codec provider (ADR-0834), its config directory resolved then, once, so a folder store whose `relate.yaml` names its codec (`folder.codec`) — or whose sidecar records one — opens with that installed `kind: codec` package; a codec no installed package declares (`folder codec 'F' is not available`) or one outside the store's pin (`… does not match the store's pin: …`, the version requirement or the executable's SHA-256, checked before every spawn) is a `StorageError` failure before the folder is touched |
| `relate_database_open_with_create(const char *uri, relate_create_mode mode, relate_database *out, char **error_json)` | status | the writable open carrying a create mode (ADR-0890): `RELATE_CREATE_IF_MISSING` (= 0) is exactly `relate_database_open`; `RELATE_CREATE_MUST_EXIST` (= 1) never creates — a missing store fails with `kind "StoreNotFound"`, a zero-length `.rl` file with the invalid-store-file refusal, never initialized; `RELATE_CREATE_MUST_NOT_EXIST` (= 2) creates only — an existing entry fails with `kind "StoreAlreadyExists"`, atomically on both physical forms, so of N concurrent opens exactly one wins. An unknown enum value is a refused call. See the [compiled create-mode example](examples/create_mode.c) |
| `relate_database_open_read_only(const char *uri, relate_database *out, char **error_json)` | status | opens an existing store without writing, checkpointing or creating (ADR-0136); reads succeed; a write is a statement failure that rides the result and `relate_checkpoint` a status failure on its error channel, both carrying the engine's read-only refusal (kind `WriteOnReadOnlyAccessDatabase`, `gql_status` `42N18`, the engine's own message). A read-only open is a frozen snapshot: it loads once and does not see commits a writer makes afterwards, and this client has no live (follow) mode — only the Rust engine and the CLI do. A long-lived reader reopens for a fresh view, or queries a `relate serve --read-only=live` process, which tails the writer's WAL. |
| `relate_database_open_bytes(const uint8_t *ptr, size_t len, relate_database *out, char **error_json)` | status | the ephemeral bytes grammar (ADR-0835): the exact contents of a `.rl` bundle opened as a read-only view — no host file, no lock, no filesystem touch on the source side. The snapshot loads, any in-bundle WAL past the checkpoint replays, and the buffer is released once the load completes. Reads succeed; writes and checkpoints are refused exactly like `relate_database_open_read_only`. `ptr`/`len` follow the params builder's trusted-length contract (§ The params builder): the buffer must hold `len` bytes, a NULL `ptr` with `len` 0 is the empty buffer (the engine refuses it as a store), NULL with bytes to read is a refused call. `*out` NULL on error |
| `relate_database_clone_from_bytes(const uint8_t *ptr, size_t len, const char *dest, char **error_json)` | status | the durable-target bytes grammar (ADR-0835): the same bytes `relate_database_open_bytes` reads, published into a new store at `dest` by the engine's clone machinery — `dest`'s suffix picks the format (`.rl` / legacy `.cl` bundle, else Native directory), `dest` must not already exist (an existing destination is refused, not adopted), a failure after `dest` is created removes it, and the clone is a writable store. The source bytes validate before the destination is created: a refused source never leaves a destination. Same trusted-length contract and NULL rule as `relate_database_open_bytes`; a NULL `dest` is a refused call |
| `relate_database_close(relate_database db)` | status | frees the handle (also when poisoned); `RELATE_ERROR` on NULL |
| `relate_connect_namespace(relate_database db, const char *name, relate_connection *out, char **error_json)` | status | the one connect entry point, with a session namespace (ADR-0117, ADR-0220); NULL name selects `neo4j` |
| `relate_conn_set_namespace(relate_connection conn, const char *name, char **error_json)` | status | changes the session namespace between transactions; a NULL name is a refused argument, never dereferenced |
| `relate_conn_set_statement_timeout(relate_connection conn, uint64_t timeout_ms, char **error_json)` | status | bounds each following statement on the connection to `timeout_ms` milliseconds (ADR-0692); `0` clears the bound (the default — the embedded library applies no default timeout). A statement past its budget is cancelled and answers an **error result** (a statement failure, not a failed call) with the code `Neo.ClientError.Transaction.TransactionTimedOutClientConfiguration` and the message `query timed out after <N>s\|<N>ms`; the connection stays usable |
| `relate_conn_set_access_mode(relate_connection conn, int32_t mode, char **error_json)` | status | sets the connection's access mode (ADR-0742, ADR-0887): `RELATE_ACCESS_READ` (`1`) arms the read mode, `RELATE_ACCESS_WRITE` (`0`, the default) restores writing. Sticky until set again. An unknown `mode` is `RELATE_ERROR`. A statement the read mode refuses is an **error result** (a statement failure, not a failed call) with the code `Neo.ClientError.Statement.AccessMode` (GQLSTATUS `42N02`), raised at admission before any work |
| `relate_conn_access_mode(relate_connection conn)` | `int` | the armed mode: `0` write, `1` read, `-1` for a `NULL` or poisoned connection. A scoped helper reads it first and restores it |
| `relate_conn_cancel_handle(relate_connection conn, relate_cancel_handle *out, char **error_json)` | status | hands out the connection's cancel handle (ADR-0906) into `*out`; follows the connection's own serialization rule (take it before sharing the connection with the canceller's thread). Each call returns a fresh handle onto the same connection; NULL `conn` or `out` is `RELATE_ERROR` |
| `relate_cancel_handle_cancel(relate_cancel_handle handle)` | `void` | ends the statement running on the handle's connection at its next poll (ADR-0906); safe from **any thread**, lock-free against the connection. A NULL handle, a cancel with no statement running, and a cancel after `relate_disconnect` are all no-ops |
| `relate_cancel_handle_free(relate_cancel_handle handle)` | `void` | releases the handle; NULL is a no-op. Freeing twice, or using a handle after freeing it, is undefined behaviour |
| `relate_disconnect(relate_connection conn)` | status | frees the connection (also when poisoned); `RELATE_ERROR` on NULL |
| `relate_checkpoint(relate_database db, char **error_json)` | status | Parquet snapshot + WAL recycle; not the commit durability boundary (autocommit fsyncs its WAL record before the call returns) |

### Statement and transaction

| Function | Returns | Notes |
| --- | --- | --- |
| `relate_query_params(relate_connection conn, const char *cypher, const relate_params params, relate_query_result *out, char **error_json)` | status | the one query entry point (ADR-0220). `params` is a builder root or a `put_map` child (read, not modified, reusable) or NULL for no parameters; a list builder is refused. A statement failure returns `RELATE_OK` with an error result; `RELATE_ERROR` is connection-level only, with `*out` NULL |
| `relate_classify_params(relate_connection conn, const char *cypher, const relate_params params, relate_query_result *out, char **error_json)` | status | classify a statement without executing it (ADR-0773): the statement **as sent** planned with `params` bound (same rules as `relate_query_params`), answered with the EXPLAIN run's result shape — `relate_result_query_type`, `relate_result_plan_json` and `relate_result_notifications` populated, no columns or rows. Nothing executes under any preamble: `PROFILE CREATE (n)` answers `"w"` and leaves the graph untouched. A syntax error rides the result (`RELATE_OK`, error result) echoing the caller's own statement with the caller's caret — byte-identical to `relate_query_params`'s report, no injected `EXPLAIN` prefix. Same error-channel rules as `relate_query_params` |
| `relate_conn_begin(relate_connection conn, char **error_json)` | status | explicit transaction (ADR-0028); single-level, one active per connection |
| `relate_conn_commit(relate_connection conn, char **bookmark_out, char **error_json)` | status | commits the explicit transaction. `RELATE_OK`: `*bookmark_out` is the bookmark — caller-owned, free with `relate_free_string` — or NULL when the transaction committed nothing. `RELATE_ERROR`: the commit failed, `*bookmark_out` is NULL and `*error_json` carries the shape. A NULL `bookmark_out` is a refused call (the transaction is **not** committed) — see Bookmarks |
| `relate_conn_rollback(relate_connection conn, char **error_json)` | status | rolls back |
| `relate_destroy_result(relate_query_result result)` | `void` | destroys the result and every value handle and string it owns; NULL-safe |

### Result shape and metadata

Every string in this block is result-owned: valid until
`relate_destroy_result`, never freed by the caller. A NULL result gives
`0` / `0.0` / NULL; an **error result** gives NULL for the string accessors
and `0.0` for the timing accessors (and `relate_row_count` 0 — an error
result has no cells).

| Function | Returns | Notes |
| --- | --- | --- |
| `relate_column_count(result)` | `long long` | `0` on NULL |
| `relate_row_count(result)` | `long long` | `0` on NULL and on an error result |
| `relate_column_name(result, col)` | `const char *` | NULL when out of range |
| `relate_result_is_error(result)` | `uint8_t` | 1 on an error result, 0 on a good result, 0 on NULL |
| `relate_result_error_json(result)` | `const char *` | the error shape on an error result, NULL on a good result |
| `relate_result_bookmark(result)` | `const char *` | the auto-commit bookmark (see Bookmarks) |
| `relate_result_query_type(result)` | `const char *` | the query type (ADR-0162): exactly `"r"`, `"w"`, `"rw"` or `"s"`, classified from the plan; EXPLAIN/PROFILE report the wrapped statement's type |
| `relate_result_is_write_routed(result)` | `uint8_t` | conservative write-routing flag (ADR-0937): `1` when the statement routes through the write engine (including constant-false dead writes and read-only `LOAD CSV` whose query type is `"r"`), `0` otherwise, on an error result, or on NULL |
| `relate_result_plan_cache(result)` | `const char *` | the plan-cache stage (ADR-0503, ADR-0687, ADR-0700): exactly `"hit-template"`, `"hit-raw-fastpath"`, `"replan"`, `"miss"` or `"bypassed"` |
| `relate_result_namespace(result)` | `const char *` | the resolved namespace (ADR-0117): exactly `"neo4j"` or `"system"` — the `USE` target when the statement carries one, otherwise the session namespace |
| `relate_result_stats(result)` | `const char *` | the mutation counters as a JSON object string (ADR-0216): the canonical 11, snake_case, zeros included |
| `relate_result_notifications(result)` | `const char *` | the query notifications as a JSON array string (ADR-0363), always present on a good result, `[]` on a plain run |
| `relate_result_plan_json(result)` | `const char *` | the structured plan as a `relate.plan/v1` document (ADR-0381), NULL when the statement carried no plan |
| `relate_result_elapsed_ms(result)` | `double` | the engine-reported statement elapsed, wall-clock ms (ADR-0221) |
| `relate_result_parse_ms(result)` / `_plan_ms` / `_execute_ms` | `double` | the phase split (ADR-0491): three disjoint sub-windows of the elapsed — parse/lowering, bind+plan, dispatch (or the EXPLAIN render); their sum never exceeds the elapsed |

Mutation counters (the 11): `nodes_created`, `nodes_deleted`,
`relationships_created`, `relationships_deleted`, `properties_set`,
`labels_added`, `labels_removed`, `indexes_added`, `indexes_removed`,
`constraints_added`, `constraints_removed`.

### The value walker

`relate_value` is an opaque handle to one value of a result.
`relate_value_at` returns a cell's root; the list and map accessors
descend. **Every handle — roots and the children minted lazily below them —
is owned by the result**; there is no per-value free, and
`relate_destroy_result` frees them all.

`relate_value_kind` returns one enumerator of
`enum relate_value_kind` — one per engine value shape, discriminated
**structurally at every depth** (a user map shaped like a node is still
`MAP`; a nested path is still `PATH`):

`RELATE_V_NULL=0`, `_BOOL=1`, `_INT=2`, `_FLOAT=3`, `_STRING=4`,
`_NODE=5`, `_RELATIONSHIP=6`, `_PATH=7`, `_LIST=8`, `_MAP=9`, `_POINT=10`,
`_DATE=11`, `_TIME=12`, `_LOCAL_TIME=13`, `_DATETIME=14`,
`_LOCAL_DATETIME=15`, `_DURATION=16`, `_VECTOR=17`, `_UUID=18` (ADR-0747:
`relate_value_string` serves the UUID's canonical hyphenated text),
`_BYTES=19` (ADR-0915: a byte array; `relate_value_bytes` reads it, and
before ADR-0915 it crossed as LIST of INT). A Cypher `null` is a handle of kind `NULL`,
never a NULL handle — a NULL handle means "no such value" (index out of
range, absent map key, an error result). A client meeting an enumerator it
does not know (a later, additive ABI) treats it as a defined, reportable
case — never a crash, never a silent null.

**Refusal convention.** Out-of-kind access — calling an accessor on the
wrong kind, on a NULL handle, or with a NULL out-param — is a **defined
refusal**, never undefined behaviour, and never poisons anything; the handle
stays usable:

- pointer returns (`const char *`, `relate_value`) return NULL. An
  in-kind call returns NULL only for `_list_get`/`_map_key` past the end,
  `_map_get` of an absent key, and an element id in the `system` namespace
  (which has no elements);
- count returns (`_kind`, `_list_len`, `_map_len`, `_vector_dim`) return -1;
- scalar reads return `relate_status`: `RELATE_OK` with the
  out-params written, or `RELATE_ERROR` with them untouched. No
  `error_json` is produced — the status is the report.

| Function | Serves | Notes |
| --- | --- | --- |
| `relate_value_at(result, row, col)` | — | the cell's root handle; NULL when either index is negative/out of range (an error result has no cells) or the result is NULL |
| `relate_value_kind(v)` | — | the kind enumerator; -1 for a NULL handle |
| `relate_value_bool(v, uint8_t *out)` | BOOL | 0/1 |
| `relate_value_int(v, int64_t *out)` | INT | lossless |
| `relate_value_float(v, double *out)` | FLOAT | NaN and ±Inf included |
| `relate_value_is_nan(v, uint8_t *out)` / `_is_inf` | FLOAT | 1 when NaN / infinite (either sign) |
| `relate_value_string(v, size_t *len)` | STRING | NUL-terminated UTF-8, result-owned; `*len` (when non-NULL) is the byte length without the terminator — a string with an interior NUL crosses whole |
| `relate_value_bytes(v, const uint8_t **data, size_t *len)` | BYTES | `*data` is a result-owned pointer to the payload (non-NULL, also for the empty array), `*len` its length; any other kind, a NULL handle or a NULL out-param → `RELATE_ERROR` with both untouched |
| `relate_value_element_id(v)` | NODE, RELATIONSHIP | spelled exactly as Cypher `elementId()` returns it (`"4:rl-id:n0"`, `"5:rl-id:r0"`), so `WHERE elementId(n) = $id` round-trips |
| `relate_value_start_element_id(v)` / `_end_element_id` | RELATIONSHIP | the end nodes' element ids |
| `relate_value_id(v, int64_t *out)` | NODE, RELATIONSHIP | the deprecated numeric entity id — exactly the INTEGER Cypher `id()` returns for the same entity (ADR-0506); driver providers that decide entity equality by numeric id read it here |
| `relate_value_start_id(v, int64_t *out)` / `_end_id` | RELATIONSHIP | the endpoints' numeric ids, as `id(startNode(r))` / `id(endNode(r))` return them; wrong kind (a NODE, a non-entity) or NULL handle → `RELATE_ERROR` with `*out` untouched — an entity always carries an id, so there is no in-kind refusal |
| `relate_value_list_len(v)` | LIST, PATH, NODE | LIST: its items; PATH: 2n+1 elements (node, rel, …, node); NODE: its labels |
| `relate_value_list_get(v, i)` | LIST, PATH, NODE | child handle; NULL past the end |
| `relate_value_map_len(v)` | MAP, NODE, RELATIONSHIP | MAP: entries; entities: their properties; entries keep engine order |
| `relate_value_map_key(v, i, size_t *len)` | MAP, entities | key `i`, NUL-terminated UTF-8 with `*len` as for `_string`; NULL past the end |
| `relate_value_map_get(v, key)` | MAP, entities | the value under a NUL-terminated UTF-8 key; NULL when absent — a present key holding Cypher `null` returns a `RELATE_V_NULL` handle |
| `relate_value_year/_month/_day(v, int64_t *out)` | DATE, DATETIME, LOCAL_DATETIME | month 1-12, day 1-31 |
| `relate_value_hour/_minute/_second/_nanosecond(v, int64_t *out)` | TIME, LOCAL_TIME, DATETIME, LOCAL_DATETIME | nanosecond is sub-second, 0-999999999 |
| `relate_value_offset_seconds(v, int64_t *out)` | TIME, DATETIME | the UTC offset |
| `relate_value_zone(v)` | TIME, DATETIME | the named-zone id (`"Europe/Stockholm"`, `"UTC"`), or `""` when the value carries only an offset (always `""` for TIME); result-owned |
| `relate_value_duration(v, int64_t *months, *days, *seconds, *nanos)` | DURATION | the four lossless components; `PT36H` ≠ `P1DT12H` |
| `relate_value_point(v, int32_t *srid, int32_t *dim, double *x, *y, *z)` | POINT | dim 2 or 3; x/y = longitude/latitude for a geographic srid; `z` written only when `*dim` is 3; every out-param must be non-NULL |
| `relate_value_vector_dtype(v)` | VECTOR | the engine's canonical coordinate-type name — `INTEGER8`, `INTEGER16`, `INTEGER32`, `INTEGER`, `FLOAT16`, `BFLOAT16`, `FLOAT32` or `FLOAT`; result-owned |
| `relate_value_vector_dim(v)` | VECTOR | the dimension |
| `relate_value_vector_float(v, i, double *out)` | VECTOR | the four `FLOAT*` dtypes; an integer-kind vector or an out-of-range index refuses (a float-kind vector widens an `Int`-family coordinate — ADR-0706) |
| `relate_value_vector_int(v, i, int64_t *out)` | VECTOR | an `Int`-family coordinate; a float coordinate or an out-of-range index refuses |

The rest of an entity reads through the generic accessors: a NODE's labels
are its list (each item a STRING) and its properties its map; a
RELATIONSHIP's type is its string and its properties its map. The numeric
id accessors (`_id`, `_start_id`, `_end_id`, ADR-0506) exist for driver
providers that decide node / relationship equality the way the stock Neo4j
drivers do — by the deprecated numeric `id`; prefer the element ids for
everything user-facing.

Temporals cross as components and the zoned kinds report their **local wall
clock**; ISO text is a client rendering choice. Walk a cell once into client
objects — every accessor is one FFI call.

See [`examples/walker.c`](examples/walker.c) — a complete recursive decoder.

### The params builder

The typed params builder is the inbound mirror of the walker: each putter
binds one kind from the same components the walker reads back. There is no
JSON parameter path.

**Builders.** `relate_params_new()` returns a root: the statement's MAP
of named parameters (it never returns NULL). `relate_params_put_list` /
`_put_map` insert an empty nested LIST / MAP and write its child builder to
`*child`; a child takes the same putters. The container decides the name
rule: a MAP takes a non-NULL, unique UTF-8 name; a LIST takes a NULL name
and appends in call order.

**Lifetime.** One tree, one owner: the root owns every child.
`relate_params_free(root)` frees the tree; on a child or NULL it is a
no-op. A child stays valid — and open for puts — until its root is freed.
There is no build or close step: `relate_query_params` reads the builder
as it stands, without modifying it, so the same root may back many
statements and be extended between them (an existing name cannot be
overwritten — a duplicate is refused). `params` may also be a `put_map`
child; a list builder is refused. Strings and arrays passed to a putter are
copied. A builder must not be used from two threads at once.

**Refusals.** Every putter returns `relate_status`. A NULL builder, a
name that breaks the container's rule, a NULL required pointer, invalid
UTF-8, an out-of-range component or non-existent date, an unknown zone, a
DST-gap wall clock, a srid/dimension mismatch, a coordinate the vector dtype
cannot hold exactly, or nesting past the engine's value-depth cap is a
**defined refusal**: `RELATE_ERROR` with the error shape (internal
stage) in `*error_json` (NULL opts out), the builder unchanged and still
usable. On a container refusal `*child` is untouched.

**Fixed caps** (OPLANE_REQ-00340363/57, LABS-937): 100 000 entries per
list/map container, 4096 bytes per parameter name, and a builder-wide
byte budget of 16 MiB — the one wire-message bound
(`relate_core::MAX_WIRE_MESSAGE_BYTES`, which Bolt's framing also
derives from), covering every entry's name, value bytes and a fixed
overhead across all nested containers, so the aggregate is bounded, not
just each container; `put_string` refuses an over-budget length before
copying its bytes. Each is a defined refusal one past its limit (tested
at the boundary). Fixed constants, no knob — the house rule of
ADR-0257's 4 MiB/500 and ADR-0462's depth cap.

**Trusted lengths.** A `len`/`dim` argument and the buffer behind it are
trusted: Rust cannot detect a short or unterminated buffer, so passing
one is undefined behaviour. Name buffers must be NUL-terminated (they
are read as C strings; an interior NUL in a name is a defined refusal).

| Function | Notes |
| --- | --- |
| `relate_params_new(void)` | the root builder |
| `relate_params_free(p)` | frees the root and every child; NULL/child: no-op |
| `relate_params_put_null(p, name, &err)` | |
| `relate_params_put_bool(p, name, uint8_t v, &err)` | 0 is false, any other value true |
| `relate_params_put_int(p, name, int64_t v, &err)` | full int64 range |
| `relate_params_put_float(p, name, double v, &err)` | NaN/±Inf bind |
| `relate_params_put_bytes(p, name, const uint8_t *v, size_t len, &err)` | `len` bytes, any value (ADR-0915); an interior zero crosses whole; a NULL `v` with no bytes binds the empty byte array, a NULL `v` that claims bytes refuses ("null bytes value"); read back as kind `RELATE_V_BYTES` |
| `relate_params_put_string(p, name, const char *v, size_t len, &err)` | `len` bytes of UTF-8; an interior NUL crosses whole; invalid UTF-8 refuses; a NULL `v` with no bytes binds the empty string (a marshalling layer may hand a zero-length buffer over as NULL — koffi does), a NULL `v` that claims bytes refuses ("null string value"); `put_null` binds an explicit null |
| `relate_params_put_date(p, name, year, month, day, &err)` | a real calendar date |
| `relate_params_put_local_time(p, name, hour, minute, second, nanosecond, &err)` | wall clock only |
| `relate_params_put_time(p, name, hour, minute, second, nanosecond, offset_seconds, zone, &err)` | wall clock + offset; a non-NULL zone supplies the offset, resolved at the current instant as Cypher's `time({timezone: …})` does — a TIME keeps no zone id |
| `relate_params_put_local_datetime(p, name, y, mo, d, h, mi, s, ns, &err)` | wall clock only |
| `relate_params_put_datetime(p, name, y, mo, d, h, mi, s, ns, offset_seconds, zone, &err)` | NULL zone: offset-only. Non-NULL named zone (a tz-database region (`Europe/Berlin`, or a single-word name such as `Japan`) or a `UTC`/`GMT`-prefixed zone like `"UTC"`): the value keeps the zone in its canonical spelling (`utc` keeps `UTC`, `gmt+3` keeps `GMT+03:00`; the walker reads it back); the offset is resolved from it at that wall clock, `offset_seconds` ignored; a DST overlap takes the earlier offset (ADR-0178), a gap refuses; a spelling that names no zone (`EST`, `MST`, `HST`, an unknown name) refuses (ADR-0856) |
| `relate_params_put_duration(p, name, months, days, seconds, nanos, &err)` | any int64 values; the walker reads back the engine's normalized split |
| `relate_params_put_point(p, name, int32_t srid, x, y, const double *z, &err)` | 7203/4326 with `z` NULL; 9157/4979 with `z` pointing at the third coordinate; any other pairing refuses |
| `relate_params_put_vector_float(p, name, const char *dtype, const double *values, size_t dim, &err)` | the four `FLOAT*` dtypes; each coordinate exactly representable |
| `relate_params_put_vector_int(p, name, const char *dtype, const int64_t *values, size_t dim, &err)` | the four `INTEGER*` dtypes; each value within the dtype's width |
| `relate_params_put_list(p, name, relate_params *child, &err)` / `_put_map` | nested container; child owned by the root |

Components are `int64_t`, as the walker reads them: month 1-12, day 1-31, hour
0-23, minute 0-59, second 0-59, nanosecond 0-999999999, `offset_seconds`
within ±18:00 (±64800).

Every parameter a statement references must be supplied (a bound `null` is
fine); a missing one fails the statement before it executes with
`semantic error: ParameterMissing: Expected parameter(s): <names>`
(ADR-0308) — an error result, never a fabricated `null` binding.

See [`examples/params.c`](examples/params.c).

### Bookmarks

A bookmark is the engine's commit sequence in the ADR-0310 string form
`"relate:<n>"`. `n` is the store's commit sequence, monotonically
increasing across every connection and surface, so a later commit carries a
greater `n`. Compare the parsed `n`, never the strings: `relate:10` sorts
before `relate:9` lexicographically. Clients never mint bookmarks
from a local counter.

- **Auto-commit:** `const char *relate_result_bookmark(r)` is
  result-owned — copy it before `relate_destroy_result`. It returns NULL
  when the statement committed nothing: a read, a write whose row pipeline
  was empty, an EXPLAIN, a statement inside an explicit transaction, or an
  error result.
- **Explicit transaction:** `relate_conn_commit(conn, &bookmark, &err)`
  commits and reports through its status (ADR-0510). `RELATE_OK` with
  `*bookmark` set ⇒ committed: the bookmark is a caller-owned string (free
  with `relate_free_string`). `RELATE_OK` with `*bookmark` NULL ⇒
  committed nothing (no bookmark is fabricated for a commit that crossed
  no WAL boundary; the caller's last bookmark stays current).
  `RELATE_ERROR` ⇒ the commit failed (`*bookmark` is NULL, `*err`
  carries the shape) — a `retryable: true` conflict belongs to the
  driver's retry loop. The status alone distinguishes the three, so
  opting out of `err` loses nothing but the detail. `bookmark_out` must
  not be NULL: a NULL bookmark out-param is a refused call
  (`RELATE_ERROR`, "null out pointer") and the transaction is **not**
  committed — commit is the durability boundary, and the ABI refuses
  rather than run it with the bookmark discarded.

See [`examples/bookmarks.c`](examples/bookmarks.c).

## Namespaces (ADR-0117)

Every store has the fixed namespaces `neo4j` and `system` (ADR-0116,
ADR-0830). A connection's session namespace — `neo4j`
by default — is where its statements run when they carry no `USE` clause; a
`USE` clause routes one statement only. Names match case-insensitively.

- `relate_connect_namespace(db, name, &conn, &err)` opens a connection
  whose session namespace is `name`; a NULL name selects `neo4j`.
- `relate_conn_set_namespace(conn, name, &err)` changes the session
  namespace, only **between** transactions: while an explicit transaction is
  open it fails with a message ending
  `Cannot change the namespace while a transaction is open.`

An unknown name on either call fails with a message ending
`Graph not found: <name>` (ADR-0146; live CE wire 42001 with a 42N00 cause).

See [`examples/namespace.c`](examples/namespace.c) and
[`examples/result_metadata.c`](examples/result_metadata.c).

### Statement timeout (ADR-0692)

The budget bounds the whole statement, planning included: a statement still being parsed, bound or planned when the deadline passes (or a host cancel arrives) is stopped the same way and returns the same error, not only one that is executing (ADR-0979).

`relate_conn_set_statement_timeout(conn, timeout_ms, &err)` bounds each
following statement on one connection. A statement still running past its
budget is cancelled through the engine's cancellation flag (ADR-0111); the
call that ran it returns `RELATE_OK` with an error result whose
`relate_result_error_json` carries the code
`Neo.ClientError.Transaction.TransactionTimedOutClientConfiguration` and the
message `query timed out after <N>s` (`<N>ms` when not a whole second), and
the connection stays usable. `0` clears the bound. The clock covers the whole
statement; inside an explicit transaction each statement has its own, and
inside `CALL { … } IN TRANSACTIONS` the budget covers all batches (the
in-flight batch is rolled back, committed batches stay). The embedded
library applies no default; the network surfaces default to 30 s.

See [`examples/statement_timeout.c`](examples/statement_timeout.c).

### Cancel handle (ADR-0906)

`relate_conn_cancel_handle(conn, &handle, &err)` returns a handle that ends
the statement running on `conn` from another thread, where the statement
timeout needs its budget chosen in advance. Take it once, outside any
statement, and hand it to the thread that decides to stop work.

- **Lock-free.** A statement call holds the connection for its whole run, so
  the cancel does not go through it: `relate_cancel_handle_cancel(handle)`
  reads a slot the connection and its handles share and takes no connection
  lock. It is safe from any thread and returns at once; it does not wait for
  the statement to stop.
- **What a cancel does.** The running statement ends at its next poll. The
  call that ran it returns `RELATE_OK` with an **error result** (a statement
  failure, not a failed call) carrying the ordinary cancellation: code
  `Neo.ClientError.Transaction.TransactionTimedOut` (Neo4j's code for a
  terminated statement), message `query cancelled` — distinct from a
  statement timeout, whose message names its budget. The connection stays usable.
- **Between statements it does nothing.** A cancel is neither queued nor
  sticky, so a late cancel never aborts the next statement. The caller learns
  the outcome from the statement's own result: a statement that finished
  first answers its own result, never an error.
- **Transactions.** A cancelled statement fails like a timed-out one. Inside
  an explicit transaction it fails the transaction, which must be rolled back
  (`relate_conn_rollback`); a statement in a write batch is undone and the
  batch stays. A cancel during `relate_conn_commit`'s deferred re-check ends
  the commit with nothing durable decided.
- **Lifetime.** Each call returns its own handle; free each with
  `relate_cancel_handle_free`. A handle keeps working after
  `relate_disconnect(conn)` as a no-op, so a canceller thread never races the
  connection's lifetime. It must not be used after it is freed.

See [`examples/cancel_handle.c`](examples/cancel_handle.c).

### Access mode (ADR-0887)

`relate_conn_set_access_mode(conn, RELATE_ACCESS_READ, &err)` arms the
engine's read access mode on a writable connection. The plan gate then
refuses, before any work, every statement that would change the graph or the
catalog: `CREATE`/`SET`/`DELETE`/`MERGE`, a `CALL { … }` whose body writes,
schema statements, `db.createLabel`, `db.checkpoint`, and `EXPLAIN` of a
write. Reads, `SHOW` and `EXPLAIN` of a read run. The call that ran the
refused statement returns `RELATE_OK` with an error result whose code is
`Neo.ClientError.Statement.AccessMode` (GQLSTATUS `42N02`, never retryable);
the connection stays usable.

The setter is sticky, like the statement timeout, so a caller that wants
read-only for one statement or transaction reads the mode with
`relate_conn_access_mode`, arms it, and restores the value it read. Arming
a connection that is already read stays read. The raw setter is not
narrowing-only: a caller can pass `RELATE_ACCESS_WRITE` and widen a
connection the host armed read. The language clients' scoped helpers are
the narrowing-safe path, because they restore exactly the mode they read;
application code uses them and never holds the raw setter. A read-only open
(`relate_database_open_read_only`) is a separate gate with its own refusal
(`WriteOnReadOnlyAccessDatabase`, `42N18`) that `RELATE_ACCESS_WRITE` does
not lift. The language clients wrap the pair in a scoped helper.

The untrusted-query recipe is three knobs: this mode, a statement timeout,
and a row bound the host applies itself (`LIMIT`, or how it reads the
result).

See [`examples/access_mode.c`](examples/access_mode.c).

## One transaction per connection

A `relate_connection` is one session with one transaction slot.

- `relate_conn_begin` on a connection that already holds a transaction fails
  with `already in a transaction`.
- While a transaction is open, every statement on that connection runs inside
  it, `relate_query_params` included: there is no autocommit beside an open
  transaction, and `relate_conn_rollback` discards those statements with the
  rest. Such a statement's result carries no bookmark.
- A statement failure fails the transaction. Every later statement and
  `relate_conn_commit` on that connection is refused with
  `transaction failed; rollback required` until `relate_conn_rollback`.
- For concurrent work, open another connection on the same `relate_database`
  (`relate_connect_namespace`). A second connection reads only committed data,
  runs its own autocommit statements, and can begin and commit its own
  transaction while the first stays open. A write-write overlap surfaces as a
  retryable conflict at commit.

See [`two_connections.c`](examples/two_connections.c).

## Threading

A `relate_database` may be shared across threads; a
`relate_connection` must **not** be — all calls that share a connection
must be serialized by the caller (one call at a time). Distinct connections
may be used from distinct threads. Because every failure travels with the
call that produced it, the error channel is async-safe: a call run on a
worker thread reports its own error.

The one exception is the cancel handle (ADR-0906):
`relate_cancel_handle_cancel` may be called from any thread, concurrently
with a call running on the handle's connection — that is its purpose.
`relate_conn_cancel_handle` itself follows the connection rule, so take the
handle before the canceller's thread can reach the connection.

## Panic safety

Every entry point catches Rust panics at the FFI boundary (an unwind
crossing into C would be undefined behavior). If a call panics, the handle
is **POISONED**: it is not freed, but every subsequent call on it returns a
defined failure — `RELATE_ERROR` with the internal-stage error shape, or
a 0/NULL result accessor — instead of touching the possibly-inconsistent
database. Recover by closing the handle and opening a new one; close and
destroy still free a poisoned handle.

## Invocation

```sh
cargo build -p relate-ffi
cc -I surfaces/relate-ffi/include docs/api/c/examples/return_one.c \
   -L target/debug -lrelate_ffi -o /tmp/return_one
DYLD_LIBRARY_PATH=target/debug /tmp/return_one   # prints: n / 1
```

CI compiles and runs every `.c` file in
[`examples/`](examples/) via `scripts/ffi-compile-example.sh`:

- [`return_one.c`](examples/return_one.c) — open, connect, one query, one
  INT cell through the walker.
- [`error_channel.c`](examples/error_channel.c) — the two error channels
  (an out-param failure and an error result) side by side.
- [`walker.c`](examples/walker.c) — a complete recursive decoder over every
  kind, plus the value kinds' refusal behaviour.
- [`params.c`](examples/params.c) — the typed params builder: scalars,
  nested list/map children, temporals, point, vector; reuse of one root.
- [`transaction.c`](examples/transaction.c) — an explicit multi-statement
  transaction.
- [`two_connections.c`](examples/two_connections.c) — one transaction per
  connection: a second connection reads committed data and runs its own
  transaction; a failed transaction refuses statements until rollback.
- [`bookmarks.c`](examples/bookmarks.c) — the auto-commit and
  explicit-commit bookmarks, and the commit that committed nothing.
- [`namespace.c`](examples/namespace.c) — namespaces and the
  not-queryable refusal.
- [`result_metadata.c`](examples/result_metadata.c) — query type, resolved
  namespace, stats, timings.
- [`notifications.c`](examples/notifications.c) — the engine-native
  notification list.
- [`plan.c`](examples/plan.c) — the `relate.plan/v1` plan document.

## The agent-native plan document (`relate.plan/v1`)

`relate_result_plan_json` returns the statement's structured plan as a
`relate.plan/v1` document (ADR-0381) — the schema our own bindings hand
out, deliberately distinct from the Neo4j-facing plan shape the Bolt and
HTTP surfaces emit (ADR-0357, ADR-0365). NULL means the statement carried no
plan.

```json
{
  "schema": "relate.plan/v1",
  "profiled": true,
  "statement": "MATCH (n:Person) RETURN n.name AS name",
  "root": {
    "operator": "ProduceResults",
    "details": "name",
    "identifiers": ["name"],
    "estimated_rows": null,
    "estimate_provenance": null,
    "actual": {
      "rows": 3, "time_ms": 0.004, "total_time_ms": 0.046, "db_hits": 3,
      "memory_bytes": 66, "expression_built_bytes": 0,
      "hops": 0, "neighbor_walks": 0, "node_reads": 3
    },
    "children": [ /* the same shape, one object per operator */ ],
    "warnings": [ {
      "code": "Neo.ClientNotification.Statement.CartesianProduct",
      "gql_status": "03N90", "severity": "INFORMATION", "category": "PERFORMANCE",
      "title": "…", "description": "…", "remedy": "…"
    } ]
  }
}
```

- `profiled` — `true` on a `PROFILE` tree (the nodes carry `actual`),
  `false` on `EXPLAIN` (`actual` is `null`).
- `statement` — the planned statement as echoed, or `null`.
- `statement_peak_working_set_bytes` — present on a `PROFILE` document when
  nonzero (ADR-0871): the peak live logical working set (in unrounded bytes)
  retained across the statement via ADR-0463's `WorkspaceCharge` meter; absent
  when zero or on `EXPLAIN`.
- Each node: `operator`, `details`, `identifiers`, `estimated_rows`
  (or `null`), `estimate_provenance` (`measured`, `sampled`, `statistic` or `defaulted`: the planner ladder level behind the estimate; `null` exactly when `estimated_rows` is, ADR-0708), `actual` (or `null`), `children`, and `warnings` — the
  remedy-bearing notifications raised for that operator, matched by
  operator id, each `{code, gql_status, severity, category, title,
  description, remedy}`; `[]` when the operator raised none. `body_of` is the parent operator's id on the root of a `CALL { … }` body subtree (a `CallSubquery`, batched or plain, ADR-0681/ADR-0901) or of one branch subtree of a `Conditional` (ADR-0901), `null` on every node of the statement's own pipeline. `fused_into` is the fused parent operator's id on a display-only fused child (an index-seek MATCH's seek and hop steps), `null` on a real operator; `fused_metrics` is `{seek_ms, node_reads}` on a PROFILE seek step, else `null`. `actual` carries `rows` (`null` when the engine did not count the operator's rows — a fold with no tally, ADR-0866), `time_ms` (a float), `total_time_ms` (a
  float, the operator's own time plus every descendant's — the cumulative
  form of `time_ms`), `seek_ms`/`walk_ms` (floats, the phase times: the
  candidate resolution and the relationship traversal each spent,
  inclusive of nested phases — zero when the clause does no pattern work),
  `loops` (the input clause's rows — the operator ran once per input row;
  `null` at the root, the seed row), `frontier` (`{edge_visits, endpoints,
  levels, cells, memo_hits, memo_misses, representative_proofs,
  search_proven, search_disproven, declined_exhausted, budget_fraction}`
  — the traversal frontier's counters with the NFA rung's own facts (the
  (node, state) cells, the re-arrival rule's memo asks, the admission
  asks by verdict, and the rule's spent-work fraction over its budget
  constant), zeros when the clause walks no frontier), `frontier_decline`
  (why the frontier rung did not serve the clause (ADR-0582), as a stable name —
  `null` when it served it or never considered it; a run-time decline,
  `rearrival-budget` (ADR-0516), `table-budget` (ADR-0521), or
  `short-cap` (a capped run that ended before its cap filled), or the
  plan-time gate that kept the clause off the rung: `conjunct`,
  `nfa-shape`, `cost`, `full-enumeration`, `path-count`, `ordered-cap`,
  `path-consumer`, `mode`, `carrying-row`, `pinned-binding`,
  `nested-spine`, `all-reduce-group`, `guarded-group`,
  `multiple-patterns`),
  `db_hits`, `memory_bytes`, `expression_built_bytes`, `peak_working_set_bytes`
  (ADR-0871 — present only when nonzero: peak live logical working set retained
  by the operator above its entry baseline, distinct from `memory_bytes`), the
  read-kind mix (`hops`,
  `neighbor_walks`, `node_reads`), `batched` (whether the operator ran the
  ADR-0468 batch scan/filter/project chain over `Chunk` — `false` on every
  operator the chain declined), `zone_skips` (that chain's filter's zone
  skips — conjunct-batch evaluations the chunk's derived per-column min/max
  provably replaced with the correct empty survivor set, `0` when it
  skipped nothing), `memo` (ADR-0654 — present only on an operator whose
  expression memos were probed, absent otherwise: `{probes, hits, inserts,
  refused, bytes, disabled_count}`, the memos' counters summed, `bytes` the
  memo tables' allocation and never part of `memory_bytes`; the plan root's
  `memo` also carries `kinds`, the memo type names `node-label` and
  `datetime`, since the datetime constructor memo serves any expression and
  reports there), and `start` (`{element, backward, reason}`) when the
  operator walked a pattern; `in_tx` (`{batches, committed, rolled_back,
  peak_input_rows_bytes, peak_output_rows_bytes, peak_scratch_bytes,
  peak_wal_bytes}`) when the operator is a `CALL { … } IN TRANSACTIONS`
  whose arm ran batches (REL8-2047), absent otherwise; and the
  operator-specific counter groups, each present only when its operator
  ran on the node: `vector_scan` (`{value_scan, companion, filter_first}` —
  the vector scans by the path that served each: the binary companion of
  ADR-0424 (approximate ids, exact scores, recall set by the expansion
  factor, ADR-0801), or the exact value sweep it declines to; `filter_first`
  counts the sweeps the filter-first pre-filter served (ADR-0892, ADR-0894) —
  the exact sweep's fused arm or the companion's survivor-mask arm
  (ADR-0893) — `0` beside a nonzero `value_scan` or `companion` being the
  score-first decline; the packed
  matrix was deleted, ADR-0786), `fulltext_scan` (`{postings_read,
  docs_scored, corpus_warm, corpus_built, corpus_cold, corpus_rebuilt,
  corpus_statement_built, corpus_delta, corpus_documents, build_enumerate_ms,
  build_read_tokenize_ms, build_assemble_ms}` — the fulltext scans' work
  facts and how the corpus was served, ADR-0897, ADR-0930, ADR-0973: `corpus_built` is
  the derived sum of the three build outcomes; `corpus_cold` is
  the first build of an index in the shared cache, `corpus_rebuilt` a rebuild
  after a write, `corpus_statement_built` a build the statement ran because the
  shared cache could not serve its snapshot, `corpus_delta` an exact-term hit
  ranked from the stale cached corpus plus the documents edited since it was
  built (no build ran); `corpus_documents` and the three
  `build_*_ms` phase times cover those builds and are `0` when none ran, a
  build that ran never reports a `0` phase), `combine` (`{fused_entries, fused_bytes, sources: [{source,
  kind, index, candidates, vector_scan | fulltext_scan}]}` — on a `COMBINE`
  operator, one entry per source: `source` is the dot-joined 0-based path
  (`"1.0"` for the first source of the nested `COMBINE` that is the outer
  one's second), `kind` is `vector`, `fulltext` or `combine`, `index` is
  `null` on a nested combine, and the entry carries the scan object of its
  kind — a nested combine carries none, its inner sources do;
  `fused_bytes` is the workspace charge of the fused maps, ADR-0897),
  `expand_into` (`{probes, reversed}`) and `hash_join`
  (`{build_rows, probe_rows, semi_mask_rejected}`).
- Field names are `snake_case` and numbers are numbers; there is no nested
  `args` map and no rendered text to parse. A breaking change bumps the
  `schema` version and ships its own ADR.
