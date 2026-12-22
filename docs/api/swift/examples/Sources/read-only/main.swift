import Relate

let db = try Database.inMemory()
let conn = try db.connect()

// Run a stored user statement read-only on the connection the application
// also writes with (ADR-0887). The write is refused at admission, before
// any work, with the AccessMode code.
do {
    _ = try conn.withReadOnly { () throws(RelateError) in
        try conn.query("CREATE (:Probe {k: 1})")
    }
    preconditionFailure("expected the AccessMode refusal")
} catch {
    precondition(error.engineError?.code == "Neo.ClientError.Statement.AccessMode")
}

// Reads run in the scope, and the mode is restored afterwards: the
// connection writes again.
let one = try conn.withReadOnly { () throws(RelateError) in
    try conn.query("RETURN 1 AS n").scalar()
}
precondition(one == 1)
try conn.query("CREATE (:Probe {k: 1})")
print("read-only scope refused the write; the connection writes again")
