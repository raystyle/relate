package main

import (
	"fmt"
	"os"
	"path/filepath"

	"github.com/relatedb/relate/clients/go"
)

// The bundle-bytes grammars (ADR-0835): open a store from the bytes of a
// .rl bundle with no host file on the source side, then clone those bytes
// into a durable store. The bundle here is written through its path and
// read back — the same bytes a download or an attachment would carry.
func main() {
	dir, err := os.MkdirTemp("", "relate-bundle-bytes")
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
	defer os.RemoveAll(dir)
	bundlePath := filepath.Join(dir, "downloaded.rl")

	// Make a bundle: one write through a .rl path, then close it.
	db, err := relate.Open(bundlePath)
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
	conn, err := db.Connect()
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
	if _, err := conn.Query("CREATE (:Seed {name: 'ada'})"); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
	conn.Close()
	db.Close()

	bundle, err := os.ReadFile(bundlePath)
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}

	// Open the bytes: a read-only view, no host file, no lock. The bytes
	// are the caller's again once the open returns.
	view, err := relate.OpenBytes(bundle)
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
	defer view.Close()
	viewConn, err := view.Connect()
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
	res, err := viewConn.Query("MATCH (n:Seed) RETURN count(n) AS n")
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
	fmt.Println("the bytes carry", res.Rows[0][0], "Seed node")
	if _, err := viewConn.Query("CREATE (:Nope)"); err != nil {
		fmt.Println("writes on the view refuse:", err)
	} else {
		fmt.Fprintln(os.Stderr, "want the read-only refusal, got a write")
		os.Exit(1)
	}
	viewConn.Close()

	// Clone the bytes into a new writable store.
	restored := filepath.Join(dir, "restored")
	if err := relate.CloneFromBytes(bundle, restored); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
	clone, err := relate.Open(restored)
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
	defer clone.Close()
	cloneConn, err := clone.Connect()
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
	defer cloneConn.Close()
	grown, err := cloneConn.Query("CREATE (:Grown)")
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
	fmt.Println("the clone is writable; its first commit's bookmark is", grown.Bookmark)
}
