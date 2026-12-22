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
	"sync"
	"time"
)

// cancelPoll is how often a context watcher repeats its cancel until the
// statement has ended: a cancel that lands before the statement starts is
// dropped (ADR-0906), so a single cancel could miss it.
const cancelPoll = 10 * time.Millisecond

// cancelHandle guards the connection's C cancel handle (ADR-0906). It has
// its own lock, never the connection's lifecycle: the lifecycle admits one
// call at a time, and a Cancel must reach the statement that call is
// running. The lock makes cancel and free exclusive, so a Cancel racing
// Close never touches a freed handle.
type cancelHandle struct {
	mu  sync.Mutex
	ptr C.relate_cancel_handle
}

// takeCancelHandle takes the connection's cancel handle. It runs once, in
// connect, before the connection is shared.
func takeCancelHandle(conn C.relate_connection) (*cancelHandle, error) {
	var ptr C.relate_cancel_handle
	var errJSON *C.char
	st := C.relate_conn_cancel_handle(conn, &ptr, &errJSON)
	if err := statusErr(st, errJSON); err != nil {
		return nil, err
	}
	return &cancelHandle{ptr: ptr}, nil
}

func (h *cancelHandle) cancel() {
	h.mu.Lock()
	defer h.mu.Unlock()
	if h.ptr != nil {
		C.relate_cancel_handle_cancel(h.ptr)
	}
}

func (h *cancelHandle) free() {
	h.mu.Lock()
	defer h.mu.Unlock()
	if h.ptr != nil {
		C.relate_cancel_handle_free(h.ptr)
		h.ptr = nil
	}
}

// Cancel ends the statement running on the connection from another
// goroutine (ADR-0906): the running Query returns an *Error whose message is
// "query cancelled" (never a timeout) and the connection stays usable. It
// never waits for the statement and never takes the connection's call
// guard. With no statement running it does nothing — a cancel is neither
// queued nor sticky, so a late Cancel cannot abort the next statement — and
// after Close it does nothing. The caller learns the outcome from the
// statement's own result. A cancelled statement fails like a timed-out one:
// inside an explicit transaction it fails the transaction (roll it back).
func (c *Connection) Cancel() {
	c.cancelHandle.cancel()
}

// QueryContext is Query bound to ctx (ADR-0906): when ctx ends while the
// statement runs, the statement is cancelled and the returned error wraps
// ctx.Err() (errors.Is(err, context.Canceled) / context.DeadlineExceeded)
// as well as the engine's *Error. A ctx that has already ended returns
// ctx.Err() without running the statement.
func (c *Connection) QueryContext(ctx context.Context, cypher string) (*Result, error) {
	return c.QueryParamsContext(ctx, cypher, nil)
}

// QueryParamsContext is QueryParams bound to ctx; see QueryContext.
func (c *Connection) QueryParamsContext(ctx context.Context, cypher string, params map[string]any) (*Result, error) {
	res, err := c.callStatement(ctx, cypher, params, func(q *C.char, root C.relate_params, out *C.relate_query_result, errJSON **C.char) C.relate_status {
		return C.relate_query_params(c.ptr, q, root, out, errJSON)
	})
	if err != nil && ctx.Err() != nil && !errors.Is(err, ctx.Err()) {
		return nil, fmt.Errorf("%w: %w", ctx.Err(), err)
	}
	return res, err
}

// watchContext starts the context watcher for one statement crossing and
// returns its stop function: ctx.Err() (nothing started) when ctx has
// already ended, else a stop that ends the watcher and waits for it, so no
// cancel outlives the statement. It runs under the connection's call guard
// (callStatement), never before it: a watcher started while another caller's
// statement holds the guard would cancel that statement instead (ADR-0906).
// A context that can never end (context.Background) starts nothing.
func (c *Connection) watchContext(ctx context.Context) (func(), error) {
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	if ctx.Done() == nil {
		return func() {}, nil
	}
	done := make(chan struct{})
	stopped := make(chan struct{})
	go func() {
		defer close(stopped)
		select {
		case <-ctx.Done():
		case <-done:
			return
		}
		ticker := time.NewTicker(cancelPoll)
		defer ticker.Stop()
		for {
			c.Cancel()
			select {
			case <-done:
				return
			case <-ticker.C:
			}
		}
	}()
	return func() {
		close(done)
		<-stopped
	}, nil
}
