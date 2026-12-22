"use strict";

// The entry module's FFI declaration table: the connection and result
// surface's librelate_ffi symbols, resolved once against the loaded
// library (loader.js) and exported by their C names — one line per
// symbol, the declaration and the export the same line, so the two
// cannot drift apart. The other binding homes are values.js (the typed
// value walker's own table, built against the same `lib`) and
// loader.js (the version gate) — one home per symbol, no parallel
// tables. Pure declarations — the calls, their guards and their error
// channels live in index.js.

const { lib } = require("./loader");

module.exports = {
  free_string: lib.func("void relate_free_string(void *s)"),
  database_open: lib.func(
    "int relate_database_open(str uri, _Out_ void **out, _Out_ void **err)"
  ),
  database_open_read_only: lib.func(
    "int relate_database_open_read_only(str uri, _Out_ void **out, _Out_ void **err)"
  ),
  // The bundle-bytes grammars (ADR-0835): the buffer pointer crosses with
  // its byte length — the trusted-length shape, a NUL-terminated decode
  // nowhere in it — so the value is `void *`, not `str`.
  database_open_bytes: lib.func(
    "int relate_database_open_bytes(void *ptr, size_t len, _Out_ void **out, _Out_ void **err)"
  ),
  database_clone_from_bytes: lib.func(
    "int relate_database_clone_from_bytes(void *ptr, size_t len, str dest, _Out_ void **err)"
  ),
  database_close: lib.func("int relate_database_close(void *db)"),
  // Canonical entry points only (ADR-0220): relate_connect_namespace with a
  // NULL name is the one connect; relate_query_params is the one query.
  // The v1 aliases stay in no build this client loads.
  connect_namespace: lib.func(
    "int relate_connect_namespace(void *db, str name, _Out_ void **out, _Out_ void **err)"
  ),
  conn_set_namespace: lib.func(
    "int relate_conn_set_namespace(void *conn, str name, _Out_ void **err)"
  ),
  conn_set_statement_timeout: lib.func(
    "int relate_conn_set_statement_timeout(void *conn, uint64 timeout_ms, _Out_ void **err)"
  ),
  conn_set_access_mode: lib.func(
    "int relate_conn_set_access_mode(void *conn, int32 mode, _Out_ void **err)"
  ),
  conn_access_mode: lib.func("int relate_conn_access_mode(void *conn)"),
  disconnect: lib.func("int relate_disconnect(void *conn)"),
  // The cancel handle (ADR-0906): taken once per connection, then
  // relate_cancel_handle_cancel from the main thread ends the statement
  // a koffi worker thread is running. The cancel call takes no
  // connection lock and returns nothing.
  conn_cancel_handle: lib.func(
    "int relate_conn_cancel_handle(void *conn, _Out_ void **out, _Out_ void **err)"
  ),
  cancel_handle_cancel: lib.func("void relate_cancel_handle_cancel(void *h)"),
  cancel_handle_free: lib.func("void relate_cancel_handle_free(void *h)"),
  query_params: lib.func(
    "int relate_query_params(void *conn, str cypher, void *params, _Out_ void **out, _Out_ void **err)"
  ),
  // The classify entry point (ADR-0773): the statement as sent, planned
  // never run — relate_query_params's shape over relate_classify_params.
  classify_params: lib.func(
    "int relate_classify_params(void *conn, str cypher, void *params, _Out_ void **out, _Out_ void **err)"
  ),
  result_is_error: lib.func("uint8_t relate_result_is_error(void *r)"),
  // Result-owned `str` returns (koffi copies them during marshalling): the
  // error shape, the bookmark, column names, metadata.
  result_error_json: lib.func("str relate_result_error_json(void *r)"),
  result_bookmark: lib.func("str relate_result_bookmark(void *r)"),
  column_count: lib.func("int64 relate_column_count(void *r)"),
  row_count: lib.func("int64 relate_row_count(void *r)"),
  column_name: lib.func("str relate_column_name(void *r, int64 col)"),
  result_query_type: lib.func("str relate_result_query_type(void *r)"),
  result_is_write_routed: lib.func("uint8_t relate_result_is_write_routed(void *r)"),
  result_namespace: lib.func("str relate_result_namespace(void *r)"),
  result_stats: lib.func("str relate_result_stats(void *r)"),
  // The statement's query notifications (ADR-0363) as a JSON array string in
  // the engine-native shape (code, gql_status, severity, category, title,
  // description, remedy, plus operator_id on operator-scoped kinds). The array
  // is always present — `[]` on a plain run.
  result_notifications: lib.func("str relate_result_notifications(void *r)"),
  // The statement's structured plan (LABS-418, ADR-0381) as a
  // `relate.plan/v1` JSON document, or NULL when the statement carried no
  // plan (a plain run).
  result_plan_json: lib.func("str relate_result_plan_json(void *r)"),
  result_elapsed_ms: lib.func("double relate_result_elapsed_ms(void *r)"),
  // The statement's phase split (ADR-0491): three disjoint sub-windows of the
  // elapsed total above, measured always-on by the engine.
  result_parse_ms: lib.func("double relate_result_parse_ms(void *r)"),
  result_plan_ms: lib.func("double relate_result_plan_ms(void *r)"),
  result_execute_ms: lib.func("double relate_result_execute_ms(void *r)"),
  destroy_result: lib.func("void relate_destroy_result(void *r)"),
  checkpoint: lib.func("int relate_checkpoint(void *db, _Out_ void **err)"),
  conn_begin: lib.func("int relate_conn_begin(void *conn, _Out_ void **err)"),
  // Commit rides the status convention (ADR-0510): the status first, the
  // caller-owned bookmark (ADR-0502 §7) through a bookmark_out out-array —
  // decode then free, never a `str` return, which koffi would copy while the
  // native string leaks — and the error shape through the trailing error
  // out-param, the same two-out-array shape as connect_namespace.
  conn_commit: lib.func(
    "int relate_conn_commit(void *conn, _Out_ void **bm, _Out_ void **err)"
  ),
  conn_rollback: lib.func("int relate_conn_rollback(void *conn, _Out_ void **err)"),
  value_at: lib.func("void *relate_value_at(void *r, int64 row, int64 col)"),
};
