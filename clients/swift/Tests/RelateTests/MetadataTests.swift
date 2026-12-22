import Foundation
import Testing

@testable import Relate

/// A raw-value type whose conversion echoes the raw value it was offered.
private enum HostileRawValue: String, CypherValueConvertible {
    case calm
}

/// A raw-value type decoded by Foundation, whose error quotes the raw value.
private enum HostileDecodable: String, Decodable {
    case calm
}

@Suite struct MetadataTests {
    let conn = try! Database.inMemory().connect()

    @Test func queryTypeAndStats() throws {
        let w = try conn.query("CREATE (:A {x: 1}), (:A)")
        #expect(w.queryType == .write)
        #expect(w.stats.nodesCreated == 2 && w.stats.propertiesSet == 1 && w.stats.labelsAdded == 2)
        let r = try conn.query("MATCH (n:A) RETURN count(n) AS c")
        #expect(r.queryType == .read)
        #expect(try r.scalar() == 2)
        #expect(r.notifications.isEmpty && r.plan == nil && r.elapsedMs >= 0)
        #expect(try conn.query("CREATE (n:B) RETURN n").queryType == .readWrite)
        #expect(try conn.query("CREATE INDEX FOR (n:A) ON (n.x)").queryType == .schema)
    }

    @Test func metadataVocabulariesRefuseUnknownValues() throws {
        // The closed vocabularies (ADR-0162, ADR-0117): every listed value
        // decodes, anything else is an ABI contract violation.
        for raw in ["r", "w", "rw", "s"] { _ = try QueryType.decode(raw) }
        for raw in ["neo4j", "system"] { _ = try DatabaseNamespace.decode(raw) }
        for bad in ["", "R", "x", "read"] {
            #expect(throws: RelateError.self) { try QueryType.decode(bad) }
        }
        // A hidden namespace's name (ADR-0830) is as unknown as any other.
        for bad in ["", "Neo4j", "other", "system_ontologies"] {
            #expect(throws: RelateError.self) { try DatabaseNamespace.decode(bad) }
        }
        do {
            _ = try QueryType.decode("x")
        } catch {
            #expect(error.message.contains("ABI contract violated: query type 'x'"))
        }
    }

    private func notifications(severity: String, category: String) -> String {
        """
        [{"code":"c","gql_status":"03N90","severity":\(severity),"category":\(category),\
        "title":"t","description":"d","remedy":"r"}]
        """
    }

    @Test func notificationVocabulariesAreClosed() throws {
        // ADR-0363: severity and category are closed, like query type and
        // namespace — every listed value decodes typed, anything else (and a
        // missing or null key) is refused naming the key and the value.
        let sevs: [String: NotificationSeverity] = ["INFORMATION": .information, "WARNING": .warning]
        let cats: [String: NotificationCategory] = [
            "PERFORMANCE": .performance, "UNRECOGNIZED": .unrecognized,
            "DEPRECATION": .deprecation, "SCHEMA": .schema, "HINT": .hint,
        ]
        for (sev, wantSev) in sevs {
            for (cat, wantCat) in cats {
                let json = notifications(severity: "\"\(sev)\"", category: "\"\(cat)\"")
                let n = try decodeMetadata([QueryNotification].self, json, what: "notifications")
                #expect(n.count == 1 && n[0].severity == wantSev && n[0].category == wantCat)
            }
        }
        for bad in ["", "warning", "ERROR"] {
            do {
                _ = try decodeMetadata(
                    [QueryNotification].self, notifications(severity: "\"\(bad)\"", category: "\"HINT\""),
                    what: "notifications")
                Issue.record("severity '\(bad)' decoded")
            } catch {
                #expect(error.message.contains("unknown severity '\(bad)'"))
            }
            do {
                _ = try decodeMetadata(
                    [QueryNotification].self, notifications(severity: "\"WARNING\"", category: "\"\(bad)\""),
                    what: "notifications")
                Issue.record("category '\(bad)' decoded")
            } catch {
                #expect(error.message.contains("unknown category '\(bad)'"))
            }
        }
        for json in [
            notifications(severity: "null", category: "\"HINT\""),
            notifications(severity: "7", category: "\"HINT\""),
            #"[{"code":"c","gql_status":"g","category":"HINT","title":"t","description":"d","remedy":"r"}]"#,
        ] {
            #expect(throws: RelateError.self) {
                try decodeMetadata([QueryNotification].self, json, what: "notifications")
            }
        }
    }

    @Test func refusalsSanitizeEchoedWireValues() throws {
        // CWE-117: an untrusted wire value echoed into an error message has
        // its control and non-printable characters escaped and is bounded
        // (64 for a value, 256 for a payload), like the Java and Go clients.
        let hostile = "INFO\r\nFAKE LOG '\\x\u{2028}\u{202E}\u{0}"
        func assertSanitized(_ message: String) {
            for scalar in message.unicodeScalars {
                #expect(scalar.value >= 0x20 && scalar.value != 0x7f
                    && scalar.value != 0x2028 && scalar.value != 0x202E)
            }
        }
        do {
            _ = try QueryType.decode(hostile)
            Issue.record("hostile query type decoded")
        } catch {
            assertSanitized(error.message)
            #expect(error.message.contains("\\u000d\\u000a") && error.message.contains("\\u2028"))
            #expect(error.message.contains("\\u0027") && error.message.contains("\\u005c"))
        }
        do {
            _ = try DatabaseNamespace.decode(hostile)
            Issue.record("hostile namespace decoded")
        } catch {
            assertSanitized(error.message)
        }
        // A result mismatch names a column, a map key and sometimes the
        // value itself, all of which come from the engine's result.
        let record = Record(
            index: ColumnIndex([hostile]), values: [.map([hostile: .string(hostile)])])
        let nested = try resultMismatch { _ = try record.get(hostile, as: [String: Int].self) }
        let absent = try resultMismatch { _ = try record.get("absent", as: Int.self) }
        let raw = try resultMismatch { _ = try HostileRawValue(cypherValue: .string(hostile)) }
        let decoded = try resultMismatch {
            _ = try CypherValueDecoder().decode(HostileDecodable.self, from: .string(hostile))
        }
        // The fields hold the strings as they are; only the message is sanitized.
        #expect(nested.path == [hostile, hostile])
        #expect(absent.path == ["absent"])
        #expect(raw.reason?.contains(hostile) == true && decoded.reason?.contains(hostile) == true)
        for mismatch in [nested, absent, raw, decoded] {
            assertSanitized(mismatch.message)
            #expect(mismatch.message.contains("\\u000d\\u000a"))
            #expect(RelateError.unexpectedResult(mismatch).message == mismatch.message)
        }
        let jsonHostile = "INFO\\r\\nFAKE\\u2028\\u0000"
        do {
            _ = try decodeMetadata(
                [QueryNotification].self, notifications(severity: "\"\(jsonHostile)\"", category: "\"HINT\""),
                what: "notifications")
            Issue.record("hostile severity decoded")
        } catch {
            assertSanitized(error.message)
            #expect(error.message.contains("unknown severity"))
        }
        do {
            _ = try DatabaseNamespace.decode(String(repeating: "a", count: 500))
            Issue.record("long namespace decoded")
        } catch {
            #expect(error.message.contains("...(truncated)"))
            #expect(!error.message.contains(String(repeating: "a", count: 65)))
        }
        // An unknown error stage and a non-shape error payload echo sanitized too.
        // The hostile stage rides a shape carrying every required key (ADR-0745's
        // `kind` included) so the decode reaches the stage, the payload the test
        // means to exercise.
        let stage = "{\"code\":\"c\",\"gql_status\":\"g\",\"stage\":\"x\\u000ay\",\"retryable\":false,\"kind\":\"k\",\"message\":\"m\"}"
        let err = stage.withCString { engineError(from: $0, what: "error") }
        assertSanitized(err.message)
        #expect(err.message.contains("unknown error stage"))
        let big = "{" + String(repeating: "z", count: 600)
        let bigErr = big.withCString { engineError(from: $0, what: "error") }
        #expect(!bigErr.message.contains(String(repeating: "z", count: 300)))
        #expect(bigErr.message.contains("...(truncated)"))
    }

    @Test func phaseTimingSplit() throws {
        // ADR-0491: the elapsed total splits into three always-on, disjoint
        // sub-windows whose sum never exceeds the total (the inter-stage
        // gaps stay in the total alone).
        let r = try conn.query("MATCH (n:A) RETURN count(n) AS c")
        #expect(r.parseMs >= 0 && r.planMs >= 0 && r.executeMs >= 0)
        #expect(r.parseMs + r.planMs + r.executeMs <= r.elapsedMs)
        // An EXPLAIN statement's execute window is the plan render, not a
        // dispatch — the split rides it the same way.
        let e = try conn.query("EXPLAIN MATCH (n:A) RETURN n")
        #expect(e.parseMs + e.planMs + e.executeMs <= e.elapsedMs)
    }

    @Test func namespaceRouting() throws {
        #expect(try conn.query("RETURN 1").namespace == .neo4j)
        #expect(try conn.query("USE system SHOW DATABASES YIELD name RETURN name").namespace == .system)
        #expect(try conn.query("RETURN 1").namespace == .neo4j)
        try conn.setNamespace(.system)
        #expect(try conn.query("SHOW DATABASES").namespace == .system)
        let sys = try conn.database.connect(namespace: .system)
        #expect(try sys.query("SHOW DATABASES").namespace == .system)
        // The engine owns the vocabulary: a name outside it is refused at
        // the crossing both typed entry points share.
        #expect(throws: RelateError.self) { try conn.database.connect(namespaceNamed: "nope") }
        #expect(throws: RelateError.self) { try conn.setNamespace(named: "nope") }
        // The typed forms name the same namespaces.
        let typed = try conn.database.connect(namespace: .system)
        #expect(try typed.query("SHOW DEFAULT DATABASE").namespace == .system)
        try typed.setNamespace(.neo4j)
        #expect(try typed.query("RETURN 1").namespace == .neo4j)
    }

    /// ADR-0692: a statement past the connection's budget throws the
    /// client-configuration timeout, the connection stays usable, and `nil`
    /// clears the bound.
    @Test func statementTimeoutCancelsAndClears() throws {
        let timed = try conn.database.connect()
        try timed.setStatementTimeout(.milliseconds(200))
        let error = try #require(throws: RelateError.self) {
            try timed.query("UNWIND range(1, 2000000000) AS x RETURN count(x) AS n")
        }
        #expect(
            error.engineError?.code
                == "Neo.ClientError.Transaction.TransactionTimedOutClientConfiguration")
        #expect(error.engineError?.message.contains("query timed out after 200ms") == true)
        try timed.setStatementTimeout(nil)
        #expect(try timed.query("RETURN 1 AS n").scalar() == 1)
        #expect(throws: RelateError.self) { try timed.setStatementTimeout(.seconds(-1)) }
        #expect(throws: RelateError.self) { try timed.setStatementTimeout(.milliseconds(-100)) }
        #expect(throws: RelateError.self) { try timed.setStatementTimeout(.seconds(Int64.max)) }
    }

    /// ADR-0887: `withReadOnly` refuses a write at admission with the
    /// AccessMode code, reads run, the mode is restored (also after the body
    /// throws), a transaction inside the scope is read-only, and a nested
    /// scope restores the outer read mode.
    @Test func withReadOnlyRefusesWritesAndRestores() throws {
        let c = try conn.database.connect()
        let refusal = try #require(throws: RelateError.self) {
            try c.withReadOnly { () throws(RelateError) in
                try c.query("CREATE (:Probe {k: 1})")
            }
        }
        #expect(refusal.engineError?.code == "Neo.ClientError.Statement.AccessMode")
        let one = try c.withReadOnly { () throws(RelateError) in try c.query("RETURN 1 AS n").scalar() }
        #expect(one == 1)
        // The mode is restored: the connection writes again, nothing leaked.
        try c.query("CREATE (:Probe {k: 1})")
        #expect(try c.query("MATCH (n:Probe) RETURN count(n) AS n").scalar() == 1)

        // A transaction inside the scope is read-only.
        try c.withReadOnly { () throws(RelateError) in
            try c.begin()
            #expect(throws: RelateError.self) { try c.query("CREATE (:Probe)") }
            try c.rollback()
            // A nested scope restores the outer read mode, not write.
            try c.withReadOnly { () throws(RelateError) in _ = try c.query("RETURN 1 AS n") }
            #expect(throws: RelateError.self) { try c.query("CREATE (:Probe)") }
        }
        try c.query("CREATE (:Probe)")

        // The body's error propagates and the mode is still restored.
        #expect(throws: RelateError.self) {
            try c.withReadOnly { () throws(RelateError) in
                throw RelateError.invalidParameter("boom")
            }
        }
        try c.query("CREATE (:Probe)")
    }

    @Test func explainAndProfileCarryAPlan() throws {
        let e = try conn.query("EXPLAIN CREATE (n)")
        #expect(e.queryType == .write)
        let plan = try #require(e.plan)
        #expect(plan.schema == "relate.plan/v1" && !plan.profiled && plan.root.actual == nil)
        #expect(try conn.query("MATCH (n) RETURN count(n) AS c").scalar() == 0)
        let p = try #require(try conn.query("PROFILE MATCH (n) RETURN n").plan)
        #expect(p.profiled && p.root.actual != nil)
    }

    @Test func profileLeavesTheRowsOfAnUncountedOperatorNil() throws {
        _ = try conn.query("CREATE (:Q)-[:R]->(:Q)")
        let probe = try #require(
            try conn.query("PROFILE MATCH (a:Q)-[:R]->(b:Q) RETURN count(DISTINCT b) > 0 AS any").plan)
        func uncounted(_ node: PlanNode) -> Bool {
            if let actual = node.actual, actual.rows == nil { return true }
            return node.children.contains(where: uncounted)
        }
        // An existence probe stops at the first match, so the rows it matched
        // are unknown: nil, never the folded row (ADR-0866).
        #expect(uncounted(probe.root))
    }
}
