/*
 * The bundle-bytes grammars (ADR-0835): open a store from the bytes of a
 * .rl bundle with no host file on the source side, then clone those bytes
 * into a durable store. The bundle here is written through its path and
 * read back — the same bytes a download or an attachment would carry.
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

/* A whole file into one malloc'd buffer — the "downloaded" bundle. */
static uint8_t *read_file(const char *path, size_t *len) {
    FILE *f = fopen(path, "rb");
    long n;
    uint8_t *buf;
    if (f == NULL) {
        return NULL;
    }
    if (fseek(f, 0, SEEK_END) != 0 || (n = ftell(f)) < 0) {
        fclose(f);
        return NULL;
    }
    rewind(f);
    buf = malloc(n > 0 ? (size_t)n : 1);
    if (buf == NULL || fread(buf, 1, (size_t)n, f) != (size_t)n) {
        free(buf);
        fclose(f);
        return NULL;
    }
    fclose(f);
    *len = (size_t)n;
    return buf;
}

/* Open and connect; on failure main's single out: tail owns whatever is
 * left (both FFI out-params are pre-nulled on failure, so only the db
 * may still be live). */
static int open_and_connect(const char *uri, relate_database *db, relate_connection *conn) {
    char *err = NULL;
    if (relate_database_open(uri, db, &err) != RELATE_OK) {
        take_error("database_open", err); /* *db is NULL */
        return 1;
    }
    if (relate_connect_namespace(*db, NULL, conn, &err) != RELATE_OK) {
        take_error("connect_namespace", err); /* *conn is NULL, *db is the tail's */
        return 1;
    }
    return 0;
}

/* One INT cell of the Seed count, or -1 when the statement fails. */
static int64_t count_seed(relate_connection conn) {
    relate_query_result r = NULL;
    char *err = NULL;
    int64_t n = -1;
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

int main(void) {
    const char *bundle_path = "bundle_bytes_doc.rl";
    const char *clone_path = "bundle_bytes_doc_clone.rl";
    relate_database db = NULL;
    relate_connection conn = NULL;
    relate_query_result refused = NULL;
    char *err = NULL;
    uint8_t *bytes = NULL;
    size_t len = 0;

    if (relate_abi_version() != 2) {
        fprintf(stderr, "unsupported ABI %d\n", relate_abi_version());
        goto out;
    }

    /* Make a bundle: one write through a .rl path, then close it. */
    if (open_and_connect(bundle_path, &db, &conn) != 0) {
        goto out;
    }
    if (write_one(conn, "CREATE (:Seed {name: 'ada'})") != 0) {
        goto out;
    }
    relate_disconnect(conn);
    conn = NULL;
    relate_database_close(db);
    db = NULL;

    /* The bytes — what a download or an attachment would carry. */
    bytes = read_file(bundle_path, &len);
    if (bytes == NULL) {
        fprintf(stderr, "reading %s failed\n", bundle_path);
        goto out;
    }

    /* The ephemeral grammar: a read-only view with no host file. */
    if (relate_database_open_bytes(bytes, len, &db, &err) != RELATE_OK) {
        take_error("database_open_bytes", err);
        goto out;
    }
    if (relate_connect_namespace(db, NULL, &conn, &err) != RELATE_OK) {
        take_error("connect_namespace", err);
        goto out;
    }
    if (count_seed(conn) != 1) {
        fprintf(stderr, "expected 1 Seed from the bytes\n");
        goto out;
    }
    /* A write is a statement failure: the read-only refusal rides the
     * result, exactly like relate_database_open_read_only. */
    if (relate_query_params(conn, "CREATE (:Nope)", NULL, &refused, &err) != RELATE_OK) {
        take_error("query_params", err);
        goto out;
    }
    if (!relate_result_is_error(refused)) {
        fprintf(stderr, "expected the bytes open to refuse the write\n");
        goto out;
    }
    relate_destroy_result(refused);
    refused = NULL;
    relate_disconnect(conn);
    conn = NULL;
    relate_database_close(db);
    db = NULL;

    /* The durable-target grammar: the same bytes, a new writable store. */
    if (relate_database_clone_from_bytes(bytes, len, clone_path, &err) != RELATE_OK) {
        take_error("database_clone_from_bytes", err);
        goto out;
    }
    free(bytes);
    bytes = NULL;

    /* The clone carries the source rows and is writable. */
    if (open_and_connect(clone_path, &db, &conn) != 0) {
        goto out;
    }
    if (count_seed(conn) != 1 || write_one(conn, "CREATE (:Grown)") != 0) {
        fprintf(stderr, "expected the clone to carry the Seed and take a write\n");
        goto out;
    }
    relate_disconnect(conn);
    relate_database_close(db);

    remove(clone_path);
    remove(bundle_path);
    printf("bundle bytes: read 1 Seed, cloned a writable store\n");
    return 0;

out:
    /* One cleanup tail for every failure exit: each free is NULL-safe
     * and remove() on a missing file is harmless. */
    relate_destroy_result(refused);
    relate_disconnect(conn);
    relate_database_close(db);
    free(bytes);
    remove(clone_path);
    remove(bundle_path);
    return 1;
}
