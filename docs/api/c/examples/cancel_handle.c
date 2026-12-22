/*
 * Cancel handle (ADR-0906): end the statement running on a connection from
 * another thread. The handle is taken once, outside any statement, and
 * relate_cancel_handle_cancel is safe from any thread: it takes no
 * connection lock, so it is not stuck behind the statement it stops. The
 * statement's call returns RELATE_OK with an error result (a statement
 * failure, ADR-0502 §2) carrying the ordinary cancellation, and the
 * connection stays usable. A cancel with no statement running is dropped.
 *
 *   cc -I surfaces/relate-ffi/include example.c -L target/debug -lrelate_ffi
 */
#include <stdio.h>
#include <string.h>
#include "relate.h"

#ifdef _WIN32
#include <windows.h>
typedef HANDLE canceller_t;
static DWORD WINAPI cancel_after_a_moment(LPVOID arg) {
    Sleep(100);
    relate_cancel_handle_cancel((relate_cancel_handle)arg);
    return 0;
}
static int start_canceller(canceller_t *t, relate_cancel_handle h) {
    *t = CreateThread(NULL, 0, cancel_after_a_moment, h, 0, NULL);
    return *t == NULL;
}
static void join_canceller(canceller_t t) {
    WaitForSingleObject(t, INFINITE);
    CloseHandle(t);
}
#else
#include <pthread.h>
#include <unistd.h>
typedef pthread_t canceller_t;
static void *cancel_after_a_moment(void *arg) {
    usleep(100 * 1000);
    relate_cancel_handle_cancel((relate_cancel_handle)arg);
    return NULL;
}
static int start_canceller(canceller_t *t, relate_cancel_handle h) {
    return pthread_create(t, NULL, cancel_after_a_moment, h);
}
static void join_canceller(canceller_t t) {
    pthread_join(t, NULL);
}
#endif

static void take_error(const char *what, char *err) {
    fprintf(stderr, "%s failed: %s\n", what, err ? err : "(no detail)");
    relate_free_string(err);
}

int main(void) {
    relate_database db = NULL;
    relate_connection conn = NULL;
    relate_cancel_handle cancel = NULL;
    relate_query_result result = NULL;
    canceller_t canceller;
    char *err = NULL;

    if (relate_database_open(":memory:", &db, &err) != RELATE_OK) {
        take_error("database_open", err);
        return 1;
    }
    if (relate_connect_namespace(db, "neo4j", &conn, &err) != RELATE_OK) {
        take_error("connect_namespace", err);
        return 1;
    }
    if (relate_conn_cancel_handle(conn, &cancel, &err) != RELATE_OK) {
        take_error("conn_cancel_handle", err);
        return 1;
    }

    /* Between statements a cancel does nothing: it is not remembered. */
    relate_cancel_handle_cancel(cancel);

    /* Another thread cancels the statement while it runs. */
    if (start_canceller(&canceller, cancel) != 0) {
        fprintf(stderr, "could not start the canceller thread\n");
        return 1;
    }
    if (relate_query_params(conn,
                            "UNWIND range(1, 2000000000) AS x RETURN count(x) AS n",
                            NULL, &result, &err) != RELATE_OK) {
        take_error("query_params", err);
        return 1;
    }
    join_canceller(canceller);
    if (!relate_result_is_error(result)) {
        fprintf(stderr, "expected the long statement to be cancelled\n");
        return 1;
    }
    printf("cancelled: %s\n", relate_result_error_json(result));
    relate_destroy_result(result);

    /* The connection is still usable. */
    if (relate_query_params(conn, "RETURN 1 AS n", NULL, &result, &err) != RELATE_OK) {
        take_error("query_params", err);
        return 1;
    }
    printf("rows=%lld\n", relate_row_count(result));
    relate_destroy_result(result);

    /* The handle may outlive the connection; cancelling it then does nothing. */
    relate_disconnect(conn);
    relate_cancel_handle_cancel(cancel);
    relate_cancel_handle_free(cancel);
    relate_database_close(db);
    return 0;
}
