// Statement classification without execution (ADR-0773): classify plans
// the statement as sent — parameters bound, nothing executed — and
// answers the EXPLAIN run's result: queryType, plan and notifications,
// no rows.
import Relate

let conn = try Database.inMemory().connect()

// A PROFILE-wrapped write classifies .write and never executes — the
// bare write too.
for src in ["CREATE (n:Person)", "PROFILE CREATE (n:Person)"] {
    let classified = try conn.classify(src)
    print(src, "->", classified.queryType, "plan:", classified.plan != nil)
    precondition(classified.queryType == .write)
    precondition(classified.plan != nil && classified.rows.isEmpty)
}
let count = try conn.query("MATCH (n:Person) RETURN count(n) AS c")
let persons = try count.scalar(as: Int.self)
precondition(persons == 0, "classification executed nothing")

// A read classifies .read and carries the plan-time notifications.
let read = try conn.classify("MATCH (a:Person), (b:City) RETURN a, b")
precondition(read.queryType == .read)
precondition(read.notifications.contains { $0.code.hasSuffix("CartesianProduct") })

// A syntax error throws the same text query throws — the caller's own
// statement, no EXPLAIN prefix injected.
func errorMessage(of body: () throws -> Void) -> String {
    do {
        try body()
    } catch let error as RelateError {
        return error.message
    } catch {
        fatalError("a statement failure is a RelateError")
    }
    fatalError("a syntax error must throw")
}
let classified = errorMessage { _ = try conn.classify("MATCH (n RETURN n") }
let ran = errorMessage { _ = try conn.query("MATCH (n RETURN n") }
precondition(classified == ran, "the plain run's own text")
precondition(!classified.contains("EXPLAIN"), "no injected prefix")

// Parameters bind, so the classification's plan is exactly the run's.
let withParams = try conn.classify("MATCH (n:Person {name: $name}) RETURN n", ["name": "Ada"])
let ranPlan = try conn.query("EXPLAIN MATCH (n:Person {name: $name}) RETURN n", ["name": "Ada"])
precondition(withParams.queryType == .read)
precondition(withParams.plan == ranPlan.plan, "the classification's plan is the run's plan")

print("classify ok")
