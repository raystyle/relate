package relate

/*
#cgo CFLAGS: -I${SRCDIR}/include
#cgo LDFLAGS: -L${SRCDIR}/../../target/debug -L${SRCDIR}/../../target/release -lrelate_ffi
#include <stdlib.h>
#include "relate.h"
*/
import "C"
import (
	"context"
	"errors"
	"fmt"
	"runtime"
	"strings"
	"sync"
	"time"
	"unsafe"
)

// ErrClosed is returned by every method called on a Database or Connection
// after Close. It is a client-side failure (the call never reached the
// engine), so it is a plain sentinel, not an *Error: match it with
// errors.Is.
var ErrClosed = errors.New("relate: handle is closed")

// callMode is a handle kind's concurrency contract for calls under its
// lifecycle guard: the acquire/release pair a call takes the guard's mutex
// with, chosen once per kind. It has no usable zero value: a handle kind must
// pick one explicitly, so a new kind cannot silently inherit another's
// contract (a zero callMode fails on its first call). The pair are method
// expressions, so a lifecycle stays safe to build by value.
type callMode struct {
	acquire, release func(*sync.RWMutex)
}

var (
	// callsOverlap admits calls concurrently (they hold the read side).
	callsOverlap = callMode{(*sync.RWMutex).RLock, (*sync.RWMutex).RUnlock}
	// callsSerialize admits one call at a time (they hold the write side).
	callsSerialize = callMode{(*sync.RWMutex).Lock, (*sync.RWMutex).Unlock}
)

// lifecycle is the one open/closed guard both handle types embed. A call
// holds the guard for its whole C call and Close takes the write side, so a
// Close never frees a handle under a call in flight, and a call after Close
// is refused instead of touching freed memory. A Database may be shared
// across goroutines (callsOverlap); a Connection must not be used by two
// calls at once (C contract, docs/api/c/spec.md Threading), so its calls
// are callsSerialize.
type lifecycle struct {
	mu     sync.RWMutex
	closed bool
	mode   callMode
}

// newLifecycle is the guard for a handle with the given call mode.
func newLifecycle(mode callMode) lifecycle {
	return lifecycle{mode: mode}
}

// use admits one call: it returns the release func to defer, or ErrClosed.
func (l *lifecycle) use() (func(), error) {
	l.mode.acquire(&l.mu)
	if l.closed {
		l.mode.release(&l.mu)
		return nil, ErrClosed
	}
	return func() { l.mode.release(&l.mu) }, nil
}

// guarded runs call under l's guard, the one acquire/check/release prologue
// every handle method shares: it returns ErrClosed (and the zero T) when the
// handle is closed, else call's result.
func guarded[T any](l *lifecycle, call func() (T, error)) (T, error) {
	release, err := l.use()
	if err != nil {
		var zero T
		return zero, err
	}
	defer release()
	return call()
}

// guardedErr is guarded for a call that returns only an error.
func guardedErr(l *lifecycle, call func() error) error {
	_, err := guarded(l, func() (struct{}, error) { return struct{}{}, call() })
	return err
}

// shut runs free exactly once, after in-flight calls drain; later calls are
// no-ops.
func (l *lifecycle) shut(free func()) {
	l.mu.Lock()
	defer l.mu.Unlock()
	if l.closed {
		return
	}
	l.closed = true
	free()
}

// Database is an open database. Close it when done; a Database dropped
// without Close is closed by its finalizer. Every method is safe to call
// concurrently with Close and returns ErrClosed after it.
type Database struct {
	lifecycle
	ptr C.relate_database
}

// Connection is a session on a Database, closed like a Database: Close is
// idempotent, a dropped Connection is closed by its finalizer, and every
// method returns ErrClosed after Close. Calls on one Connection are
// serialized (the C contract allows one call at a time per connection), so
// sharing it across goroutines is safe but gains no parallelism: use one
// Connection per goroutine for that.
type Connection struct {
	lifecycle
	ptr   C.relate_connection
	scope readScope // the ReadOnly scopes open on this connection (ADR-0887)
	// cancelHandle ends the running statement from another goroutine
	// (ADR-0906); it has its own lock, outside the call guard above.
	cancelHandle *cancelHandle
}

// cString mints one NUL-terminated C string from a Go string — the one
// home of the interior-NUL policy. Every port that takes a Go string
// NUL-terminated (statement text, parameter and entry names, map-key
// lookups, the uri and namespace names, the clone destination) would
// silently truncate an interior NUL, so what names the string and the
// NUL is refused here.
// Value bytes that cross with an explicit length (putString) do not come
// through here: their NULs are data.
func cString(what, s string) (*C.char, error) {
	if strings.IndexByte(s, 0) >= 0 {
		return nil, fmt.Errorf("%s holds an interior NUL and cannot cross the C boundary", what)
	}
	return C.CString(s), nil
}

// withCString mints one NUL-terminated C string through cString and frees
// it when use returns — the one ownership shape every NUL-terminated
// argument crossing this boundary shares (guarded/guardedErr's
// value-returning pair), so a call site cannot state the free itself or
// forget it. The refusal cString itself makes (an interior NUL) crosses
// as the error, untouched.
func withCString[T any](what, s string, use func(*C.char) (T, error)) (T, error) {
	c, err := cString(what, s)
	if err != nil {
		var zero T
		return zero, err
	}
	defer C.free(unsafe.Pointer(c))
	return use(c)
}

// withCStringErr is withCString for a use that returns only an error.
func withCStringErr(what, s string, use func(*C.char) error) error {
	_, err := withCString(what, s, func(c *C.char) (struct{}, error) {
		return struct{}{}, use(c)
	})
	return err
}

// slicePtr is the pointer to a trusted-length slice's first element,
// NULL when the slice is empty — the one home of the
// empty-slice-crosses-as-NULL rule every (ptr, len) pair the client
// hands the ABI shares: the params builder's coordinate slices (so both
// vector putters differ only in the C putter they call) and the
// bundle-bytes grammars' buffer, whose empty spelling is the canonical
// C one the engine refuses as a store. The element type is
// unconstrained: the rule is about the slice's head and length alone,
// which no T participates in.
func slicePtr[T any](xs []T) unsafe.Pointer {
	if len(xs) == 0 {
		return nil
	}
	return unsafe.Pointer(&xs[0])
}

func Open(uri string) (*Database, error) {
	return open(uri, false)
}

// OpenReadOnly loads an existing database once and refuses writes and
// checkpoints (ADR-0136). A missing store is an error — only the writable
// Open creates one.
func OpenReadOnly(uri string) (*Database, error) {
	return open(uri, true)
}

func open(uri string, readOnly bool) (*Database, error) {
	var db C.relate_database
	var errJSON *C.char
	var st C.relate_status
	if err := withCStringErr("database uri", uri, func(cUri *C.char) error {
		if readOnly {
			st = C.relate_database_open_read_only(cUri, &db, &errJSON)
		} else {
			st = C.relate_database_open(cUri, &db, &errJSON)
		}
		return statusErr(st, errJSON)
	}); err != nil {
		return nil, err
	}
	return newDatabase(db), nil
}

// newDatabase wraps one opened database handle — the construction tail
// every database open shares (the overlap-call lifecycle and the
// finalizer backstop), so no open spelling can wire them differently.
func newDatabase(ptr C.relate_database) *Database {
	d := &Database{lifecycle: newLifecycle(callsOverlap), ptr: ptr}
	runtime.SetFinalizer(d, (*Database).Close)
	return d
}

// OpenBytes opens the store a .rl bundle's bytes carry as an ephemeral
// read-only view (ADR-0835): bundle holds the exact contents of a .rl
// single-file bundle — a downloaded file, an attachment, an in-process
// buffer — parsed in memory, with no host file, no lock and no
// filesystem touch on the source side. The snapshot loads and any
// in-bundle WAL past the checkpoint replays, exactly as a .rl path open
// does. Reads answer; writes and checkpoints fail with the engine's
// read-only refusal (kind "WriteOnReadOnlyAccessDatabase"), exactly like
// OpenReadOnly. The bytes are read-only input,
// released once the load completes: the Database keeps nothing of the
// buffer, which the caller may reuse or free once OpenBytes returns. A
// writable store from the same bytes is CloneFromBytes. An empty bundle
// (nil or len 0) crosses as the canonical C empty buffer, which the
// engine refuses as a store.
func OpenBytes(bundle []byte) (*Database, error) {
	var db C.relate_database
	var errJSON *C.char
	st := C.relate_database_open_bytes((*C.uint8_t)(slicePtr(bundle)), C.size_t(len(bundle)), &db, &errJSON)
	if err := statusErr(st, errJSON); err != nil {
		return nil, err
	}
	return newDatabase(db), nil
}

// CloneFromBytes publishes the store a .rl bundle's bytes carry into a
// new writable store at dest (ADR-0835) — the same bytes OpenBytes
// reads, cloned through the engine's clone machinery. dest follows the
// suffix rule of every store destination: a path ending .rl (or the
// legacy .cl) is a single-file bundle, anything else a Native directory.
// dest must not already exist; a refused source never creates a
// destination, and a failure after dest is created removes it. The
// clone's next commit is the loaded sequence plus one, so its first
// bookmark continues the source's.
func CloneFromBytes(bundle []byte, dest string) error {
	return withCStringErr("clone destination", dest, func(cDest *C.char) error {
		var errJSON *C.char
		st := C.relate_database_clone_from_bytes((*C.uint8_t)(slicePtr(bundle)), C.size_t(len(bundle)), cDest, &errJSON)
		return statusErr(st, errJSON)
	})
}

// Close frees the database. It is idempotent: a second Close is a no-op.
func (d *Database) Close() {
	d.shut(func() { C.relate_database_close(d.ptr) })
}

// Connect opens a connection in the default "neo4j" session namespace
// (ADR-0117): it calls the canonical relate_connect_namespace with a
// NULL name (ADR-0220).
func (d *Database) Connect() (*Connection, error) {
	return d.connect(nil)
}

// ConnectNamespace opens a connection in the named session namespace
// (ADR-0117): "neo4j" or "system", matched case-insensitively; any other
// name fails with "Graph not found: <name>". Connect is ConnectNamespace("neo4j").
func (d *Database) ConnectNamespace(name string) (*Connection, error) {
	return withCString("namespace name", name, d.connect)
}

func (d *Database) connect(cName *C.char) (*Connection, error) {
	return guarded(&d.lifecycle, func() (*Connection, error) {
		var conn C.relate_connection
		var errJSON *C.char
		st := C.relate_connect_namespace(d.ptr, cName, &conn, &errJSON)
		if err := statusErr(st, errJSON); err != nil {
			return nil, err
		}
		handle, err := takeCancelHandle(conn)
		if err != nil {
			C.relate_disconnect(conn)
			return nil, err
		}
		c := &Connection{lifecycle: newLifecycle(callsSerialize), ptr: conn, cancelHandle: handle}
		runtime.SetFinalizer(c, (*Connection).Close)
		return c, nil
	})
}

func (d *Database) Checkpoint() error {
	return guardedErr(&d.lifecycle, func() error {
		var errJSON *C.char
		st := C.relate_checkpoint(d.ptr, &errJSON)
		return statusErr(st, errJSON)
	})
}

// Close frees the connection (an open transaction is rolled back). It is
// idempotent: a second Close is a no-op.
func (c *Connection) Close() {
	c.shut(func() {
		c.cancelHandle.free()
		C.relate_disconnect(c.ptr)
	})
}

// SetNamespace changes the session namespace (ADR-0117), matched
// case-insensitively. It fails while an explicit transaction is open.
func (c *Connection) SetNamespace(name string) error {
	return guardedErr(&c.lifecycle, func() error {
		return withCStringErr("namespace name", name, func(cName *C.char) error {
			var errJSON *C.char
			st := C.relate_conn_set_namespace(c.ptr, cName, &errJSON)
			return statusErr(st, errJSON)
		})
	})
}

// SetStatementTimeout bounds each following statement on the connection to
// d (ADR-0692). A statement still running past it is cancelled: Query
// returns an error whose code is
// Neo.ClientError.Transaction.TransactionTimedOutClientConfiguration and the
// connection stays usable. A zero d clears the bound (the default: none);
// a negative d is an error. The embedded library applies no default; the
// network surfaces default to 30 s.
func (c *Connection) SetStatementTimeout(d time.Duration) error {
	if d < 0 {
		return errors.New("relate: statement timeout must not be negative")
	}
	return guardedErr(&c.lifecycle, func() error {
		var errJSON *C.char
		st := C.relate_conn_set_statement_timeout(c.ptr, C.uint64_t((d+time.Millisecond-1)/time.Millisecond), &errJSON)
		return statusErr(st, errJSON)
	})
}

func (c *Connection) Begin() error {
	return guardedErr(&c.lifecycle, func() error {
		var errJSON *C.char
		st := C.relate_conn_begin(c.ptr, &errJSON)
		return statusErr(st, errJSON)
	})
}

// Commit commits the explicit transaction and returns its bookmark
// (ADR-0502 §7), "relate:<n>". It returns "" with a nil error when the
// transaction committed nothing (no write ran, or every write was a no-op):
// no bookmark is fabricated for a commit that crossed no WAL boundary.
func (c *Connection) Commit() (string, error) {
	return guarded(&c.lifecycle, func() (string, error) {
		var bm *C.char
		var errJSON *C.char
		st := C.relate_conn_commit(c.ptr, &bm, &errJSON)
		if err := statusErr(st, errJSON); err != nil {
			return "", err
		}
		// OK with no bookmark: the transaction committed nothing (ADR-0510).
		if bm == nil {
			return "", nil
		}
		defer C.relate_free_string(bm)
		return C.GoString(bm), nil
	})
}

func (c *Connection) Rollback() error {
	return guardedErr(&c.lifecycle, func() error {
		var errJSON *C.char
		st := C.relate_conn_rollback(c.ptr, &errJSON)
		return statusErr(st, errJSON)
	})
}

// Classify plans a statement without executing it (ADR-0773); see
// ClassifyParams.
func (c *Connection) Classify(cypher string) (*Result, error) {
	return c.ClassifyParams(cypher, nil)
}

// ClassifyParams classifies a statement with named parameters without
// executing it (ADR-0773): the EXPLAIN run's result shape — the
// plan-derived QueryType, the structured plan and the plan-time
// notifications, no rows — over the statement as sent, with the
// parameters bound exactly as QueryParams binds them, so the plan is the
// run's. A caller-typed PROFILE classifies as the statement it wraps and
// never runs: Classify("PROFILE CREATE (n)") answers QueryTypeWrite and
// leaves the graph untouched. A statement failure (a syntax error
// included) returns a *Error from the result's error channel, echoing the
// caller's own statement — the same text QueryParams reports for it.
func (c *Connection) ClassifyParams(cypher string, params map[string]any) (*Result, error) {
	return c.callStatement(context.Background(), cypher, params, func(q *C.char, root C.relate_params, res *C.relate_query_result, errJSON **C.char) C.relate_status {
		return C.relate_classify_params(c.ptr, q, root, res, errJSON)
	})
}

func (c *Connection) Query(cypher string) (*Result, error) {
	return c.QueryParams(cypher, nil)
}

// QueryParams runs a statement with named parameters: the map is bound
// through the typed params builder (see bindParams for the Go-to-value
// mapping; a nil map runs the statement with no parameters), the bound
// statement is sent over the connection, and a successful result is decoded
// by readResult.
//
// A statement failure (syntax, type, constraint, write-write conflict, …)
// returns a *Error from the result's error channel. A connection-level
// failure returns a *Error from the call's own out-param.
func (c *Connection) QueryParams(cypher string, params map[string]any) (*Result, error) {
	return c.callStatement(context.Background(), cypher, params, func(q *C.char, root C.relate_params, res *C.relate_query_result, errJSON **C.char) C.relate_status {
		return C.relate_query_params(c.ptr, q, root, res, errJSON)
	})
}

// callStatement is the one statement crossing (QueryParams and
// ClassifyParams): the ABI's two statement entry points share their exact
// signature, so the guard / CString / params-build / status / free / read
// sequence has one home, parameterized over the entry call alone.
func (c *Connection) callStatement(ctx context.Context, cypher string, params map[string]any, entry func(*C.char, C.relate_params, *C.relate_query_result, **C.char) C.relate_status) (*Result, error) {
	return guarded(&c.lifecycle, func() (*Result, error) {
		return withCString("statement", cypher, func(q *C.char) (*Result, error) {
			var root C.relate_params
			if params != nil {
				root = C.relate_params_new()
				defer C.relate_params_free(root)
				if err := bindParams(root, params); err != nil {
					return nil, err
				}
			}
			var res C.relate_query_result
			var errJSON *C.char
			// The context watcher starts only now, with the call guard
			// held, so its cancel can reach no statement but this one.
			stop, err := c.watchContext(ctx)
			if err != nil {
				return nil, err
			}
			st := entry(q, root, &res, &errJSON)
			stop()
			if err := statusErr(st, errJSON); err != nil {
				return nil, err
			}
			defer C.relate_destroy_result(res)
			return readResult(res)
		})
	})
}
