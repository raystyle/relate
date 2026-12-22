# Shortest-path fan example

Run with `cargo run -p relate --example shortest_path_fan`.

Demonstrates the single-`MATCH` **fan spelling** for all-pairs shortest-path
queries (`MATCH path = shortestPath((p:Prompt)-[*1..3]-(n)) WHERE n <> p`)
described in [the shortest-paths guide](../../../guides/shortest-paths.md):

- seeds a small graph with two `:Prompt` sources and three `:Node` targets,
- verifies identical `(src, dst, hops)` answers against the two-`MATCH`
  cross-product-then-pair spelling, and
- inspects `PROFILE` on the fan query to assert that `KernelRung::ShortestRoute`
  served it with `node_reads == 2` (one read per source, not per pair).
