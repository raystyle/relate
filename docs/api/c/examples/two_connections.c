/*
 * One transaction per connection: concurrent work uses another connection
 * on the same database. While connection `writer` holds an open
 * transaction, connection `reader` reads only committed data and runs its
 * own autocommit statements and its own transaction. A second `begin` on
 * `writer` is refused, and a failed statement leaves `writer` refusing
 * every statement until `relate_conn_rollback`.
 *
 * Every helper returns 0 on success and 1 after reporting a failure.
 *
 *   cc -I surfaces/relate-ffi/include example.c -L target/debug -lrelate_ffi
 */
#include <stdio.h>
#include <string.h>
#include "relate.h"

static const char *TOTAL = "MATCH (p:P) RETURN count(p) AS c";

static void take_error(const char *what, char *err) {
    fprintf(stderr, "%s failed: %s\n", what, err ? err : "(no detail)");
    relate_free_string(err);
}

/* Submit `cypher`. Returns the result, which may be an error result (a
 * statement failure rides the result), or NULL after reporting a
 * connection-level failure. The caller destroys the result. */
static relate_query_result submit(relate_connection conn, const char *cypher) {
    relate_query_result result = NULL;
    char *err = NULL;
    if (relate_query_params(conn, cypher, NULL, &result, &err) != RELATE_OK) {
        take_error(cypher, err);
        return NULL;
    }
    return result;
}

static int run(relate_connection conn, const char *cypher) {
    relate_query_result result = submit(conn, cypher);
    if (result == NULL) return 1;
    int failed = relate_result_is_error(result);
    if (failed) fprintf(stderr, "%s failed: %s\n", cypher, relate_result_error_json(result));
    relate_destroy_result(result);
    return failed;
}

/* `cypher` must fail as a statement, with an error mentioning `needle`. */
static int refused(relate_connection conn, const char *cypher, const char *needle) {
    relate_query_result result = submit(conn, cypher);
    if (result == NULL) return 1;
    int as_expected = relate_result_is_error(result)
        && strstr(relate_result_error_json(result), needle) != NULL;
    relate_destroy_result(result);
    if (!as_expected) fprintf(stderr, "%s should be refused with \"%s\"\n", cypher, needle);
    return !as_expected;
}

/* The connection must count exactly `want` :P nodes. */
static int expect_count(relate_connection conn, int64_t want, const char *msg) {
    relate_query_result result = submit(conn, TOTAL);
    if (result == NULL) return 1;
    int64_t got = -1;
    int ok = !relate_result_is_error(result)
        && relate_value_int(relate_value_at(result, 0, 0), &got) == RELATE_OK
        && got == want;
    relate_destroy_result(result);
    if (!ok) fprintf(stderr, "%s (wanted %lld, got %lld)\n", msg, (long long)want, (long long)got);
    return !ok;
}

static int begin(relate_connection conn) {
    char *err = NULL;
    if (relate_conn_begin(conn, &err) == RELATE_OK) return 0;
    take_error("begin", err);
    return 1;
}

/* A second `begin` must be refused: one transaction slot per connection. */
static int begin_refused(relate_connection conn) {
    char *err = NULL;
    if (relate_conn_begin(conn, &err) == RELATE_OK) {
        fprintf(stderr, "a second begin on one connection must be refused\n");
        return 1;
    }
    int as_expected = err != NULL && strstr(err, "already in a transaction") != NULL;
    if (!as_expected) fprintf(stderr, "unexpected refusal: %s\n", err ? err : "(none)");
    relate_free_string(err);
    return !as_expected;
}

static int commit(relate_connection conn) {
    char *err = NULL, *bookmark = NULL;
    if (relate_conn_commit(conn, &bookmark, &err) != RELATE_OK) {
        take_error("commit", err);
        return 1;
    }
    relate_free_string(bookmark);
    return 0;
}

static int rollback(relate_connection conn) {
    char *err = NULL;
    if (relate_conn_rollback(conn, &err) == RELATE_OK) return 0;
    take_error("rollback", err);
    return 1;
}

int main(void) {
    relate_database db = NULL;
    relate_connection writer = NULL, reader = NULL;
    char *err = NULL;

    if (relate_database_open(":memory:", &db, &err) != RELATE_OK) {
        take_error("database_open", err);
        return 1;
    }
    if (relate_connect_namespace(db, NULL, &writer, &err) != RELATE_OK) {
        take_error("connect writer", err);
        return 1;
    }
    if (relate_connect_namespace(db, NULL, &reader, &err) != RELATE_OK) {
        take_error("connect reader", err);
        return 1;
    }

    if (run(writer, "CREATE (:P {n: 1})")) return 1;

    /* The writer's transaction: its plain statements join it. */
    if (begin(writer)) return 1;
    if (run(writer, "CREATE (:P {n: 2})")) return 1;
    if (expect_count(writer, 2, "the transaction reads its own write")) return 1;
    if (begin_refused(writer)) return 1;

    /* The reader sees only committed data, and works independently. */
    if (expect_count(reader, 1, "the reader sees only the committed node")) return 1;
    if (run(reader, "CREATE (:P {n: 3})")) return 1; /* its own autocommit */
    if (begin(reader)) return 1;
    if (run(reader, "CREATE (:P {n: 4})")) return 1;
    if (commit(reader)) return 1;
    if (commit(writer)) return 1;
    if (expect_count(reader, 4, "all four nodes are committed")) return 1;

    /* A failed statement fails the transaction: the connection refuses
     * every later statement, a plain one included, until rollback. */
    if (begin(writer)) return 1;
    if (refused(writer, "RETURN nosuchvar", "nosuchvar")) return 1;
    if (refused(writer, "RETURN 1 AS one", "rollback required")) return 1;
    if (run(reader, "RETURN 1 AS one")) return 1; /* another connection is unaffected */
    if (rollback(writer)) return 1;
    if (run(writer, "RETURN 1 AS one")) return 1;

    printf("committed nodes: 4\n");
    relate_disconnect(writer);
    relate_disconnect(reader);
    relate_database_close(db);
    return 0;
}
