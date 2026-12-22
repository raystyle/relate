/*
 * Create mode (ADR-0890): whether an open may create the store. The
 * default adopt-or-create stays relate_database_open; this entry point
 * spells the two refusal-bearing modes. MustNotExist creates only — of
 * two opens one wins and the loser sees kind "StoreAlreadyExists".
 * MustExist never creates — a deleted store fails with kind
 * "StoreNotFound" instead of being recreated empty. An unknown enum
 * value is a refused call.
 *
 *   cc -I surfaces/relate-ffi/include example.c -L target/debug -lrelate_ffi
 */
#include <stdio.h>
#include <stdlib.h>
#include "relate.h"

/* A caller-owned out-param error: print it and free it. */
static void take_error(const char *what, char *err) {
    fprintf(stderr, "%s failed: %s\n", what, err ? err : "(no detail)");
    relate_free_string(err);
}

/* Open with a create mode and connect; 0 on success, 1 on failure (the
 * out-params are pre-nulled by the ABI, so nothing is left live). */
static int open_with_create(const char *uri, relate_create_mode mode,
                            relate_database *db, relate_connection *conn) {
    char *err = NULL;
    if (relate_database_open_with_create(uri, mode, db, &err) != RELATE_OK) {
        take_error("open_with_create", err);
        return 1;
    }
    if (relate_connect_namespace(*db, NULL, conn, &err) != RELATE_OK) {
        take_error("connect_namespace", err);
        relate_database_close(*db);
        *db = NULL;
        return 1;
    }
    return 0;
}

/* Run one write; 0 on a good result, nonzero otherwise. */
static int write_one(relate_connection conn, const char *cypher) {
    relate_query_result r = NULL;
    char *err = NULL;
    if (relate_query_params(conn, cypher, NULL, &r, &err) != RELATE_OK) {
        take_error("query_params", err);
        return 1;
    }
    if (relate_result_is_error(r)) {
        fprintf(stderr, "statement failed: %s\n", relate_result_error_json(r));
        relate_destroy_result(r);
        return 1;
    }
    relate_destroy_result(r);
    return 0;
}

/* One INT cell of the Seed count, or -1 when the statement fails. */
static long long count_seed(relate_connection conn) {
    relate_query_result r = NULL;
    char *err = NULL;
    long long n = -1;
    if (relate_query_params(conn, "MATCH (n:Seed) RETURN count(n) AS n",
                            NULL, &r, &err) != RELATE_OK) {
        take_error("query_params", err);
        return -1;
    }
    if (relate_result_is_error(r)) {
        fprintf(stderr, "statement failed: %s\n", relate_result_error_json(r));
    } else {
        relate_value v = relate_value_at(r, 0, 0);
        if (v == NULL || relate_value_kind(v) != RELATE_V_INT ||
                relate_value_int(v, &n) != RELATE_OK) {
            n = -1;
        }
    }
    relate_destroy_result(r);
    return n;
}

/* Expect the open to be refused: print the error channel's shape. */
static int expect_refusal(const char *uri, relate_create_mode mode, const char *what) {
    relate_database db = NULL;
    char *err = NULL;
    if (relate_database_open_with_create(uri, mode, &db, &err) != RELATE_ERROR) {
        fprintf(stderr, "expected %s to be refused\n", what);
        if (db != NULL) {
            relate_database_close(db);
        }
        return 1;
    }
    printf("%s refused: %s\n", what, err ? err : "(no detail)");
    relate_free_string(err);
    return 0;
}

int main(void) {
    const char *path = "create_mode_doc.rl";
    relate_database db = NULL;
    relate_connection conn = NULL;
    int failures = 0;

    /* Create only: the first MustNotExist open wins. */
    if (open_with_create(path, RELATE_CREATE_MUST_NOT_EXIST, &db, &conn) != 0 ||
            write_one(conn, "CREATE (:Seed)") != 0) {
        failures++;
        goto out;
    }
    relate_disconnect(conn);
    conn = NULL;
    relate_database_close(db);
    db = NULL;

    /* A second MustNotExist open loses: the store is already there. */
    failures += expect_refusal(path, RELATE_CREATE_MUST_NOT_EXIST,
                               "second must_not_exist open");

    /* MustExist adopts the store the winner created. */
    if (open_with_create(path, RELATE_CREATE_MUST_EXIST, &db, &conn) != 0) {
        failures++;
        goto out;
    }
    if (count_seed(conn) != 1) {
        fprintf(stderr, "the adopted store lost its row\n");
        failures++;
    }
    relate_disconnect(conn);
    conn = NULL;
    relate_database_close(db);
    db = NULL;

    /* A deleted store is not silently recreated: MustExist refuses. */
    if (remove(path) != 0) {
        fprintf(stderr, "removing %s failed\n", path);
        failures++;
        goto out;
    }
    failures += expect_refusal(path, RELATE_CREATE_MUST_EXIST, "deleted store");

    /* An unknown enum value is a refused call, never a default. */
    failures += expect_refusal(path, (relate_create_mode)7, "unknown enum value");

out:
    if (conn != NULL) {
        relate_disconnect(conn);
    }
    if (db != NULL) {
        relate_database_close(db);
    }
    remove(path);
    return failures == 0 ? 0 : 1;
}
