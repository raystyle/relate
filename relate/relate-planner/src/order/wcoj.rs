//! Cyclic pattern-graph decomposition and greedy vertex ordering for
//! Worst-Case Optimal Join (WCOJ) multi-way CSR `Intersect` (ADR-0749).
//!
//! Shared between `relate-planner` (`MatchStrategy::WcojIntersect` selection
//! and `EXPLAIN`) and `relate-executor` (`exec/join/intersect.rs`) so planning
//! and execution agree on eligibility and variable elimination order.

use std::collections::{HashMap, HashSet, VecDeque};

use relate_ir::{path_pattern_vars, Clause, Direction, Expr, MatchMode, PathPattern};
use relate_names::SmallName;

use crate::stats::PatternStats;

use super::estimate::{endpoint_estimate, where_conjuncts_of};
use super::seed_rows;
use super::wcoj_cost::choose_vertex_order;

/// Reference to one relationship pattern inside a `MATCH` clause's `patterns`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WcojEdgeRef {
    pub pat_idx: usize,
    pub rel_idx: usize,
    pub variable: Option<SmallName>,
    /// Per-clause edge uniqueness group (`Some(group_id)` when the owning
    /// `MATCH` clause has `MatchMode::DifferentRelationships` and `>= 2`
    /// total edges; `None` for `RepeatableElements` or singleton-edge clauses).
    pub uniqueness_group: Option<u16>,
}

/// One backward edge from an already-bound vertex (`from_level < current`)
/// to the vertex being closed at `current`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WcojBackEdge {
    pub from_level: usize,
    /// Direction to traverse from the bound vertex (`from_level`) to the closing vertex.
    pub dir_from_bound: Direction,
    pub edge: WcojEdgeRef,
}

/// One vertex in the WCOJ variable elimination order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WcojVertexPlan {
    pub variable: Option<SmallName>,
    /// All `(pat_idx, node_idx)` occurrences of this vertex across `patterns`.
    pub occurrences: Vec<(usize, usize)>,
    /// Edges connecting already-bound vertices (`< level`) to this vertex.
    pub backward_edges: Vec<WcojBackEdge>,
    /// Self-loop edges where both endpoints are this vertex.
    pub self_loops: Vec<WcojEdgeRef>,
}

/// Planned WCOJ vertex elimination order for a cyclic fixed-length `MATCH` clause
/// or a fused prefix of consecutive plain `MATCH` clauses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WcojPlan {
    pub vertices: Vec<WcojVertexPlan>,
    pub edge_count: usize,
}

/// Planner-cached WCOJ plan attached to a `(part_idx, clause_idx)` slot on
/// [`crate::LogicalPlan`], recording the number of fused consecutive `MATCH`
/// clauses alongside the precomputed [`WcojPlan`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedWcojPlan {
    pub clause_count: usize,
    pub plan: WcojPlan,
}

impl CachedWcojPlan {
    /// Whether every named vertex in this cached plan is disjoint from `bound`.
    pub fn is_disjoint_from(&self, bound: &HashSet<String>) -> bool {
        bound.is_empty()
            || self.plan.vertices.iter().all(|v| {
                v.variable
                    .as_ref()
                    .is_none_or(|name| name.with_str(|s| !bound.contains(s)))
            })
    }
}

/// Maximal fused prefix of consecutive plain `MATCH` clauses admitted by WCOJ,
/// flattened into one pattern list with per-pattern edge uniqueness groups.
#[derive(Debug)]
pub struct FusedWcojRun<'a> {
    /// Number of consecutive `MATCH` clauses fused (`>= 1`).
    pub clause_count: usize,
    /// Flattened `PathPattern` references in clause order.
    pub patterns: Vec<&'a PathPattern>,
    /// Per-pattern edge uniqueness group matching `patterns[i]`.
    pub pattern_groups: Vec<Option<u16>>,
    /// Non-`None` clause-level `WHERE` expressions in clause order.
    pub where_clauses: Vec<&'a Expr>,
}

impl<'a> FusedWcojRun<'a> {
    /// Reconstruct the borrowed pattern/WHERE slices for a previously planned
    /// prefix of `clause_count` consecutive plain `MATCH` clauses without
    /// re-running WCOJ cycle/cost planning.
    pub fn from_clauses(clauses: &'a [Clause], clause_count: usize) -> Option<Self> {
        if clause_count == 0 || clauses.len() < clause_count {
            return None;
        }
        let mut patterns = Vec::new();
        let mut pattern_groups = Vec::new();
        let mut where_clauses = Vec::new();
        for (clause_idx, clause) in clauses[..clause_count].iter().enumerate() {
            let Clause::Match {
                optional: false,
                search: None,
                match_mode,
                patterns: clause_pats,
                where_clause,
                ..
            } = clause
            else {
                return None;
            };
            let clause_edges: usize = clause_pats.iter().map(|p| p.rels.len()).sum();
            let group = match match_mode {
                MatchMode::RepeatableElements => None,
                MatchMode::DifferentRelationships if clause_edges <= 1 => None,
                MatchMode::DifferentRelationships => Some(u16::try_from(clause_idx).ok()?),
            };
            for p in clause_pats {
                patterns.push(p);
                pattern_groups.push(group);
            }
            if let Some(w) = where_clause {
                where_clauses.push(w);
            }
        }
        Some(Self {
            clause_count,
            patterns,
            pattern_groups,
            where_clauses,
        })
    }
}

pub(super) struct RawEdge {
    pub(super) src: usize,
    pub(super) dst: usize,
    pub(super) dir: Direction,
    pub(super) edge: WcojEdgeRef,
}

/// Scan the maximal contiguous prefix of plain `MATCH` clauses (`optional: false`,
/// `search: None`) starting at `clauses[0]`, and return the longest prefix
/// `1..=run_len` that decomposes into a valid connected cyclic [`WcojPlan`].
///
/// Maximum number of consecutive plain `MATCH` clauses considered for a single
/// fused WCOJ run. Bounds worst-case prefix-shrinking planning work to
/// `O(MAX_FUSED_MATCH_CLAUSES^2)` while comfortably covering multi-`MATCH`
/// cyclic queries (e.g. 7–10 clause star/triangle/cycle shapes).
pub const MAX_FUSED_MATCH_CLAUSES: usize = 16;

/// Scan the maximal contiguous prefix of plain `MATCH` clauses (up to
/// [`MAX_FUSED_MATCH_CLAUSES`]) and find the longest prefix (`k` from
/// `run_len` down to `1`) that compiles to a valid connected cyclic [`WcojPlan`].
///
/// Each clause's `MatchMode::DifferentRelationships` edge uniqueness is encoded
/// via `uniqueness_group`:
/// - `None` if `MatchMode::RepeatableElements` OR the clause has `<= 1` total
///   edges across its patterns (singleton group — edge uniqueness is vacuously true).
/// - `Some(clause_idx as u16)` if `MatchMode::DifferentRelationships` and the
///   clause has `>= 2` total edges.
pub fn collect_fused_wcoj_run<'a>(
    clauses: &'a [Clause],
    bound: &HashSet<String>,
    stats: &dyn PatternStats,
) -> Option<(FusedWcojRun<'a>, WcojPlan)> {
    let run_len = clauses
        .iter()
        .take(MAX_FUSED_MATCH_CLAUSES)
        .take_while(|c| {
            matches!(
                c,
                Clause::Match {
                    optional: false,
                    search: None,
                    ..
                }
            )
        })
        .count();
    if run_len == 0 {
        return None;
    }

    for k in (1..=run_len).rev() {
        let Some(run) = FusedWcojRun::from_clauses(clauses, k) else {
            continue;
        };
        if let Some(plan) = plan_wcoj_fused(
            &run.patterns,
            &run.pattern_groups,
            &run.where_clauses,
            bound,
            stats,
        ) {
            return Some((run, plan));
        }
    }

    None
}

/// Decompose a single `MATCH` clause into a [`WcojPlan`] if it is an eligible
/// connected cyclic fixed-length pattern with at least one vertex closing
/// `>= 2` distinct already-bound neighbors.
pub fn plan_wcoj(
    patterns: &[PathPattern],
    where_clause: Option<&Expr>,
    bound: &HashSet<String>,
    stats: &dyn PatternStats,
) -> Option<WcojPlan> {
    let pat_refs: Vec<&PathPattern> = patterns.iter().collect();
    let total_edges: usize = patterns.iter().map(|p| p.rels.len()).sum();
    let group = (total_edges >= 2).then_some(0u16);
    let groups = vec![group; patterns.len()];
    let wheres: Vec<&Expr> = where_clause.into_iter().collect();
    plan_wcoj_fused(&pat_refs, &groups, &wheres, bound, stats)
}

/// Decompose a flattened slice of patterns (from one or more consecutive plain
/// `MATCH` clauses) with per-pattern edge uniqueness groups and clause-level
/// `WHERE` predicates into a [`WcojPlan`].
pub fn plan_wcoj_fused(
    patterns: &[&PathPattern],
    pattern_groups: &[Option<u16>],
    where_clauses: &[&Expr],
    bound: &HashSet<String>,
    stats: &dyn PatternStats,
) -> Option<WcojPlan> {
    if patterns.is_empty() || patterns.len() != pattern_groups.len() {
        return None;
    }

    let mut pat_vars: HashSet<String> = HashSet::new();
    let mut seen_rel_vars: HashSet<&SmallName> = HashSet::new();

    for &p in patterns {
        if p.nodes.is_empty()
            || p.rels.len() != p.nodes.len() - 1
            || p.is_shortest_path_function
            || p.has_path_name()
            || p.mode.is_some()
            || p.selector.is_some()
            || p.where_clause.is_some()
            || !p.has_compact_alternating_elements()
        {
            return None;
        }
        for n in &p.nodes {
            if !n.has_static_labels() {
                return None;
            }
            if let Some(props) = &n.properties {
                if !matches!(props, Expr::Map(_)) {
                    return None;
                }
            }
        }
        for r in &p.rels {
            if !r.is_plain_one_hop() {
                return None;
            }
            if let Some(rv) = &r.variable {
                if !seen_rel_vars.insert(rv) {
                    return None;
                }
            }
        }
        for v in path_pattern_vars(p) {
            if v.with_str(|s| bound.contains(s)) {
                return None;
            }
            pat_vars.insert(v.to_string());
        }
    }

    for &p in patterns {
        for n in &p.nodes {
            if let Some(props) = &n.properties {
                if !relate_ir::all_vars_satisfy(props, |v| pat_vars.contains(v)) {
                    return None;
                }
            }
            if let Some(w) = &n.where_clause {
                if !relate_ir::all_vars_satisfy(w, |v| pat_vars.contains(v)) {
                    return None;
                }
            }
        }
    }

    for &w in where_clauses {
        if !relate_ir::all_vars_satisfy(w, |v| pat_vars.contains(v)) {
            return None;
        }
    }

    // Build pattern graph (V, E), merging named node occurrences by variable name.
    let mut name_to_vid: HashMap<&SmallName, usize> = HashMap::new();
    let mut vertex_vars: Vec<Option<SmallName>> = Vec::new();
    let mut vertex_occs: Vec<Vec<(usize, usize)>> = Vec::new();
    let mut raw_edges: Vec<RawEdge> = Vec::new();

    for (pat_idx, &p) in patterns.iter().enumerate() {
        let uniqueness_group = pattern_groups[pat_idx];
        let mut node_vids: Vec<usize> = Vec::with_capacity(p.nodes.len());
        for (node_idx, n) in p.nodes.iter().enumerate() {
            let vid = if let Some(var) = &n.variable {
                if let Some(&existing) = name_to_vid.get(var) {
                    existing
                } else {
                    let id = vertex_vars.len();
                    name_to_vid.insert(var, id);
                    vertex_vars.push(Some(var.clone()));
                    vertex_occs.push(Vec::new());
                    id
                }
            } else {
                let id = vertex_vars.len();
                vertex_vars.push(None);
                vertex_occs.push(Vec::new());
                id
            };
            vertex_occs[vid].push((pat_idx, node_idx));
            node_vids.push(vid);
        }

        for (rel_idx, r) in p.rels.iter().enumerate() {
            raw_edges.push(RawEdge {
                src: node_vids[rel_idx],
                dst: node_vids[rel_idx + 1],
                dir: r.direction,
                edge: WcojEdgeRef {
                    pat_idx,
                    rel_idx,
                    variable: r.variable.clone(),
                    uniqueness_group,
                },
            });
        }
    }

    let n_verts = vertex_vars.len();
    if n_verts < 3 || raw_edges.len() < 3 {
        return None;
    }

    // Build undirected adjacency list for connectivity and degree checks.
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n_verts];
    for e in &raw_edges {
        if e.src != e.dst {
            adj[e.src].push(e.dst);
            adj[e.dst].push(e.src);
        }
    }

    // Require a single connected component.
    if !is_connected(n_verts, &adj) {
        return None;
    }

    // Estimate each vertex's cardinality using its most selective occurrence.
    let mut conjuncts: Vec<&Expr> = Vec::new();
    for &w in where_clauses {
        conjuncts.extend(where_conjuncts_of(Some(w)));
    }
    let unbound = |_: &str| false;
    let vertex_est: Vec<u128> = (0..n_verts)
        .map(|vid| {
            vertex_occs[vid]
                .iter()
                .map(|&(pi, ni)| {
                    let est = endpoint_estimate(
                        &patterns[pi].nodes[ni],
                        &unbound,
                        conjuncts.iter().copied(),
                        stats,
                    );
                    seed_rows(est)
                })
                .min()
                .unwrap_or(u128::MAX)
        })
        .collect();

    // Cost-based directed-fanout multi-start WCOJ vertex elimination order:
    // evaluate a greedy elimination order from each candidate start vertex
    // using directed edge fanouts and cumulative probe work, keeping the
    // order with minimum total work.
    let (order, level_of) = choose_vertex_order(
        n_verts,
        patterns,
        &raw_edges,
        &adj,
        &vertex_est,
        &vertex_occs,
        stats,
    )?;

    // Build WcojVertexPlan per level and check that at least one vertex closes
    // >= 2 distinct already-bound neighbors.
    let mut vertices: Vec<WcojVertexPlan> = order
        .iter()
        .map(|&vid| WcojVertexPlan {
            variable: vertex_vars[vid].clone(),
            occurrences: std::mem::take(&mut vertex_occs[vid]),
            backward_edges: Vec::new(),
            self_loops: Vec::new(),
        })
        .collect();

    for e in &raw_edges {
        let l_src = level_of[e.src]?;
        let l_dst = level_of[e.dst]?;
        if l_src == l_dst {
            vertices[l_src].self_loops.push(e.edge.clone());
        } else if l_src < l_dst {
            vertices[l_dst].backward_edges.push(WcojBackEdge {
                from_level: l_src,
                dir_from_bound: e.dir,
                edge: e.edge.clone(),
            });
        } else {
            vertices[l_src].backward_edges.push(WcojBackEdge {
                from_level: l_dst,
                dir_from_bound: e.dir.flip(),
                edge: e.edge.clone(),
            });
        }
    }

    let has_multi_way_close = vertices.iter().any(|vp| {
        let distinct_neighbors: HashSet<usize> =
            vp.backward_edges.iter().map(|b| b.from_level).collect();
        distinct_neighbors.len() >= 2
    });
    if !has_multi_way_close {
        return None;
    }

    Some(WcojPlan {
        vertices,
        edge_count: raw_edges.len(),
    })
}

fn is_connected(n_verts: usize, adj: &[Vec<usize>]) -> bool {
    let mut visited = vec![false; n_verts];
    let mut queue = VecDeque::new();
    visited[0] = true;
    queue.push_back(0);
    let mut seen = 1usize;
    while let Some(u) = queue.pop_front() {
        for &w in &adj[u] {
            if !visited[w] {
                visited[w] = true;
                seen += 1;
                queue.push_back(w);
            }
        }
    }
    seen == n_verts
}
