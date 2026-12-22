package main

import (
	"errors"
	"fmt"
	"os"

	"github.com/relatedb/relate/clients/go"
)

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

	// Run a stored user statement read-only on the connection the
	// application also writes with (ADR-0887). The write is refused at
	// admission, before any work, with the AccessMode code.
	err = conn.ReadOnly(func() error {
		_, err := conn.Query("CREATE (:Probe {k: 1})")
		return err
	})
	var qe *relate.Error
	if !errors.As(err, &qe) || qe.Code != "Neo.ClientError.Statement.AccessMode" {
		fmt.Fprintln(os.Stderr, "expected the AccessMode refusal, got", err)
		os.Exit(1)
	}

	// Reads run in the scope, and the mode is restored afterwards: the
	// connection writes again.
	if err := conn.ReadOnly(func() error {
		_, err := conn.Query("RETURN 1 AS n")
		return err
	}); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
	if _, err := conn.Query("CREATE (:Probe {k: 1})"); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
	fmt.Println("read-only scope refused the write; the connection writes again")
}
