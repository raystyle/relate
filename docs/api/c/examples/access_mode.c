/*
 * Access mode (ADR-0742, ADR-0887): arm a writable connection read-only
 * for one statement. Under RELATE_ACCESS_READ the plan gate refuses a
 * statement that would write, at admission; the call returns RELATE_OK and
 * the refusal rides the result as an error result (a statement failure,
 * ADR-0502 §2) with the code Neo.ClientError.Statement.AccessMode. The
 * setter is sticky, so the caller reads the mode first and restores it.
 *
 *   cc -I surfaces/relate-ffi/include example.c -L target/debug -lrelate_ffi
 */
#include <stdio.h>
#include <string.h>
#include "relate.h"

static void take_error(const char *what, char *err) {
    fprintf(stderr, "%s failed: %s\n", what, err ? err : "(no detail)");
    relate_free_string(err);
}

int main(void) {
    relate_database db = NULL;
    relate_connection conn = NULL;
    relate_query_result result = NULL;
    char *err = NULL;

    if (relate_database_open(":memory:", &db, &err) != RELATE_OK) {
        take_error("database_open", err);
        return 1;
    }
    if (relate_connect_namespace(db, "neo4j", &conn, &err) != RELATE_OK) {
        take_error("connect_namespace", err);
        return 1;
    }

    /* Arm read-only, remembering the mode to restore. */
    int32_t previous = relate_conn_access_mode(conn);
    if (relate_conn_set_access_mode(conn, RELATE_ACCESS_READ, &err) != RELATE_OK) {
        take_error("conn_set_access_mode", err);
        return 1;
    }

    /* A write is refused before any work: an error result, no change. */
    if (relate_query_params(conn, "CREATE (:Probe {k: 1})", NULL, &result, &err) != RELATE_OK) {
        take_error("query_params", err);
        return 1;
    }
    if (!relate_result_is_error(result)) {
        fprintf(stderr, "expected the write to be refused\n");
        return 1;
    }
    printf("refused: %s\n", relate_result_error_json(result));
    relate_destroy_result(result);

    /* A read runs under the same mode. */
    if (relate_query_params(conn, "MATCH (n:Probe) RETURN count(n) AS n", NULL, &result, &err) != RELATE_OK) {
        take_error("query_params", err);
        return 1;
    }
    printf("rows=%lld\n", relate_row_count(result));
    relate_destroy_result(result);

    /* Restore the mode the connection had; the connection writes again. */
    if (relate_conn_set_access_mode(conn, previous, &err) != RELATE_OK) {
        take_error("conn_set_access_mode", err);
        return 1;
    }
    if (relate_query_params(conn, "CREATE (:Probe {k: 1})", NULL, &result, &err) != RELATE_OK) {
        take_error("query_params", err);
        return 1;
    }
    if (relate_result_is_error(result)) {
        fprintf(stderr, "write failed after restore\n");
        return 1;
    }
    relate_destroy_result(result);

    relate_disconnect(conn);
    relate_database_close(db);
    return 0;
}
