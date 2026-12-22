# C ABI: librelate_ffi (v2)

## Install

```bash
git clone https://github.com/relatedb/relate && cargo build -p relate-ffi
```

Produces `target/{debug,release}/librelate_ffi.{a,dylib,so}` (Windows:
`relate_ffi.dll`) plus the hand-maintained header
`surfaces/relate-ffi/include/relate.h` — the contract's source of
truth. Link with `-I surfaces/relate-ffi/include … -L target/release
-lrelate_ffi`, and put the library directory on `DYLD_LIBRARY_PATH` /
`LD_LIBRARY_PATH` (or set `RELATE_LIB` for the language clients). No
published package: C embedders and every language client (JS/Java/Go/Swift
over JNA/koffi/cgo/XCFramework) build from a checkout.

The ABI is **version 2** (ADR-0502, the typed ABI): check
`relate_abi_version() == 2` at startup and fail loudly otherwise.

## Minimal usage

```c
#include "relate.h"

relate_database db = NULL;
relate_connection conn = NULL;
relate_query_result r = NULL;
char *err = NULL;                                  /* out-param errors start NULL */

relate_database_open(":memory:", &db, &err);   /* or "./mydata" / "./task.rl" */
relate_connect_namespace(db, NULL, &conn, &err);   /* NULL name = neo4j */

relate_params p = relate_params_new();
relate_params_put_int(p, "min", 18, &err);
if (relate_query_params(conn, "MATCH (n:Person) WHERE n.age >= $min RETURN n.name AS name",
                            p, &r, &err) == RELATE_OK
        && !relate_result_is_error(r)) {
    size_t len = 0;
    const char *name = relate_value_string(relate_value_at(r, 0, 0), &len);
    /* … use name/len … */
    relate_destroy_result(r);
}
relate_params_free(p);
relate_disconnect(conn);
relate_database_close(db);
```

Read cells through the typed value walker (`relate_value_at` +
`relate_value_kind` + per-kind accessors); bind parameters through the
`relate_params_*` builder. Bookmarks: `relate_result_bookmark` after
an auto-commit write, `relate_conn_commit`'s `bookmark_out` for an
explicit transaction — `"relate:<n>"`, the engine's commit sequence.
Result metadata: `relate_result_query_type` (`"r"`, `"w"`, `"rw"`, `"s"`),
`relate_result_is_write_routed` (`uint8_t`, ADR-0937: `1` for writes, schema, dead writes, and read-only `LOAD CSV`),
`relate_result_plan_cache` (`"hit-template"`, `"hit-raw-fastpath"`,
`"replan"`, `"miss"`, `"bypassed"`), `relate_result_namespace`,
`relate_result_stats`, `relate_result_notifications`, `relate_result_plan_json`,
`relate_result_elapsed_ms`, and phase timings (`relate_result_parse_ms` /
`_plan_ms` / `_execute_ms`).

## Gotchas

- **A folder store that names its codec opens with no codec argument** —
  the first path open registers the installed `kind: codec` extensions
  as the process's codec provider, so a store whose `relate.yaml` declares
  `folder.codec` (or whose sidecar records a codec) resolves it. An
  uninstalled codec (`folder codec 'F' is not available`) or one outside
  the store's pin (`… does not match the store's pin`) fails the open with
  `kind` `"StorageError"`.
- **A failing statement still returns `RELATE_OK`** — the failure rides
  the result (`relate_result_is_error` / `relate_result_error_json`).
  Always test `is_error` before reading cells; checking only the status
  treats `RETURN 1/0` as a successful empty result.
- **One error shape, two channels** — statement failures are result-owned
  (never freed); every other failure fills the call's trailing
  `char **error_json` out-param (caller-owned, free with
  `relate_free_string`). The JSON carries `code`, `gql_status`, `stage`,
  `retryable`, `kind` (the machine binding kind, ADR-0745: branch on
  `"StorageError"` / `"SyntaxError"` / `"WriteConflict"`) and `message`
  (the engine's own text for every engine error but the engine-internal
  variant, ADR-0745; the fixed `internal error` for engine-internal
  failures and caught panics), plus the integers `line`, `column` and
  `offset` after it when the engine rejected the statement at a source
  position (absent otherwise; ignore keys you do not know). Parse it once, branch on
  `kind`, and map `retryable` to your
  transient class; never sniff message text. No thread-local slot, so the
  channel is async-safe.
- **`relate_conn_commit` reports through its status** —
  `RELATE_OK` + non-NULL `*bookmark_out` = committed (caller-owned,
  free with `relate_free_string`); `RELATE_OK` + NULL = committed
  nothing; `RELATE_ERROR` = failed (`*error_json` carries the shape).
  The `bookmark_out` out-param must not be NULL — a NULL is a refused
  call that does **not** commit. Initialize every out-param to NULL
  before the call.
- **Return type = ownership** — `const char *` is result-owned (valid until
  `relate_destroy_result`, never freed); mutable `char *` is
  caller-owned. `relate_value` handles have no per-value free: the
  result owns them all. Copy anything you keep before destroying.
- **Read string lengths** — `relate_value_string(v, &len)` /
  `_map_key` return NUL-terminated UTF-8 *and* a byte length; a Cypher
  string can contain an interior NUL, which `strlen` truncates.
- **Cypher `null` is a `RELATE_V_NULL` handle, not a NULL pointer** — a
  NULL handle means "no such value" (out of range, absent map key). Keep
  the two apart.
- **Out-of-kind access is a defined refusal** (NULL / -1 /
  `RELATE_ERROR`, out-params untouched) — never undefined behaviour,
  never poisoning. A params-putter refusal likewise leaves the builder
  usable.
- **One transaction per connection** — `relate_conn_begin` on a connection that has one is `already in a transaction`, and plain `relate_query_params` calls on it run inside it (no autocommit beside it). A failed statement fails the
  transaction (every later statement and commit is refused with
  `transaction failed; rollback required` until rollback). Concurrent work, or
  a read that must not join the transaction, goes on another `relate_connection` from the same `relate_database`: it reads only
  committed data and runs its own transactions.
- **One connection, one thread at a time** — a `relate_database` may be
  shared across threads; a `relate_connection` (and a params builder)
  must not. A caught panic poisons the handle: close it and open a new one.
- **Namespaces are `neo4j` and `system`** — any other name fails the
  connect "Graph not found: <name>"; `SHOW DATABASES` lists those two
  rows. The stored ontology is read through the `db.ontology.*`
  procedures on `neo4j` (the `ontology` preview opt-in, ADR-0719's
  sources: `RELATE_PREVIEW`, the embedder's `OpenOptions.preview`, or
  the store's `relate.yaml`).

Full contract: `docs/api/c/spec.md` (symbol table, ownership, walker, params
builder, bookmarks, threading, panic safety).
- **Byte arrays (ADR-0915):** kind `RELATE_V_BYTES`; read with `relate_value_bytes(v, &data, &len)` (result-owned, non-NULL even when empty), bind with `relate_params_put_bytes(p, name, ptr, len, &err)`. Before ADR-0915 a byte array crossed as a LIST of INT.
- **Classification without execution (ADR-0773):** `relate_classify_params(conn, cypher, params, &r, &err)` plans the statement **as sent** — params bound like `relate_query_params`, nothing executed, a caller-typed `PROFILE` included — and answers the EXPLAIN run's result shape: `relate_result_query_type` / `_plan_json` / `_notifications` populated, no columns or rows. A syntax error rides the result echoing the caller's own statement (caret at the caller's column), byte-identical to the plain run's report. Same error channels as `relate_query_params`.
- **Cancel handle (ADR-0906):** `relate_conn_cancel_handle(conn, &h, &err)` once, outside any statement; `relate_cancel_handle_cancel(h)` from another thread ends the running statement (an *error result*, message `query cancelled`), takes no connection lock, and does nothing between statements or after `relate_disconnect`. Free with `relate_cancel_handle_free` (NULL is a no-op; never twice).
- **Statement timeout (ADR-0692):** `relate_conn_set_statement_timeout(conn, ms, &err)` bounds each statement on that connection (`0` clears; the embedded default is none). A statement past it is an *error result* (`relate_result_is_error`, code `…TransactionTimedOutClientConfiguration`), not a failed call; the connection stays usable. The budget covers parsing and planning as well as execution (ADR-0979).
- **Read-only means a frozen snapshot** — the handle does not see later commits from a writer, and this client has no live (follow) mode (only the Rust engine and the CLI have). Reopen for a fresh view, or query `relate serve --read-only=live`, which tails the writer's WAL.
- **Access mode (ADR-0887):** `relate_conn_set_access_mode(conn, RELATE_ACCESS_READ, &err)` makes the connection refuse every writing statement at admission (an *error result*, code `Neo.ClientError.Statement.AccessMode`, `42N02`); `RELATE_ACCESS_WRITE` restores. Sticky: read the mode with `relate_conn_access_mode(conn)` first and restore it. Does not lift a read-only open (`42N18`). Untrusted-query recipe: read mode + statement timeout + a row bound you apply.
- **Bundle bytes open and clone (ADR-0835):** `relate_database_open_bytes(ptr, len, &db, &err)` opens the store a `.rl` bundle's bytes carry as a read-only view — no host file, no lock, no filesystem touch; a write is a statement failure on the result and `relate_checkpoint` a status failure, both the engine's read-only refusal (`gql_status` `42N18`, see `relate_database_open_read_only`). `relate_database_clone_from_bytes(ptr, len, dest, &err)` publishes the same bytes into a new writable store at `dest` (suffix-inferred format, exclusive create, failure cleanup; a refused source never creates the destination). `ptr`/`len` follow the trusted-length contract (the buffer must hold `len` bytes); a NULL `ptr` with `len` 0 is the empty buffer, NULL with bytes to read refuses. Compiled example: `docs/api/c/examples/bundle_bytes.c`.
- **Create mode (ADR-0890)** — `relate_database_open_with_create(uri, RELATE_CREATE_MUST_EXIST, &db, &err)` never creates (a missing store fails with `kind "StoreNotFound"`; a zero-length `.rl` file with the invalid-store-file refusal), and `RELATE_CREATE_MUST_NOT_EXIST` creates only (an existing store fails with `kind "StoreAlreadyExists"`; of concurrent opens exactly one wins). `relate_database_open` stays the `RELATE_CREATE_IF_MISSING` spelling; an unknown enum value is a refused call. Compiled example: `docs/api/c/examples/create_mode.c`.
