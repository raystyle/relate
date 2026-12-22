package main

import (
	"context"
	"errors"
	"fmt"
	"os"
	"time"

	"github.com/relatedb/relate/clients/go"
)

// ADR-0906: a context ends a running statement, and Cancel ends it from
// another goroutine. The connection stays usable after either.
func main() {
	db, err := relate.Open(":memory:")
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
	defer db.Close()
	conn, err := db.Connect()
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
	defer conn.Close()

	// The context's deadline cancels the statement; the error wraps both the
	// context's error and the engine's cancellation.
	ctx, stop := context.WithTimeout(context.Background(), 200*time.Millisecond)
	defer stop()
	_, err = conn.QueryContext(ctx, "UNWIND range(1, 2000000000) AS x RETURN count(x) AS n")
	if !errors.Is(err, context.DeadlineExceeded) {
		fmt.Fprintln(os.Stderr, "want the context deadline, got", err)
		os.Exit(1)
	}
	fmt.Println("cancelled:", err)

	// Cancel from another goroutine: repeat until the statement ends, since a
	// cancel before it starts is dropped.
	done := make(chan struct{})
	stopped := make(chan struct{})
	go func() {
		defer close(stopped)
		for {
			select {
			case <-done:
				return
			case <-time.After(10 * time.Millisecond):
				conn.Cancel()
			}
		}
	}()
	_, err = conn.Query("UNWIND range(1, 2000000000) AS x RETURN count(x) AS n")
	close(done)
	<-stopped // no cancel is in flight when the next statement starts
	if err == nil {
		fmt.Fprintln(os.Stderr, "want the statement cancelled")
		os.Exit(1)
	}
	fmt.Println("cancelled:", err)

	// The connection is still usable.
	res, err := conn.Query("RETURN 1 AS n")
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
	fmt.Println("rows:", len(res.Rows))
}
