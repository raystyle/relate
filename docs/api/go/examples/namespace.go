package main

import (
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

	// Open a session in a named fixed namespace (ADR-0117); names match
	// case-insensitively. db.Connect() is ConnectNamespace("neo4j").
	// system runs the administration set (ADR-0116 §2): SHOW DATABASES.
	conn, err := db.ConnectNamespace("SYSTEM")
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
	defer conn.Close()
	res, err := conn.Query("SHOW DATABASES")
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
	fmt.Println("SHOW DATABASES rows:", len(res.Rows), "in", res.Namespace)

	// An unknown name fails with "Graph not found: <name>".
	if _, err := db.ConnectNamespace("nope"); err == nil {
		fmt.Fprintln(os.Stderr, "expected unknown-namespace error")
		os.Exit(1)
	}

	// Switch the session namespace between transactions.
	if err := conn.SetNamespace("neo4j"); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
	res, err = conn.Query("MATCH (n) RETURN count(n) AS n")
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
	fmt.Println("neo4j nodes:", res.Rows[0][0])
}
