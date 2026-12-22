//! Graph builders: the hub-and-fan, range-start, layered and star
//! fixtures, the `build` pair, the person fixture, and the name-keyed
//! `Builder`.
use std::collections::BTreeMap;

use relate_core::{NodeId, RelId, Value};

use crate::graph::Graph;
use crate::test_support::map;

/// The hub-and-fan graph with plain `E` rels (the pushdown shapes).
pub(crate) fn hub_out(degree: i64) -> Graph {
    hub_fan(degree, false)
}

/// `hub_out` plus the `ts = i` relationship property the ordered cap's
/// shapes read.
pub(crate) fn hub_ts_out(degree: i64) -> Graph {
    hub_fan(degree, true)
}

/// The fan-in shape the LIMIT-cap tests read: `degree` `:A` starts, each
/// one `R` hop from a single shared `:B` hub. One definition, so the
/// routed and GPM halves of the cap charge are pinned against the same
/// graph rather than two hand-kept copies.
pub(crate) fn fan_in(degree: usize) -> Graph {
    let a: &[&str] = &["A"];
    let b: &[&str] = &["B"];
    let mut labels = vec![a; degree];
    labels.push(b);
    let rels: Vec<(usize, usize, &str)> = (0..degree).map(|i| (i, degree, "R")).collect();
    build(&labels, &rels).graph
}

/// The pushdown/limit-cap tests' hub-and-fan graph: a hub `(:A {id: 0})`
/// with `degree` `(:B {k: i})` leaves on `E` rels. `rel_ts` adds the
/// `ts = i` relationship property the ordered cap's shapes read — the
/// one fact `hub_ts_out` ever had over `hub_out` (one builder, not two
/// per-file copies).
fn hub_fan(degree: i64, rel_ts: bool) -> Graph {
    let g = Graph::default();
    g.begin_write().unwrap();
    let hub = g
        .create_node(
            vec!["A".into()],
            BTreeMap::from([("id".into(), Value::Int(0))]),
        )
        .unwrap();
    for i in 0..degree {
        let n = g
            .create_node(
                vec!["B".into()],
                BTreeMap::from([("k".into(), Value::Int(i))]),
            )
            .unwrap();
        let props = if rel_ts {
            BTreeMap::from([("ts".into(), Value::Int(i))])
        } else {
            BTreeMap::new()
        };
        g.create_rel(hub, n, "E".into(), props).unwrap();
    }
    g.commit_write();
    g
}

/// The ADR-0486 range-start fixture: 20 `P` nodes, `values.len()` `Q`
/// nodes each carrying `prop = values[i]`, and one `LINKS` rel from
/// `P[i % 20]` to `Q[i]`. One pattern over it —
/// `(p:P)-[:LINKS]->(q:Q) WHERE q.<prop> < <bound>` with a bound the
/// first few values satisfy — prices the `Q` side at its range window
/// and the `P` side at its degree-scaled label scan, which only the
/// ladder's range level separates: at label rows alone both sides scale
/// to the rel count (a tie that keeps the written `P` start), so the
/// start displaces onto `Q` exactly when the window is priced. Every
/// `Q` has exactly one rel, so each window candidate walks one hop.
pub(crate) fn range_start_graph(prop: &str, values: &[Value]) -> Graph {
    let g = Graph::default();
    g.begin_write().unwrap();
    let ps: Vec<_> = (0..20)
        .map(|_| g.create_node(vec!["P".into()], BTreeMap::new()).unwrap())
        .collect();
    for (i, value) in values.iter().enumerate() {
        let q = g
            .create_node(
                vec!["Q".into()],
                BTreeMap::from([(prop.to_string(), value.clone())]),
            )
            .unwrap();
        g.create_rel(ps[i % ps.len()], q, "LINKS".into(), BTreeMap::new())
            .unwrap();
    }
    g.commit_write();
    g
}

/// A layered graph: `layers + 1` layers of `width` nodes, every node of
/// one layer linked `R` to every node of the next — `width^k` walks of
/// length `k` from any layer-0 seed, the count shapes' fan substrate.
/// One definition shared by the frontier count suite and the kernel
/// ratio guard.
pub(crate) fn layered(layers: usize, width: usize) -> Graph {
    let labels = vec![&["N"][..]; (layers + 1) * width];
    let mut rels = Vec::with_capacity(layers * width * width);
    for layer in 0..layers {
        for from in 0..width {
            for to in 0..width {
                rels.push((layer * width + from, (layer + 1) * width + to, "R"));
            }
        }
    }
    build(&labels, &rels).graph
}

/// The shared-terminal star: `hubs` `:H` nodes, each reaching the same
/// `terminals` `:T` nodes by both `A` and `B` — the hub-star kernel's
/// per-hub combination shape. One definition shared by the footprint
/// suite and the kernel ratio guard.
pub(crate) fn star(hubs: usize, terminals: usize) -> Graph {
    let mut labels = vec![&["H"][..]; hubs];
    labels.extend(vec![&["T"][..]; terminals]);
    let mut rels = Vec::with_capacity(hubs * terminals * 2);
    for hub in 0..hubs {
        for terminal in 0..terminals {
            rels.push((hub, hubs + terminal, "A"));
            rels.push((hub, hubs + terminal, "B"));
        }
    }
    build(&labels, &rels).graph
}

/// A built graph and its node and relationship ids, by index.
pub(crate) struct Built {
    pub graph: Graph,
    pub nodes: Vec<NodeId>,
    pub rels: Vec<RelId>,
}

/// Nodes `0..labels.len()` with `id: i` and the labels `labels[i]`, and
/// relationships `(from, to, type)` between node indexes with `k` = their
/// index.
pub(crate) fn build(labels: &[&[&str]], rels: &[(usize, usize, &str)]) -> Built {
    let graph = Graph::default();
    graph.begin_write().unwrap();
    let nodes: Vec<NodeId> = labels
        .iter()
        .enumerate()
        .map(|(i, labels)| {
            let labels = labels.iter().map(|l| l.to_string()).collect();
            let props = BTreeMap::from([("id".to_string(), Value::Int(i as i64))]);
            graph.create_node(labels, props).unwrap()
        })
        .collect();
    let rels = rels
        .iter()
        .enumerate()
        .map(|(k, &(a, b, t))| {
            let props = BTreeMap::from([("k".to_string(), Value::Int(k as i64))]);
            graph
                .create_rel(nodes[a], nodes[b], t.into(), props)
                .unwrap()
        })
        .collect();
    graph.commit_write();
    Built { graph, nodes, rels }
}

/// The ring `i -> i+1` with the chord `i -> i+7` over `total` nodes.
fn ring_rels(total: usize) -> Vec<(usize, usize, &'static str)> {
    (0..total)
        .flat_map(|i| [(i, (i + 1) % total, "E"), (i, (i + 7) % total, "E")])
        .collect()
}

/// `total` nodes on a ring (`i -> i+1`) with a chord (`i -> i+7`): nodes
/// matching `is_p` carry `:P`, the rest `:N`. Ids are the indexes.
pub(crate) fn ring_labelled(total: usize, is_p: impl Fn(usize) -> bool) -> Built {
    let labels: Vec<&[&str]> = (0..total)
        .map(|i| if is_p(i) { &["P"][..] } else { &["N"][..] })
        .collect();
    build(&labels, &ring_rels(total))
}

/// `n` nodes on a ring (`i -> i+1`) with a chord (`i -> i+7`); every fifth
/// node is a `:P`, the rest `:N`. Ids are the indexes.
pub(crate) fn ring(n: usize) -> Built {
    ring_labelled(n, |i| i % 5 == 0)
}

/// Builds a graph in one write, keyed by the names tests give its nodes.
pub(crate) struct Builder(Graph);

impl Builder {
    pub(crate) fn new() -> Self {
        let g = Graph::default();
        g.begin_write().unwrap();
        Self(g)
    }

    /// A node with `labels` and its name as `id`.
    pub(crate) fn node(&self, id: &str, labels: &[&str]) -> NodeId {
        self.prop_node(id, labels, &[])
    }

    /// A node with `labels`, its name as `id`, and extra properties.
    pub(crate) fn prop_node(&self, id: &str, labels: &[&str], props: &[(&str, Value)]) -> NodeId {
        let mut properties = map(props);
        properties.insert("id".into(), Value::String(id.into()));
        self.create(labels, properties)
    }

    /// A node with `labels` and no properties.
    pub(crate) fn anon(&self, labels: &[&str]) -> NodeId {
        self.create(labels, BTreeMap::new())
    }

    fn create(&self, labels: &[&str], props: BTreeMap<String, Value>) -> NodeId {
        let labels = labels.iter().map(|l| l.to_string()).collect();
        self.0.create_node(labels, props).unwrap()
    }

    /// A relationship of type `t` with `props`.
    pub(crate) fn rel(&self, from: NodeId, to: NodeId, t: &str, props: &[(&str, Value)]) {
        self.0.create_rel(from, to, t.into(), map(props)).unwrap();
    }

    /// An `E` relationship without properties.
    pub(crate) fn edge(&self, from: NodeId, to: NodeId) {
        self.rel(from, to, "E", &[]);
    }

    /// `E` relationships along `nodes`.
    pub(crate) fn chain(&self, nodes: &[NodeId]) {
        for pair in nodes.windows(2) {
            self.edge(pair[0], pair[1]);
        }
    }

    pub(crate) fn done(self) -> Graph {
        self.0.commit_write();
        self.0
    }
}

/// `pairs` `A` nodes named `n0`, `n1`, … (`name` property), each with one
/// `:E` edge to a `B` of its own: the grouped-key fixture the charge pins
/// build their group tables from.
pub(crate) fn named_a_to_b_pairs(pairs: usize) -> Graph {
    let builder = Builder::new();
    for i in 0..pairs {
        let a = builder.prop_node(
            &format!("a{i}"),
            &["A"],
            &[("name", Value::String(format!("n{i}").into()))],
        );
        let b = builder.node(&format!("b{i}"), &["B"]);
        builder.edge(a, b);
    }
    builder.done()
}

/// One `:Person` with `firstName`/`lastName`/`ID` — the person fixture the
/// path-fold suites share.
pub(crate) fn person_named(g: &Graph, id: i64, first: &str, last: &str) -> NodeId {
    g.create_node(
        vec!["Person".into()],
        BTreeMap::from([
            ("firstName".into(), Value::String(first.into())),
            ("lastName".into(), Value::String(last.into())),
            ("ID".into(), Value::Int(id)),
        ]),
    )
    .unwrap()
}
