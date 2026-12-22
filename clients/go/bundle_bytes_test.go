package relate_test

import (
	"errors"
	"os"
	"path/filepath"
	"testing"

	"github.com/relatedb/relate/clients/go"
)

// seedBundleBytes writes one :Seed node through a .rl path and returns
// the file's bytes: closing never checkpoints, so the commit stays in
// the bundle's WAL and an open from these bytes answers the node only by
// replaying the tail, exactly as a .rl path open does. The bytes are
// what a download or an attachment would carry.
func seedBundleBytes(t *testing.T) []byte {
	t.Helper()
	bundle := filepath.Join(t.TempDir(), "seeded.rl")
	db, err := relate.Open(bundle)
	if err != nil {
		t.Fatal(err)
	}
	conn, err := db.Connect()
	if err != nil {
		t.Fatal(err)
	}
	if _, err := conn.Query("CREATE (:Seed {name: 'ada'})"); err != nil {
		t.Fatal(err)
	}
	conn.Close()
	db.Close()
	bytes, err := os.ReadFile(bundle)
	if err != nil {
		t.Fatal(err)
	}
	return bytes
}

// requireEngineErr pins a refusal's typing: err is a *relate.Error from
// the error channel whose message mentions token — the shape every
// bundle-bytes refusal check below builds on, so the typed-error
// contract and the diagnostic wording cannot drift between them.
func requireEngineErr(t *testing.T, what string, err error, token string) {
	t.Helper()
	var e *relate.Error
	if !errors.As(err, &e) {
		t.Fatalf("%s: got %v, want an *relate.Error", what, err)
	}
	requireErrToken(t, what, err, token)
}

// The ephemeral grammar (ADR-0835): OpenBytes answers the bundle's rows —
// the un-checkpointed commit included, so the WAL tail replayed — and the
// bytes are read-only input the caller owns again once the open returns:
// scribbling over the buffer changes nothing the handle answers. Writes
// and checkpoints refuse exactly like OpenReadOnly: the write is a
// statement failure that rides the result, the checkpoint a failure on
// the call's own error channel.
func TestOpenBytesQueriesAndRefusesWrites(t *testing.T) {
	bytes := seedBundleBytes(t)
	db, err := relate.OpenBytes(bytes)
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()

	// The handle keeps nothing of the buffer (ADR-0835): the load is
	// complete, so the buffer is the caller's again.
	for i := range bytes {
		bytes[i] ^= 0xFF
	}

	conn, err := db.Connect()
	if err != nil {
		t.Fatal(err)
	}
	defer conn.Close()
	res, err := conn.Query("MATCH (n:Seed) RETURN count(n) AS n")
	if err != nil {
		t.Fatal(err)
	}
	if got, ok := res.Rows[0][0].(int64); !ok || got != 1 {
		t.Fatalf("Seed count after the WAL tail replayed: got %#v, want 1", res.Rows[0][0])
	}
	_, err = conn.Query("CREATE (:Nope)")
	requireEngineErr(t, "write on the bytes view", err, "read-only")
	requireEngineErr(t, "checkpoint on the bytes view", db.Checkpoint(), "read-only")
}

// OpenBytes's source refusals (ADR-0835's trust posture): a nil or empty
// buffer and bytes that are not a bundle are engine failures on the
// call's own error channel — a typed *Error, never an empty database.
// The nil and empty slices are one shape: both cross as the canonical C
// spelling of the empty buffer.
func TestOpenBytesRefusesMalformedSources(t *testing.T) {
	cases := []struct {
		what  string
		bytes []byte
		token string
	}{
		{"nil buffer", nil, "existing database"},
		{"empty buffer", []byte{}, "existing database"},
		{"not a bundle", []byte("not a bundle"), "bundle"},
	}
	for _, c := range cases {
		db, err := relate.OpenBytes(c.bytes)
		if db != nil {
			db.Close()
			t.Fatalf("%s: returned a database", c.what)
		}
		requireEngineErr(t, c.what, err, c.token)
	}
}

// The durable-target grammar (ADR-0835): CloneFromBytes publishes the
// bytes' store into a new destination — a Native directory or a .rl
// bundle, by the destination's suffix — and every destination form is a
// writable store carrying the source rows, its first commit's bookmark
// continuing the source's sequence.
func TestCloneFromBytesCreatesWritableStores(t *testing.T) {
	bytes := seedBundleBytes(t)
	for _, dest := range []string{"clone", "clone.rl"} {
		target := filepath.Join(t.TempDir(), dest)
		if err := relate.CloneFromBytes(bytes, target); err != nil {
			t.Fatalf("clone to %s: %v", dest, err)
		}
		db, err := relate.Open(target)
		if err != nil {
			t.Fatalf("open the clone at %s: %v", dest, err)
		}
		conn, err := db.Connect()
		if err != nil {
			t.Fatal(err)
		}
		res, err := conn.Query("MATCH (n:Seed) RETURN count(n) AS n")
		if err != nil {
			t.Fatal(err)
		}
		if got, ok := res.Rows[0][0].(int64); !ok || got != 1 {
			t.Fatalf("clone at %s: Seed count got %#v, want 1", dest, res.Rows[0][0])
		}
		grown, err := conn.Query("CREATE (:Grown)")
		if err != nil {
			t.Fatalf("clone at %s is not writable: %v", dest, err)
		}
		if grown.Bookmark == "" {
			t.Fatalf("clone at %s: the first write committed no bookmark", dest)
		}
		conn.Close()
		db.Close()
	}
}

// The clone's refusals never leave a destination behind (ADR-0835's
// trust posture): a malformed source refuses before the destination is
// created, an existing destination is refused — not adopted — and
// :memory: is refused as a destination. A destination holding an
// interior NUL is a client-side refusal, like every NUL-terminated port.
func TestCloneFromBytesRefusalsLeaveNoDestination(t *testing.T) {
	bytes := seedBundleBytes(t)
	dir := t.TempDir()
	fresh := filepath.Join(dir, "fresh")
	taken := filepath.Join(dir, "taken")
	if err := os.WriteFile(taken, []byte("taken"), 0o644); err != nil {
		t.Fatal(err)
	}

	requireEngineErr(t, "not a bundle as source",
		relate.CloneFromBytes([]byte("not a bundle"), fresh), "bundle")
	requireEngineErr(t, "nil buffer as source",
		relate.CloneFromBytes(nil, fresh), "existing database")
	if _, err := os.Stat(fresh); !os.IsNotExist(err) {
		t.Fatalf("a refused clone created the destination: %v", err)
	}

	requireEngineErr(t, "existing destination",
		relate.CloneFromBytes(bytes, taken), "already exists")
	kept, err := os.ReadFile(taken)
	if err != nil || string(kept) != "taken" {
		t.Fatalf("the existing destination was adopted, not refused: %q, %v", kept, err)
	}

	requireEngineErr(t, ":memory: as destination",
		relate.CloneFromBytes(bytes, ":memory:"), "clone destination must be")
	requireErrToken(t, "interior NUL in the destination",
		relate.CloneFromBytes(bytes, "rest\x00ored"), "interior NUL")
}
