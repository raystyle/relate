import Foundation
import Testing

@testable import Relate

/// `Connection.classify` (ADR-0773): the statement planned as sent, never
/// executed — the three invariants every client surface pins.
@Suite struct ClassifyTests {
    let conn = try! Database.inMemory().connect()

    @Test func profileWriteAnswersWriteAndCreatesNothing() throws {
        // Invariant 1: a PROFILE-wrapped write classifies `w` and leaves
        // the graph untouched — the bare write too.
        for src in ["CREATE (n:Person)", "PROFILE CREATE (n:Person)"] {
            let classified = try conn.classify(src)
            #expect(classified.queryType == .write)
            #expect(classified.writeRouted)
            #expect(classified.plan != nil, "the plan rides the result")
            #expect(classified.rows.isEmpty, "classification returns no rows")
        }
        #expect(try countNodes("Person", in: conn) == 0, "classification executed nothing")
        // ADR-0937: dead writes and read-only LOAD CSV report .read with
        // writeRouted == true; pure reads keep writeRouted == false.
        for src in [
            "MATCH (n) WHERE false CREATE (:Zed)",
            "LOAD CSV FROM 'file:///x.csv' AS r RETURN r",
        ] {
            let classified = try conn.classify(src)
            #expect(classified.queryType == .read)
            #expect(classified.writeRouted)
        }
        let pureRead = try conn.classify("MATCH (n) RETURN n")
        #expect(pureRead.queryType == .read)
        #expect(!pureRead.writeRouted)
    }

    @Test func syntaxErrorEchoesTheStatementAsSent() throws {
        // Invariant 2: the caller's own echo, byte-identical to the plain
        // run's report, no injected EXPLAIN prefix.
        let classified = try engineMessage { _ = try conn.classify("MATCH (n RETURN n") }
        let ran = try engineMessage { _ = try conn.query("MATCH (n RETURN n") }
        #expect(classified == ran, "the plain run's own text")
        #expect(!classified.contains("EXPLAIN"), "no injected prefix")
    }

    @Test func parametersBindSoThePlanIsTheRuns() throws {
        // Invariant 3: parameters bound, so the classification's plan is
        // exactly the run's.
        let classified = try conn.classify(
            "MATCH (n:Person {name: $name}) RETURN n", ["name": "Ada"])
        #expect(classified.queryType == .read)
        let ran = try conn.query(
            "EXPLAIN MATCH (n:Person {name: $name}) RETURN n", ["name": "Ada"])
        // Unwrap both sides: an optional-to-optional comparison passes
        // vacuously when both are nil — exactly the broken-ABI state.
        let classifiedPlan = try #require(classified.plan, "classify returns the plan")
        let ranPlan = try #require(ran.plan, "EXPLAIN returns the plan")
        #expect(classifiedPlan == ranPlan, "the classification's plan is the run's plan")
    }
}
