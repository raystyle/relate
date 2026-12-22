package main

import (
	"fmt"
	"os"
	"strings"

	"github.com/relatedb/relate/clients/go"
)

// Statement classification without execution (ADR-0773): Classify plans
// the statement as sent — parameters bound, nothing executed — and
// answers the EXPLAIN run's result: QueryType, Plan and Notifications,
// no rows.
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

	// A PROFILE-wrapped write classifies QueryTypeWrite and never
	// executes — the bare write too.
	for _, src := range []string{"CREATE (n:Person)", "PROFILE CREATE (n:Person)"} {
		res, err := conn.Classify(src)
		if err != nil {
			fmt.Fprintln(os.Stderr, err)
			os.Exit(1)
		}
		fmt.Println(src, "->", res.QueryType, "plan:", res.Plan != nil)
	}
	check, err := conn.Query("MATCH (n:Person) RETURN count(n) AS c")
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
	fmt.Println("persons after classifying:", check.Rows[0][0])

	// A syntax error returns the same text Query reports — the caller's
	// own statement, no EXPLAIN prefix injected.
	_, classified := conn.Classify("MATCH (n RETURN n")
	_, ran := conn.Query("MATCH (n RETURN n")
	if classified == nil || ran == nil || classified.Error() != ran.Error() ||
		strings.Contains(classified.Error(), "EXPLAIN") {
		fmt.Fprintln(os.Stderr, "the echo must be the caller's own:", classified)
		os.Exit(1)
	}
	fmt.Println("syntax echo: as sent")

	// Parameters bind, so the classification's plan is exactly the run's.
	res, err := conn.ClassifyParams("MATCH (n:Person {name: $name}) RETURN n",
		map[string]any{"name": "Ada"})
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
	fmt.Println("parameterised MATCH ->", res.QueryType)
}
