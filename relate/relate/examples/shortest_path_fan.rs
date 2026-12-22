use relate::{Database, KernelRung, PlanNode};

fn find_shortest_route(node: &PlanNode) -> Option<&PlanNode> {
    if node.metrics.as_ref().and_then(|m| m.kernel) == Some(KernelRung::ShortestRoute) {
        return Some(node);
    }
    node.children.iter().find_map(find_shortest_route)
}

fn main() -> relate::Result<()> {
    let db = Database::open(":memory:")?;
    let mut conn = db.connect()?;
    conn.query(
        "CREATE (p1:Prompt {id: 1}), (p2:Prompt {id: 2}), \
                (a:Node {id: 3}), (b:Node {id: 4}), (c:Node {id: 5}) \
         CREATE (p1)-[:R]->(a)-[:R]->(b)-[:R]->(c), (p2)-[:R]->(b)",
    )?;

    // Single-MATCH fan spelling: one BFS fan per :Prompt source.
    let fan = conn.query(
        "MATCH path = shortestPath((p:Prompt)-[*1..3]-(n)) \
         WHERE n <> p \
         RETURN p.id AS src, n.id AS dst, length(path) AS hops \
         ORDER BY src, dst",
    )?;
    // Two-MATCH pair spelling: same answers, but builds a Cartesian product.
    let pair = conn.query(
        "MATCH (p:Prompt), (n) \
         WHERE n <> p \
         MATCH path = shortestPath((p)-[*1..3]-(n)) \
         RETURN p.id AS src, n.id AS dst, length(path) AS hops \
         ORDER BY src, dst",
    )?;
    assert_eq!(fan.rows, pair.rows);
    assert_eq!(fan.rows.len(), 8);

    // PROFILE confirms the fan route runs on ShortestRoute with one read per source.
    let profiled = conn.query(
        "PROFILE MATCH path = shortestPath((p:Prompt)-[*1..3]-(n)) \
         WHERE n <> p \
         RETURN path",
    )?;
    let root = profiled.plan_root().expect("PROFILE attaches a plan tree");
    let op = find_shortest_route(root).expect("fan spelling runs on KernelRung::ShortestRoute");
    let reads = op.metrics.as_ref().expect("operator metrics").reads;
    assert_eq!(
        reads.node_reads, 2,
        "fan route reads only the 2 :Prompt sources, not 2*5 pairs"
    );
    println!("fan shortest-path pairs: {}", fan.rows.len());
    Ok(())
}
