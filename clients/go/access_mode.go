package relate

/*
#cgo CFLAGS: -I${SRCDIR}/include
#cgo LDFLAGS: -L${SRCDIR}/../../target/debug -L${SRCDIR}/../../target/release -lrelate_ffi
#include <stdlib.h>
#include "relate.h"
*/
import "C"

import (
	"errors"
	"sync"
)

// The access-mode codes of the C ABI (relate_access_mode, ADR-0887).
const (
	accessWrite C.int32_t = C.RELATE_ACCESS_WRITE
	accessRead  C.int32_t = C.RELATE_ACCESS_READ
)

// accessMode reads the connection's armed access mode. The raw setter and
// getter stay unexported: application code holds only the scoped ReadOnly,
// which restores what it read.
func (c *Connection) accessMode() (C.int32_t, error) {
	return guarded(&c.lifecycle, func() (C.int32_t, error) {
		mode := C.relate_conn_access_mode(c.ptr)
		if mode < 0 {
			return 0, errors.New("relate: connection is unusable (access mode unavailable)")
		}
		return C.int32_t(mode), nil
	})
}

func (c *Connection) setAccessMode(mode C.int32_t) error {
	return guardedErr(&c.lifecycle, func() error {
		var errJSON *C.char
		st := C.relate_conn_set_access_mode(c.ptr, mode, &errJSON)
		return statusErr(st, errJSON)
	})
}

// readScope counts the ReadOnly scopes open on one connection. The mode is
// connection-wide state, so overlapping scopes (goroutines sharing the
// Connection, or nesting) share one arm: the first scope in arms read and
// remembers the mode it found, the last scope out restores it. A scope that
// finishes while another is still running therefore never lifts the other's
// refusal.
type readScope struct {
	mu    sync.Mutex
	depth int
	prev  C.int32_t
}

func (c *Connection) enterReadOnly() error {
	c.scope.mu.Lock()
	defer c.scope.mu.Unlock()
	if c.scope.depth == 0 {
		previous, err := c.accessMode()
		if err != nil {
			return err
		}
		if err := c.setAccessMode(accessRead); err != nil {
			return err
		}
		c.scope.prev = previous
	}
	c.scope.depth++
	return nil
}

func (c *Connection) exitReadOnly() error {
	c.scope.mu.Lock()
	defer c.scope.mu.Unlock()
	c.scope.depth--
	if c.scope.depth == 0 {
		return c.setAccessMode(c.scope.prev)
	}
	return nil
}

// ReadOnly runs fn with the connection armed read-only (ADR-0887) and then
// restores the mode the connection had. Inside fn the engine's plan gate
// refuses every statement that would change the graph or the catalog at
// admission: Query returns a *Error whose Code is
// Neo.ClientError.Statement.AccessMode (GQLSTATUS 42N02), nothing is
// written and the connection stays usable. Reads, SHOW and EXPLAIN of a
// read run.
//
// The scope covers a transaction when Begin and Commit (or Rollback) are
// both inside fn: the transaction's statements run read-only and the mode
// ends with the scope. Arming only narrows: a connection that is already
// read stays read, the mode restored is exactly the one read on entry, and
// a read-only open (OpenReadOnly) keeps its own refusal whatever the mode.
// The mode is connection-wide: scopes that overlap (nested, or on goroutines
// sharing the Connection) keep it armed until the last one ends, so every
// statement on the connection, scoped or not, is read-only while any scope
// is open. ReadOnly returns fn's error, or the error of arming or restoring
// when fn succeeded.
func (c *Connection) ReadOnly(fn func() error) (err error) {
	if err := c.enterReadOnly(); err != nil {
		return err
	}
	defer func() {
		if restoreErr := c.exitReadOnly(); restoreErr != nil && err == nil {
			err = restoreErr
		}
	}()
	return fn()
}
