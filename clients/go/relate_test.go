package relate_test

import (
	"errors"
	"reflect"
	"strings"
	"testing"
	"time"

	"github.com/relatedb/relate/clients/go"
)

func TestQueryParams(t *testing.T) {
	conn := openConn(t)
	res, err := conn.QueryParams("RETURN $n AS n", map[string]any{"n": 7})
	if err != nil {
		t.Fatal(err)
	}
	n, ok := res.Rows[0][0].(int64)
	if !ok || n != 7 {
		t.Fatalf("got %#v", res.Rows[0][0])
	}
}

func TestReturnOne(t *testing.T) {
	conn := openConn(t)
	res, err := conn.Query("RETURN 1 AS n")
	if err != nil {
		t.Fatal(err)
	}
	if n, ok := res.Rows[0][0].(int64); !ok || n != 1 {
		t.Fatalf("got %#v", res.Rows[0][0])
	}
}

func TestExplicitTransaction(t *testing.T) {
	db, err := relate.Open(":memory:")
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()
	w, err := db.Connect()
	if err != nil {
		t.Fatal(err)
	}
	defer w.Close()
	r, err := db.Connect()
	if err != nil {
		t.Fatal(err)
	}
	defer r.Close()
	if err := w.Begin(); err != nil {
		t.Fatal(err)
	}
	if _, err := w.Query("CREATE (n:Person {name: 'Ada'})"); err != nil {
		t.Fatal(err)
	}
	isolated, err := r.Query("MATCH (n:Person) RETURN count(n) AS n")
	if err != nil {
		t.Fatal(err)
	}
	if n, ok := isolated.Rows[0][0].(int64); !ok || n != 0 {
		t.Fatalf("uncommitted write leaked: %#v", isolated.Rows[0][0])
	}
	if _, err := w.Commit(); err != nil {
		t.Fatal(err)
	}
	after, err := r.Query("MATCH (n:Person) RETURN n.name AS name")
	if err != nil {
		t.Fatal(err)
	}
	if after.Rows[0][0] != "Ada" {
		t.Fatalf("got %#v", after.Rows[0][0])
	}
}

func TestConnectNamespace(t *testing.T) {
	db, err := relate.Open(":memory:")
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()
	conn, err := db.ConnectNamespace("system")
	if err != nil {
		t.Fatal(err)
	}
	defer conn.Close()
	res, err := conn.Query("SHOW DATABASES YIELD name RETURN name")
	if err != nil {
		t.Fatal(err)
	}
	if res.Namespace != relate.NamespaceSystem {
		t.Fatalf("expected the system namespace, got %q", res.Namespace)
	}
	if len(res.Rows) != 2 || res.Rows[0][0] != "neo4j" || res.Rows[1][0] != "system" {
		t.Fatalf("expected the two listed SHOW DATABASES rows, got %#v", res.Rows)
	}
}

// ADR-0830: a hidden namespace fails connect and SetNamespace exactly
// like an unknown name, with or without the `ontology` opt-in.
func TestHiddenNamespaceIsUnknown(t *testing.T) {
	for _, preview := range []string{"", "ontology"} {
		t.Setenv("RELATE_PREVIEW", preview)
		db, err := relate.Open(":memory:")
		if err != nil {
			t.Fatal(err)
		}
		for _, name := range []string{"system_ontologies", "SYSTEM_ONTOLOGIES"} {
			want := "Graph not found: " + name
			if _, err := db.ConnectNamespace(name); err == nil || !strings.HasSuffix(err.Error(), want) {
				t.Fatalf("preview %q: ConnectNamespace(%q): got %v", preview, name, err)
			}
			conn, err := db.Connect()
			if err != nil {
				t.Fatal(err)
			}
			if err := conn.SetNamespace(name); err == nil || !strings.HasSuffix(err.Error(), want) {
				t.Fatalf("preview %q: SetNamespace(%q): got %v", preview, name, err)
			}
			conn.Close()
		}
		db.Close()
	}
}

func TestConnectNamespaceUnknown(t *testing.T) {
	db, err := relate.Open(":memory:")
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()
	_, err = db.ConnectNamespace("nope")
	if err == nil {
		t.Fatal("expected error for unknown namespace")
	}
	if !strings.HasSuffix(err.Error(), "Graph not found: nope") {
		t.Fatalf("got %q", err.Error())
	}
}

// ADR-0692: a statement past the connection's budget fails with the
// client-configuration timeout, the connection stays usable, and a zero
// duration clears the bound.
func TestStatementTimeoutCancelsAndClears(t *testing.T) {
	conn := openConn(t)
	if err := conn.SetStatementTimeout(200 * time.Millisecond); err != nil {
		t.Fatal(err)
	}
	_, err := conn.Query("UNWIND range(1, 2000000000) AS x RETURN count(x) AS n")
	if err == nil {
		t.Fatal("expected the long statement to time out")
	}
	if !strings.Contains(err.Error(), "query timed out after 200ms") {
		t.Fatalf("got %q", err.Error())
	}
	if err := conn.SetStatementTimeout(0); err != nil {
		t.Fatal(err)
	}
	if _, err := conn.Query("RETURN 1 AS n"); err != nil {
		t.Fatal(err)
	}
	if err := conn.SetStatementTimeout(-time.Second); err == nil {
		t.Fatal("a negative timeout must be rejected")
	}
}

// ADR-0887: ReadOnly refuses a write at admission with the AccessMode code,
// reads run, the mode is restored (also after fn fails), a transaction
// inside the scope is read-only, and arming never widens a read connection.
func TestReadOnlyScopeRefusesWritesAndRestores(t *testing.T) {
	conn := openConn(t)
	err := conn.ReadOnly(func() error {
		_, err := conn.Query("CREATE (:Probe {k: 1})")
		return err
	})
	var qe *relate.Error
	if !errors.As(err, &qe) || qe.Code != "Neo.ClientError.Statement.AccessMode" {
		t.Fatalf("expected the AccessMode refusal, got %v", err)
	}
	if err := conn.ReadOnly(func() error {
		res, err := conn.Query("RETURN 1 AS n")
		if err != nil {
			return err
		}
		if len(res.Rows) != 1 {
			t.Fatalf("rows: %v", res.Rows)
		}
		return nil
	}); err != nil {
		t.Fatal(err)
	}
	// The mode is restored: the connection writes again, nothing leaked.
	if _, err := conn.Query("CREATE (:Probe {k: 1})"); err != nil {
		t.Fatal(err)
	}
	res, err := conn.Query("MATCH (n:Probe) RETURN count(n) AS n")
	if err != nil || len(res.Rows) != 1 {
		t.Fatalf("count: %v %v", res, err)
	}
}

func TestReadOnlyScopeCoversATransactionAndNests(t *testing.T) {
	conn := openConn(t)
	err := conn.ReadOnly(func() error {
		if err := conn.Begin(); err != nil {
			return err
		}
		_, werr := conn.Query("CREATE (:Probe)")
		if rerr := conn.Rollback(); rerr != nil {
			t.Fatal(rerr)
		}
		// A nested scope restores the outer (read) mode, not write.
		if nerr := conn.ReadOnly(func() error { return nil }); nerr != nil {
			t.Fatal(nerr)
		}
		if _, nwerr := conn.Query("CREATE (:Probe)"); nwerr == nil {
			t.Fatal("the outer read scope must still refuse a write after a nested scope")
		}
		return werr
	})
	if err == nil {
		t.Fatal("the write inside the scope must be refused")
	}
	if _, err := conn.Query("CREATE (:Probe)"); err != nil {
		t.Fatal(err)
	}
}

func TestReadOnlyScopeReturnsFnErrorAndRestores(t *testing.T) {
	conn := openConn(t)
	sentinel := errors.New("boom")
	if err := conn.ReadOnly(func() error { return sentinel }); !errors.Is(err, sentinel) {
		t.Fatalf("got %v", err)
	}
	if _, err := conn.Query("CREATE (:Probe)"); err != nil {
		t.Fatal(err)
	}
}

// Overlapping scopes (a second goroutine sharing the connection) share one
// arm: a scope that ends while another is running never lifts its refusal.
func TestReadOnlyOverlappingScopesKeepTheModeArmed(t *testing.T) {
	conn := openConn(t)
	inside := make(chan struct{})
	release := make(chan struct{})
	done := make(chan error, 1)
	go func() {
		done <- conn.ReadOnly(func() error {
			close(inside)
			<-release
			_, err := conn.Query("CREATE (:Probe)")
			return err
		})
	}()
	<-inside
	if err := conn.ReadOnly(func() error { return nil }); err != nil {
		t.Fatal(err)
	}
	close(release)
	var qe *relate.Error
	if err := <-done; !errors.As(err, &qe) || qe.Code != "Neo.ClientError.Statement.AccessMode" {
		t.Fatalf("the first scope must still refuse its write, got %v", err)
	}
	if _, err := conn.Query("CREATE (:Probe)"); err != nil {
		t.Fatalf("the mode must be restored after the last scope: %v", err)
	}
}

func TestSetNamespaceCaseInsensitive(t *testing.T) {
	conn := openConn(t)
	if err := conn.SetNamespace("SYSTEM"); err != nil {
		t.Fatal(err)
	}
	// The case-insensitive switch landed on system: a statement without
	// USE reports it as its resolved namespace.
	res, err := conn.Query("SHOW DATABASES")
	if err != nil {
		t.Fatal(err)
	}
	if res.Namespace != relate.NamespaceSystem {
		t.Fatalf("expected the system namespace, got %q", res.Namespace)
	}
	if err := conn.SetNamespace("Neo4j"); err != nil {
		t.Fatal(err)
	}
	if _, err := conn.Query("RETURN 1 AS n"); err != nil {
		t.Fatal(err)
	}
}

func TestExplainCreateReportsWriteWithoutExecuting(t *testing.T) {
	conn := openConn(t)
	res, err := conn.Query("EXPLAIN CREATE (n)")
	if err != nil {
		t.Fatal(err)
	}
	if res.QueryType != relate.QueryTypeWrite {
		t.Fatalf("EXPLAIN CREATE (n) QueryType: got %q, want %q", res.QueryType, relate.QueryTypeWrite)
	}
	check, err := conn.Query("MATCH (n) RETURN n")
	if err != nil {
		t.Fatal(err)
	}
	if len(check.Rows) != 0 {
		t.Fatalf("EXPLAIN must not execute: got %d rows", len(check.Rows))
	}
}

func TestClassifyAnswersTheTypeAsSentAndExecutesNothing(t *testing.T) {
	// ADR-0773's first invariant: a PROFILE-wrapped write classifies `w`
	// and leaves the graph untouched — the bare write too.
	conn := openConn(t)
	for _, src := range []string{"CREATE (n:Person)", "PROFILE CREATE (n:Person)"} {
		res, err := conn.Classify(src)
		if err != nil {
			t.Fatal(err)
		}
		if res.QueryType != relate.QueryTypeWrite {
			t.Fatalf("%s QueryType: got %q, want %q", src, res.QueryType, relate.QueryTypeWrite)
		}
		if !res.WriteRouted {
			t.Fatalf("%s WriteRouted: got false, want true", src)
		}
		if res.Plan == nil {
			t.Fatalf("%s: the plan rides the result", src)
		}
		if len(res.Rows) != 0 {
			t.Fatalf("%s: classification returns no rows, got %d", src, len(res.Rows))
		}
	}
	check, err := conn.Query("MATCH (n:Person) RETURN count(n) AS c")
	if err != nil {
		t.Fatal(err)
	}
	if check.Rows[0][0] != int64(0) {
		t.Fatalf("classification executed nothing: got %v", check.Rows[0][0])
	}
	// ADR-0937: dead writes and read-only LOAD CSV report QueryTypeRead
	// while keeping WriteRouted true; pure reads keep WriteRouted false.
	for _, src := range []string{
		"MATCH (n) WHERE false CREATE (:Zed)",
		"LOAD CSV FROM 'file:///x.csv' AS r RETURN r",
	} {
		res, err := conn.Classify(src)
		if err != nil {
			t.Fatal(err)
		}
		if res.QueryType != relate.QueryTypeRead || !res.WriteRouted {
			t.Fatalf("%s: got QueryType=%q WriteRouted=%v, want r / true", src, res.QueryType, res.WriteRouted)
		}
	}
	pureRead, err := conn.Classify("MATCH (n) RETURN n")
	if err != nil {
		t.Fatal(err)
	}
	if pureRead.QueryType != relate.QueryTypeRead || pureRead.WriteRouted {
		t.Fatalf("pure read: got QueryType=%q WriteRouted=%v, want r / false", pureRead.QueryType, pureRead.WriteRouted)
	}
}

func TestClassifySyntaxErrorEchoesTheStatementAsSent(t *testing.T) {
	// ADR-0773's second invariant: the caller's own echo, byte-identical
	// to the plain run's report, no injected EXPLAIN prefix.
	conn := openConn(t)
	_, classified := conn.Classify("MATCH (n RETURN n")
	_, ran := conn.Query("MATCH (n RETURN n")
	if classified == nil || ran == nil {
		t.Fatal("both forms must fail")
	}
	if classified.Error() != ran.Error() {
		t.Fatalf("classified %q, ran %q", classified.Error(), ran.Error())
	}
	if strings.Contains(classified.Error(), "EXPLAIN") {
		t.Fatalf("no injected prefix: %q", classified.Error())
	}
}

func TestClassifyBindsParameters(t *testing.T) {
	// ADR-0773's third invariant: parameters bound, so the
	// classification's plan is exactly the run's.
	conn := openConn(t)
	classified, err := conn.ClassifyParams("MATCH (n:Person {name: $name}) RETURN n", map[string]any{"name": "Ada"})
	if err != nil {
		t.Fatal(err)
	}
	if classified.QueryType != relate.QueryTypeRead {
		t.Fatalf("QueryType: got %q, want %q", classified.QueryType, relate.QueryTypeRead)
	}
	ran, err := conn.QueryParams("EXPLAIN MATCH (n:Person {name: $name}) RETURN n", map[string]any{"name": "Ada"})
	if err != nil {
		t.Fatal(err)
	}
	if classified.Plan == nil || ran.Plan == nil {
		t.Fatal("both plans ride their result")
	}
	// The plan document is a tree (uncomparable); reflect.DeepEqual pins
	// the whole document, statement text included.
	if !reflect.DeepEqual(classified.Plan, ran.Plan) {
		t.Fatalf("the classification's plan is the run's plan")
	}
}

func TestResultNamespaceResolvedVsSession(t *testing.T) {
	conn := openConn(t)
	routed, err := conn.Query("USE system SHOW DATABASES YIELD name RETURN name")
	if err != nil {
		t.Fatal(err)
	}
	if routed.Namespace != "system" {
		t.Fatalf("USE-routed statement Namespace: got %q, want %q", routed.Namespace, "system")
	}
	plain, err := conn.Query("RETURN 1 AS n")
	if err != nil {
		t.Fatal(err)
	}
	if plain.Namespace != "neo4j" {
		t.Fatalf("unrouted statement Namespace: got %q, want %q", plain.Namespace, "neo4j")
	}
}

func TestSetNamespaceInTransactionRefused(t *testing.T) {
	conn := openConn(t)
	if err := conn.Begin(); err != nil {
		t.Fatal(err)
	}
	defer conn.Rollback()
	err := conn.SetNamespace("system")
	if err == nil {
		t.Fatal("expected error for namespace change in transaction")
	}
	if !strings.HasSuffix(err.Error(), "Cannot change the namespace while a transaction is open.") {
		t.Fatalf("got %q", err.Error())
	}
}

func TestOpenReadOnly(t *testing.T) {
	db, err := relate.OpenReadOnly(":memory:")
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()
	conn, err := db.Connect()
	if err != nil {
		t.Fatal(err)
	}
	defer conn.Close()
	if _, err := conn.Query("RETURN 1 AS n"); err != nil {
		t.Fatal(err)
	}
	_, err = conn.Query("CREATE ()")
	if err == nil || !strings.Contains(err.Error(), "read-only") {
		t.Fatalf("got %v", err)
	}

	writable, err := relate.Open(":memory:")
	if err != nil {
		t.Fatal(err)
	}
	defer writable.Close()
	wconn, err := writable.Connect()
	if err != nil {
		t.Fatal(err)
	}
	defer wconn.Close()
	if _, err := wconn.Query("CREATE ()"); err != nil {
		t.Fatal(err)
	}
}

func TestNotifications(t *testing.T) {
	conn := openConn(t)

	// One :Person and one :City anchor the two disconnected patterns below.
	for _, stmt := range []string{"CREATE (:Person)", "CREATE (:City)"} {
		if _, err := conn.Query(stmt); err != nil {
			t.Fatal(err)
		}
	}

	// EXPLAIN derives the plan-time list (ADR-0363): two patterns that
	// share no node variable plan as a Cartesian product.
	res, err := conn.Query("EXPLAIN MATCH (a:Person), (b:City) RETURN a, b")
	if err != nil {
		t.Fatal(err)
	}
	if len(res.Notifications) != 1 {
		t.Fatalf("expected one CartesianProduct notification, got %#v", res.Notifications)
	}
	n := res.Notifications[0]
	if n.Code != "Neo.ClientNotification.Statement.CartesianProduct" {
		t.Fatalf("Code: got %q", n.Code)
	}
	if n.GQLStatus != "03N90" {
		t.Fatalf("GQLStatus: got %q", n.GQLStatus)
	}
	if n.Severity != "INFORMATION" {
		t.Fatalf("Severity: got %q", n.Severity)
	}
	if n.Category != "PERFORMANCE" {
		t.Fatalf("Category: got %q", n.Category)
	}
	if n.Title == "" || n.Description == "" || n.Remedy == "" {
		t.Fatalf("expected title, description and remedy, got %#v", n)
	}
	if n.OperatorID == nil {
		t.Fatal("expected an operator_id on the operator-scoped CartesianProduct entry")
	}

	// A plain run does no notification work: the list is present and empty.
	plain, err := conn.Query("RETURN 1 AS n")
	if err != nil {
		t.Fatal(err)
	}
	if plain.Notifications == nil {
		t.Fatal("Notifications must be a non-nil empty slice on a plain run")
	}
	if len(plain.Notifications) != 0 {
		t.Fatalf("expected no notifications, got %#v", plain.Notifications)
	}
}

// The mutation counters (ADR-0216, the counting per ADR-0309) ride every
// result: a write reports what it mutated, a read and an EXPLAIN (nothing
// executes) report all zeros — the canonical 11 are always present. Every
// case compares the whole Stats, so the counters it leaves at zero are
// pinned too.
func TestStats(t *testing.T) {
	conn := openConn(t)

	check := func(stmt string, want relate.Stats) {
		t.Helper()
		res, err := conn.Query(stmt)
		if err != nil {
			t.Fatal(err)
		}
		if got := res.Stats; got != want {
			t.Fatalf("%s stats: got %#v, want %#v", stmt, got, want)
		}
	}

	check("CREATE (p:Person {name: 'Ada'})-[:KNOWS]->(q:Person {name: 'Grace'})",
		relate.Stats{NodesCreated: 2, RelationshipsCreated: 1, PropertiesSet: 2, LabelsAdded: 2})

	check("MATCH (p:Person {name: 'Grace'}) SET p.name = 'Grace Hopper'",
		relate.Stats{PropertiesSet: 1})

	// The property removal counts as a property write; DETACH DELETE counts
	// the node delete and the relationship delete. No label is removed.
	check("MATCH (p:Person {name: 'Grace Hopper'}) REMOVE p.name DETACH DELETE p",
		relate.Stats{NodesDeleted: 1, RelationshipsDeleted: 1, PropertiesSet: 1})

	// A label removal counts per node (ADR-0309).
	check("MATCH (p:Person {name: 'Ada'}) REMOVE p:Person", relate.Stats{LabelsRemoved: 1})

	check("CREATE CONSTRAINT person_name FOR (p:Person) REQUIRE p.name IS UNIQUE",
		relate.Stats{ConstraintsAdded: 1})

	// A read reports all zeros, every counter present.
	check("MATCH (p:Person) RETURN p.name AS name", relate.Stats{})

	// EXPLAIN does not execute: the wrapped write's counters stay zero.
	check("EXPLAIN CREATE (n)", relate.Stats{})
}

// The structured plan document (LABS-418, ADR-0381): a typed
// relate.plan/v1 document on EXPLAIN/PROFILE, nil on a plain run, with
// each node's warnings carrying the engine's remedy-bearing notifications.
func TestPlanDocument(t *testing.T) {
	conn := openConn(t)

	for _, stmt := range []string{"CREATE (:Person)", "CREATE (:City)"} {
		if _, err := conn.Query(stmt); err != nil {
			t.Fatal(err)
		}
	}

	explained, err := conn.Query("EXPLAIN MATCH (p:Person) RETURN p")
	if err != nil {
		t.Fatal(err)
	}
	if explained.Plan == nil {
		t.Fatal("EXPLAIN carries a plan document")
	}
	if explained.Plan.Schema != "relate.plan/v1" {
		t.Fatalf("schema: got %q", explained.Plan.Schema)
	}
	if explained.Plan.Profiled {
		t.Fatal("EXPLAIN carries no runtime metrics")
	}
	if explained.Plan.Root.Operator != "ProduceResults" {
		t.Fatalf("root operator: got %q", explained.Plan.Root.Operator)
	}
	if explained.Plan.Root.Actual != nil {
		t.Fatalf("EXPLAIN carries no metrics: got %#v", explained.Plan.Root.Actual)
	}
	if !strings.HasPrefix(*explained.Plan.Statement, "MATCH (p:Person)") {
		t.Fatalf("statement: got %q", *explained.Plan.Statement)
	}

	profiled, err := conn.Query("PROFILE MATCH (p:Person) RETURN p")
	if err != nil {
		t.Fatal(err)
	}
	if !profiled.Plan.Profiled {
		t.Fatal("PROFILE carries runtime metrics")
	}
	scan := findNode(profiled.Plan.Root, "NodeByLabelScan")
	if scan == nil || scan.Actual == nil {
		t.Fatalf("expected a scanned operator with metrics, got %#v", profiled.Plan.Root)
	}
	if scan.Actual.NodeReads == 0 {
		t.Fatal("the scan reads the node store")
	}
	if scan.Actual.Start == nil || scan.Actual.Start.Reason == "" {
		t.Fatalf("the walk names its start: %#v", scan.Actual.Start)
	}

	// The cartesian MATCH's warning carries its remedy, joined per operator.
	warned, err := conn.Query("EXPLAIN MATCH (a:Person), (b:City) RETURN a, b")
	if err != nil {
		t.Fatal(err)
	}
	warnings := planWarnings(warned.Plan.Root)
	if len(warnings) != 1 {
		t.Fatalf("expected one warning, got %#v", warnings)
	}
	if warnings[0].Code != "Neo.ClientNotification.Statement.CartesianProduct" {
		t.Fatalf("code: got %q", warnings[0].Code)
	}
	if warnings[0].Remedy == "" {
		t.Fatal("the warning carries its remedy")
	}

	// A plain run carries nil, never an empty document.
	plain, err := conn.Query("RETURN 1 AS n")
	if err != nil {
		t.Fatal(err)
	}
	if plain.Plan != nil {
		t.Fatalf("a plain run carries no plan: got %#v", plain.Plan)
	}
}

// TestPlanActualRowsCounted pins the present case of an operator's Rows: a
// scan the engine counted reports a pointer to its rows (ADR-0866).
func TestPlanActualRowsCounted(t *testing.T) {
	conn := openConn(t)
	if _, err := conn.Query("CREATE (:Person), (:Person)"); err != nil {
		t.Fatal(err)
	}
	profiled, err := conn.Query("PROFILE MATCH (p:Person) RETURN p")
	if err != nil {
		t.Fatal(err)
	}
	scan := findNode(profiled.Plan.Root, "NodeByLabelScan")
	if scan == nil || scan.Actual == nil || scan.Actual.Rows == nil {
		t.Fatalf("a counted operator reports its rows: %#v", profiled.Plan.Root)
	}
	if *scan.Actual.Rows != 2 {
		t.Fatalf("the scan counted two nodes: got %d", *scan.Actual.Rows)
	}
}

// TestPlanActualRowsZero pins the zero case: a scan that counted no rows
// reports a present Rows of zero, never nil (ADR-0866: absent means the
// engine did not count).
func TestPlanActualRowsZero(t *testing.T) {
	conn := openConn(t)
	profiled, err := conn.Query("PROFILE MATCH (p:Nobody) RETURN p")
	if err != nil {
		t.Fatal(err)
	}
	scan := findNode(profiled.Plan.Root, "NodeByLabelScan")
	if scan == nil || scan.Actual == nil || scan.Actual.Rows == nil {
		t.Fatalf("a scan that counted zero rows still reports Rows: %#v", profiled.Plan.Root)
	}
	if *scan.Actual.Rows != 0 {
		t.Fatalf("the scan counted no nodes: got %d", *scan.Actual.Rows)
	}
}

// TestPlanActualRowsAbsentWhenUncounted pins the absent case: an existence
// probe stops at the first match and cannot count the rows it matched, so
// the operator's Rows is nil, not the folded row (ADR-0866).
func TestPlanActualRowsAbsentWhenUncounted(t *testing.T) {
	conn := openConn(t)
	if _, err := conn.Query("CREATE (:Q)-[:R]->(:Q)"); err != nil {
		t.Fatal(err)
	}
	probed, err := conn.Query("PROFILE MATCH (a:Q)-[:R]->(b:Q) RETURN count(DISTINCT b) > 0 AS any")
	if err != nil {
		t.Fatal(err)
	}
	if !hasUncountedOperator(probed.Plan.Root) {
		t.Fatalf("an uncounted operator leaves Rows nil: %#v", probed.Plan.Root)
	}
}

// hasUncountedOperator reports whether any profiled operator in the tree
// carries metrics with no Rows.
func hasUncountedOperator(node relate.PlanNode) bool {
	if node.Actual != nil && node.Actual.Rows == nil {
		return true
	}
	for _, child := range node.Children {
		if hasUncountedOperator(child) {
			return true
		}
	}
	return false
}

// findNode returns the first operator with the given name, pre-order.
func findNode(node relate.PlanNode, operator string) *relate.PlanNode {
	if node.Operator == operator {
		return &node
	}
	for _, child := range node.Children {
		if found := findNode(child, operator); found != nil {
			return found
		}
	}
	return nil
}

// planWarnings collects every node's warnings from a plan document, pre-order.
func planWarnings(node relate.PlanNode) []relate.Notification {
	out := append([]relate.Notification{}, node.Warnings...)
	for _, child := range node.Children {
		out = append(out, planWarnings(child)...)
	}
	return out
}

// TestCreateOmitsNullProperty pins the engine contract the loadtest loaders
// rely on: a null map value (nil, including a nil pointer) creates no
// property on CREATE. keys() distinguishes omission from a stored null.
func TestCreateOmitsNullProperty(t *testing.T) {
	conn := openConn(t)
	rows := []map[string]any{
		{"id": "dated", "until": "2020-06-01"},
		{"id": "open", "until": nil},
	}
	if _, err := conn.QueryParams("UNWIND $rows AS r CREATE (:Grant {id: r.id, until: date(r.until)})", map[string]any{"rows": rows}); err != nil {
		t.Fatal(err)
	}
	res, err := conn.Query("MATCH (g:Grant) RETURN g.id AS id, size(keys(g)) AS keys ORDER BY g.id")
	if err != nil {
		t.Fatal(err)
	}
	if len(res.Rows) != 2 {
		t.Fatalf("rows: %+v", res.Rows)
	}
	if got := res.Rows[0][1]; got != int64(2) {
		t.Fatalf("dated grant should carry id+until, got %v", got)
	}
	if got := res.Rows[1][1]; got != int64(1) {
		t.Fatalf("open grant should carry only id (null property omitted), got %v", got)
	}
}
