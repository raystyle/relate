package relate_test

import (
	"context"
	"errors"
	"strings"
	"testing"
	"time"

	"github.com/relatedb/relate/clients/go"
)

// longStatement runs far longer than the test's cancel latency.
const longStatement = "UNWIND range(1, 100000) AS a UNWIND range(1, 100000) AS b RETURN a + b"

// ADR-0906: Cancel from another goroutine ends the running statement with
// the ordinary cancellation; the connection stays usable.
func TestCancelEndsARunningStatement(t *testing.T) {
	conn := openConn(t)
	stop := make(chan struct{})
	defer close(stop)
	go func() {
		// A cancel that lands before the statement starts is dropped, so
		// repeat until the test ends.
		for {
			select {
			case <-stop:
				return
			case <-time.After(10 * time.Millisecond):
				conn.Cancel()
			}
		}
	}()
	_, err := conn.Query(longStatement)
	var qe *relate.Error
	if !errors.As(err, &qe) || !strings.Contains(qe.Message, "query cancelled") {
		t.Fatalf("expected the cancellation, got %v", err)
	}
}

func TestCancelBetweenStatementsIsDropped(t *testing.T) {
	conn := openConn(t)
	conn.Cancel()
	conn.Cancel()
	if _, err := conn.Query("RETURN 1 AS one"); err != nil {
		t.Fatalf("a cancel between statements must not abort the next: %v", err)
	}
}

func TestCancelAfterCloseIsANoOp(t *testing.T) {
	conn, err := openDB(t).Connect()
	if err != nil {
		t.Fatal(err)
	}
	conn.Close()
	conn.Cancel() // must not touch the freed handle
	conn.Close()
}

func TestQueryContextCancelsARunningStatement(t *testing.T) {
	conn := openConn(t)
	ctx, cancel := context.WithTimeout(context.Background(), 100*time.Millisecond)
	defer cancel()
	_, err := conn.QueryContext(ctx, longStatement)
	if !errors.Is(err, context.DeadlineExceeded) {
		t.Fatalf("expected the context deadline, got %v", err)
	}
	var qe *relate.Error
	if !errors.As(err, &qe) || !strings.Contains(qe.Message, "query cancelled") {
		t.Fatalf("expected the engine's cancellation to be wrapped, got %v", err)
	}
	if _, err := conn.Query("RETURN 1 AS one"); err != nil {
		t.Fatalf("the connection must stay usable: %v", err)
	}
}

func TestQueryContextWithAnEndedContextDoesNotRun(t *testing.T) {
	conn := openConn(t)
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	if _, err := conn.QueryContext(ctx, "RETURN 1 AS one"); !errors.Is(err, context.Canceled) {
		t.Fatalf("expected context.Canceled, got %v", err)
	}
}

func TestQueryContextRunsToCompletionWhenTheContextStaysLive(t *testing.T) {
	conn := openConn(t)
	res, err := conn.QueryContext(context.Background(), "RETURN 1 AS one")
	if err != nil || res == nil {
		t.Fatalf("got %v, %v", res, err)
	}
}

// A context that ends while its call is queued behind another caller's
// statement on a shared connection must not cancel that statement: the
// watcher starts only once its own call holds the connection (ADR-0906).
func TestQueryContextDoesNotCancelAnotherCallersStatement(t *testing.T) {
	conn := openConn(t)
	first := make(chan error, 1)
	go func() {
		_, err := conn.Query("UNWIND range(1, 2000000) AS x RETURN count(x) AS n")
		first <- err
	}()
	time.Sleep(20 * time.Millisecond)
	ctx, cancel := context.WithTimeout(context.Background(), 30*time.Millisecond)
	defer cancel()
	if _, err := conn.QueryContext(ctx, "RETURN 1 AS one"); err == nil {
		t.Log("the queued call ran before its context ended")
	} else if !errors.Is(err, context.DeadlineExceeded) {
		t.Fatalf("expected the context deadline, got %v", err)
	}
	if err := <-first; err != nil {
		t.Fatalf("the other caller's statement must not be cancelled: %v", err)
	}
}
