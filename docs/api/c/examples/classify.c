/*
 * Statement classification without execution (ADR-0773):
 * relate_classify_params plans the statement AS SENT — parameters bound,
 * nothing executed — and answers the EXPLAIN run's result shape: the
 * plan-derived query type, the structured plan and the plan-time
 * notifications, no columns or rows. A caller-typed PROFILE classifies as
 * the statement it wraps and never runs; a syntax error echoes the
 * caller's own statement, caret at the caller's own column.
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

/* One canonical statement-failure report (params.c's result_failed). */
static int result_failed(relate_query_result r) {
    if (!relate_result_is_error(r)) return 0;
    fprintf(stderr, "statement failed: %s\n", relate_result_error_json(r));
    return 1;
}

/* The positive assertion: 1 when the invariant holds, 0 (reported) else. */
static int holds(int ok, const char *what) {
    if (!ok) fprintf(stderr, "invariant violated: %s\n", what);
    return ok;
}

/* The ABI's two statement entry points share their exact signature; the
 * one table pairs each with its error-channel label, so the entry that
 * ran and the name reported cannot drift. */
typedef relate_status (*statement_entry)(
    relate_connection, const char *, const relate_params, relate_query_result *, char **);
struct statement_op {
    statement_entry entry;
    const char *name;
};
static const struct statement_op QUERY_OP = { relate_query_params, "query_params" };
static const struct statement_op CLASSIFY_OP = { relate_classify_params, "classify_params" };

/* The one statement crossing (query and classify): the call and its
 * transport-level report. NULL on a RELATE_ERROR (reported); the caller
 * owns the returned result and checks its error channel (result_failed)
 * before reading cells. */
static relate_query_result run_statement(
    const struct statement_op *op, relate_connection conn, const char *cypher, relate_params params) {
    relate_query_result result = NULL;
    char *err = NULL;
    if (op->entry(conn, cypher, params, &result, &err) != RELATE_OK) {
        take_error(op->name, err);
        return NULL;
    }
    return result;
}

/* A PROFILE-wrapped write classifies "w", carries its plan and no rows,
 * and leaves the graph untouched. */
static int classify_write(relate_connection conn) {
    relate_query_result result =
        run_statement(&CLASSIFY_OP, conn, "PROFILE CREATE (n:Person)", NULL);
    if (result == NULL) return 0;
    const char *type = relate_result_query_type(result);
    int ok = !result_failed(result)
        && holds(type != NULL && strcmp(type, "w") == 0, "PROFILE write classifies w")
        && holds(relate_result_is_write_routed(result) == 1, "PROFILE write is write-routed")
        && holds(relate_result_plan_json(result) != NULL, "the plan rides the result")
        && holds(relate_row_count(result) == 0, "classification returns no rows");
    relate_destroy_result(result);
    if (!ok) return 0;

    /* Nothing executed: the graph is still empty. */
    result = run_statement(&QUERY_OP, conn, "MATCH (n:Person) RETURN count(n) AS c", NULL);
    if (result == NULL) return 0;
    long long count = -1;
    /* The probe's own verdict — no flag is handed off mid-function. */
    int empty = !result_failed(result)
        && holds(relate_value_int(relate_value_at(result, 0, 0), &count) == RELATE_OK
                     && count == 0,
                 "classification executed nothing");
    relate_destroy_result(result);
    return empty;
}

/* A syntax error rides the result (RELATE_OK, error result) and echoes
 * the caller's own statement — no injected EXPLAIN prefix. */
static int syntax_echo(relate_connection conn) {
    relate_query_result result =
        run_statement(&CLASSIFY_OP, conn, "MATCH (n RETURN n", NULL);
    if (result == NULL) return 0;
    const char *json = relate_result_error_json(result);
    int ok = holds(relate_result_is_error(result) == 1, "the syntax error rides the result")
        && holds(json != NULL, "the error result carries an error document")
        && holds(strstr(json, "MATCH (n RETURN n") != NULL,
                 "the echo is the caller's own statement")
        && holds(strstr(json, "EXPLAIN") == NULL, "no injected prefix");
    relate_destroy_result(result);
    return ok;
}

/* Parameters bind like relate_query_params's, so the plan is exactly the
 * run's. */
static int parameters_bind(relate_connection conn) {
    char *err = NULL;
    relate_params params = relate_params_new();
    if (relate_params_put_string(params, "name", "Ada", 3, &err) != RELATE_OK) {
        take_error("params_put_string", err);
        relate_params_free(params);
        return 0;
    }
    relate_query_result result = run_statement(&CLASSIFY_OP, conn, "MATCH (n:Person {name: $name}) RETURN n", params);
    relate_params_free(params);
    if (result == NULL) return 0;
    const char *type = relate_result_query_type(result);
    int ok = !result_failed(result)
        && holds(type != NULL && strcmp(type, "r") == 0, "parameters bind");
    relate_destroy_result(result);
    return ok;
}

int main(void) {
    relate_database db = NULL;
    relate_connection conn = NULL;
    char *err = NULL;

    if (relate_database_open(":memory:", &db, &err) != RELATE_OK) {
        take_error("database_open", err);
        return 1;
    }
    if (relate_connect_namespace(db, NULL, &conn, &err) != RELATE_OK) {
        take_error("connect_namespace", err);
        return 1;
    }
    int ok = classify_write(conn) && syntax_echo(conn) && parameters_bind(conn);
    relate_disconnect(conn);
    relate_database_close(db);
    if (!ok) return 1;
    printf("classify ok\n");
    return 0;
}
