//! The identity load test's answer audit (ADR-1010: a loadtest checks its
//! answers). After the timed phase, on the quiescent final store, a fixed
//! deterministic sample of users (and the planted pattern users and groups)
//! is run through the catalog's own read statements ([`planned_cypher`]) and
//! each answer is compared with an oracle computed in Rust from plain scans
//! of the edges. It runs outside every measured duration and reports
//! nothing: a wrong answer fails the run.
//!
//! Checked: effective access, org walk, optional manager and device,
//! nested admin, separation of duties, stale grants, directory search,
//! group roster, access review, and the reporting path.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use relate::{Connection, Error, Result, Value};

use super::fraud_audit::Answers;
use super::identity::{planned_cypher, user_search_q, Planned};
use crate::identity::IdentityGraph;

/// Ordinary users sampled, spread evenly over the ordinary pool.
const SAMPLE: usize = 10;
/// Variable-length hop bound of the catalog's traversals.
const HOPS: usize = 8;
const ORG_LIMIT: usize = 20;
const STALE_LIMIT: usize = 20;
const SEARCH_LIMIT: usize = 15;
const ROSTER_PAGE: usize = 10;
const STALE_BEFORE: &str = "2024-01-01";

type Edges = HashMap<String, Vec<String>>;

struct Oracle {
    status: HashMap<String, String>,
    email: HashMap<String, String>,
    name: HashMap<String, String>,
    member_of: Edges,
    group_roles: HashMap<String, Vec<(String, String)>>,
    user_roles: HashMap<String, Vec<(String, String, Option<String>)>>,
    grants: HashMap<String, BTreeSet<(String, String)>>,
    reports_to: Edges,
    owns: Edges,
}

fn bad(msg: &str) -> Error {
    Error::semantic(format!("identity answer audit: {msg}"))
}

fn wrong(what: &str, detail: String) -> Error {
    Error::semantic(format!(
        "identity answer audit: wrong answer for {what}: {detail}{}",
        crate::harness::WRONG_ANSWER_REMEDIATION
    ))
}

fn text(row: &[Value], i: usize) -> Result<String> {
    row.get(i)
        .and_then(Value::as_string)
        .map(str::to_string)
        .ok_or_else(|| bad("a scan cell is not text"))
}

fn opt_text(row: &[Value], i: usize) -> Option<String> {
    row.get(i).and_then(Value::as_string).map(str::to_string)
}

fn scan(conn: &mut Connection, q: &str) -> Result<Vec<Vec<Value>>> {
    Ok(conn
        .query(q)?
        .rows
        .into_iter()
        .map(|r| r.into_iter().collect())
        .collect())
}

impl Oracle {
    fn scan(conn: &mut Connection) -> Result<Self> {
        let mut o = Oracle {
            status: HashMap::new(),
            email: HashMap::new(),
            name: HashMap::new(),
            member_of: HashMap::new(),
            group_roles: HashMap::new(),
            user_roles: HashMap::new(),
            grants: HashMap::new(),
            reports_to: HashMap::new(),
            owns: HashMap::new(),
        };
        for r in scan(
            conn,
            "MATCH (u:User) RETURN u.id, u.status, u.email, u.name",
        )? {
            let id = text(&r, 0)?;
            o.status.insert(id.clone(), text(&r, 1)?);
            o.email.insert(id.clone(), text(&r, 2)?);
            o.name.insert(id, text(&r, 3)?);
        }
        for r in scan(conn, "MATCH (a)-[:MEMBER_OF]->(b:Group) RETURN a.id, b.id")? {
            o.member_of
                .entry(text(&r, 0)?)
                .or_default()
                .push(text(&r, 1)?);
        }
        for r in scan(
            conn,
            "MATCH (g:Group)-[:HAS_ROLE]->(r:Role) RETURN g.id, r.id, r.name",
        )? {
            o.group_roles
                .entry(text(&r, 0)?)
                .or_default()
                .push((text(&r, 1)?, text(&r, 2)?));
        }
        for r in scan(
            conn,
            "MATCH (u:User)-[h:HAS_ROLE]->(r:Role) RETURN u.id, r.id, r.name, toString(h.until)",
        )? {
            o.user_roles.entry(text(&r, 0)?).or_default().push((
                text(&r, 1)?,
                text(&r, 2)?,
                opt_text(&r, 3),
            ));
        }
        for r in scan(
            conn,
            "MATCH (r:Role)-[:GRANTS]->(p:Permission)-[:ON]->(a:App) RETURN r.id, a.name, p.name",
        )? {
            o.grants
                .entry(text(&r, 0)?)
                .or_default()
                .insert((text(&r, 1)?, text(&r, 2)?));
        }
        for r in scan(
            conn,
            "MATCH (a:User)-[:REPORTS_TO]->(b:User) RETURN a.id, b.id",
        )? {
            o.reports_to
                .entry(text(&r, 0)?)
                .or_default()
                .push(text(&r, 1)?);
        }
        for r in scan(conn, "MATCH (u:User)-[:OWNS]->(d:Device) RETURN u.id, d.id")? {
            o.owns.entry(text(&r, 0)?).or_default().push(text(&r, 1)?);
        }
        Ok(o)
    }

    fn out<'a>(map: &'a Edges, id: &str) -> &'a [String] {
        map.get(id).map_or(&[], Vec::as_slice)
    }

    /// Ends of every edge-distinct trail of 1..=HOPS hops from `from`.
    fn trail_ends(map: &Edges, from: &str) -> Vec<String> {
        fn go(
            map: &Edges,
            at: &str,
            used: &mut Vec<(String, String)>,
            depth: usize,
            out: &mut Vec<String>,
        ) {
            if depth == HOPS {
                return;
            }
            for to in Oracle::out(map, at) {
                let edge = (at.to_string(), to.clone());
                if used.contains(&edge) {
                    continue;
                }
                out.push(to.clone());
                used.push(edge);
                go(map, to, used, depth + 1, out);
                used.pop();
            }
        }
        let mut out = Vec::new();
        go(map, from, &mut Vec::new(), 0, &mut out);
        out
    }

    /// Nodes reachable in 1..=HOPS hops (a walk within the bound is a trail).
    fn reach(map: &Edges, from: &str) -> BTreeSet<String> {
        Self::trail_ends(map, from).into_iter().collect()
    }

    /// Shortest undirected hop count over REPORTS_TO within the bound.
    fn hops(&self, from: &str, to: &str) -> Option<i64> {
        let mut adj: Edges = HashMap::new();
        for (a, bs) in &self.reports_to {
            for b in bs {
                adj.entry(a.clone()).or_default().push(b.clone());
                adj.entry(b.clone()).or_default().push(a.clone());
            }
        }
        let mut seen = BTreeSet::from([from.to_string()]);
        let mut queue = VecDeque::from([(from.to_string(), 0usize)]);
        while let Some((at, d)) = queue.pop_front() {
            if at == to {
                return Some(d as i64);
            }
            if d == HOPS {
                continue;
            }
            for n in Self::out(&adj, &at) {
                if seen.insert(n.clone()) {
                    queue.push_back((n.clone(), d + 1));
                }
            }
        }
        None
    }
}

/// The sample: every n-th ordinary user plus the planted pattern users.
fn sample(graph: &IdentityGraph) -> Vec<String> {
    let ordinary: Vec<&str> = graph
        .users
        .iter()
        .filter(|u| u.planted.is_none())
        .map(|u| u.id.as_str())
        .collect();
    let step = (ordinary.len() / SAMPLE).max(1);
    let mut picked: Vec<String> = ordinary
        .iter()
        .step_by(step)
        .take(SAMPLE)
        .map(|s| s.to_string())
        .collect();
    let p = &graph.planted;
    for planted in [&p.nested_admin, &p.sod_user, &p.stale_grant] {
        if !picked.contains(planted) {
            picked.push(planted.clone());
        }
    }
    picked
}

fn one(planned: Planned, a: &mut impl Answers) -> Result<Vec<Vec<Value>>> {
    let statements = planned_cypher(&planned);
    let [statement] = statements.as_slice() else {
        return Err(bad("a read op plans exactly one statement"));
    };
    a.rows(statement)
}

fn cells(rows: &[Vec<Value>], i: usize) -> Vec<Option<String>> {
    rows.iter().map(|r| opt_text(r, i)).collect()
}

fn strs(rows: &[Vec<Value>], i: usize) -> Vec<String> {
    cells(rows, i).into_iter().flatten().collect()
}

fn check_access(a: &mut impl Answers, o: &Oracle, id: &str) -> Result<()> {
    let rows = one(Planned::EffectiveAccess { id: id.into() }, a)?;
    let mut want: BTreeSet<(String, String)> = BTreeSet::new();
    for (rid, _, _) in o.user_roles.get(id).map_or(&[][..], Vec::as_slice) {
        want.extend(o.grants.get(rid).into_iter().flatten().cloned());
    }
    for g in Oracle::reach(&o.member_of, id) {
        for (rid, _) in o.group_roles.get(&g).map_or(&[][..], Vec::as_slice) {
            want.extend(o.grants.get(rid).into_iter().flatten().cloned());
        }
    }
    let (Some(apps), Some(perms)) = (
        cells(&rows, 0).into_iter().collect::<Option<Vec<String>>>(),
        cells(&rows, 1).into_iter().collect::<Option<Vec<String>>>(),
    ) else {
        return Err(wrong(
            "effective_access",
            format!("{id}: a row has a null app or permission"),
        ));
    };
    let got: Vec<(String, String)> = apps.into_iter().zip(perms).collect();
    let got_set: BTreeSet<_> = got.iter().cloned().collect();
    if got_set != want || got.len() != got_set.len() {
        return Err(wrong(
            "effective_access",
            format!("{id}: got {} pairs, oracle {}", got.len(), want.len()),
        ));
    }
    Ok(())
}

fn check_org(a: &mut impl Answers, o: &Oracle, id: &str) -> Result<()> {
    let rows = one(Planned::OrgWalk { id: id.into() }, a)?;
    let ends = Oracle::trail_ends(&o.reports_to, id);
    let mut pool: BTreeMap<&str, usize> = BTreeMap::new();
    for e in &ends {
        *pool.entry(e.as_str()).or_default() += 1;
    }
    let got = strs(&rows, 0);
    let mut have: BTreeMap<&str, usize> = BTreeMap::new();
    for g in &got {
        *have.entry(g.as_str()).or_default() += 1;
    }
    let fits = have
        .iter()
        .all(|(k, n)| pool.get(k).is_some_and(|m| n <= m));
    if got.len() != ends.len().min(ORG_LIMIT) || !fits {
        return Err(wrong(
            "org_walk",
            format!(
                "{id}: got {} managers, oracle {} trails",
                got.len(),
                ends.len()
            ),
        ));
    }
    Ok(())
}

fn check_manager(a: &mut impl Answers, o: &Oracle, id: &str) -> Result<()> {
    let rows = one(Planned::OptionalManager { id: id.into() }, a)?;
    let mgrs = Oracle::out(&o.reports_to, id);
    let devs = Oracle::out(&o.owns, id);
    let want_rows = mgrs.len().max(1) * devs.len().max(1);
    let managers = cells(&rows, 1);
    let devices: BTreeSet<Option<String>> = cells(&rows, 2).into_iter().collect();
    let want_devices: BTreeSet<Option<String>> = if devs.is_empty() {
        BTreeSet::from([None])
    } else {
        devs.iter().cloned().map(Some).collect()
    };
    if rows.len() != want_rows
        || managers
            .iter()
            .any(|m| m.as_ref().map_or(!mgrs.is_empty(), |x| !mgrs.contains(x)))
        || devices != want_devices
    {
        return Err(wrong(
            "optional_manager",
            format!("{id}: {} rows, oracle {want_rows}", rows.len()),
        ));
    }
    Ok(())
}

fn check_nested_admin(a: &mut impl Answers, o: &Oracle, id: &str) -> Result<()> {
    let rows = one(Planned::DetectNestedAdmin { id: id.into() }, a)?;
    let want = Oracle::reach(&o.member_of, id).iter().any(|g| {
        o.group_roles
            .get(g)
            .is_some_and(|r| r.iter().any(|(_, name)| name == "admin"))
    });
    if rows.len() != usize::from(want) {
        return Err(wrong(
            "detect_nested_admin",
            format!("{id}: {} rows, oracle {}", rows.len(), usize::from(want)),
        ));
    }
    Ok(())
}

fn check_sod(a: &mut impl Answers, o: &Oracle, id: &str) -> Result<()> {
    let rows = one(Planned::DetectSod { id: id.into() }, a)?;
    let names: BTreeSet<&str> = o
        .user_roles
        .get(id)
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .map(|(_, n, _)| n.as_str())
        .collect();
    let want = names.contains("requester") && names.contains("approver");
    if rows.len() != usize::from(want) {
        return Err(wrong(
            "detect_sod",
            format!("{id}: {} rows, oracle {}", rows.len(), usize::from(want)),
        ));
    }
    Ok(())
}

fn check_stale(a: &mut impl Answers, o: &Oracle, id: &str) -> Result<()> {
    let rows = one(Planned::StaleGrants { id: id.into() }, a)?;
    let n = o
        .user_roles
        .get(id)
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .filter(|(_, _, until)| until.as_deref().is_some_and(|u| u < STALE_BEFORE))
        .count();
    if rows.len() != n.min(STALE_LIMIT) || cells(&rows, 0).iter().any(|u| u.as_deref() != Some(id))
    {
        return Err(wrong(
            "stale_grants",
            format!("{id}: {} rows, oracle {n}", rows.len()),
        ));
    }
    Ok(())
}

fn check_search(a: &mut impl Answers, o: &Oracle, q: &str) -> Result<()> {
    let rows = one(Planned::SearchDirectory { q: q.into() }, a)?;
    let mut want: Vec<&String> = o
        .email
        .iter()
        .filter(|(_, e)| e.contains(q))
        .map(|(id, _)| id)
        .collect();
    want.sort();
    want.truncate(SEARCH_LIMIT);
    let got = strs(&rows, 0);
    if got.iter().collect::<Vec<_>>() != want {
        return Err(wrong(
            "search_directory",
            format!("'{q}': got {} ids, oracle {}", got.len(), want.len()),
        ));
    }
    Ok(())
}

fn check_roster(a: &mut impl Answers, o: &Oracle, gid: &str, skip: usize) -> Result<()> {
    let rows = one(
        Planned::GroupRoster {
            gid: gid.into(),
            skip: skip as i64,
        },
        a,
    )?;
    // Parallel MEMBER_OF edges are real rows (the workload's nested grants
    // CREATE, never MERGE): the roster holds one row per edge.
    let mut members: BTreeMap<&str, usize> = BTreeMap::new();
    for (u, gs) in &o.member_of {
        let edges = gs.iter().filter(|g| g.as_str() == gid).count();
        if edges > 0 && o.name.contains_key(u) {
            members.insert(u.as_str(), edges);
        }
    }
    let total: usize = members.values().sum();
    let want_len = total.saturating_sub(skip).min(ROSTER_PAGE);
    // A null id or name is a wrong answer, never a dropped cell: every
    // later condition runs over exactly the rows the engine returned.
    let present = |i: usize| cells(&rows, i).into_iter().collect::<Option<Vec<String>>>();
    let (Some(ids), Some(names)) = (present(0), present(1)) else {
        return Err(wrong(
            "group_roster",
            format!("{gid} skip {skip}: a roster row has a null id or name"),
        ));
    };
    // The page is the SKIP-th to (SKIP+10)-th name of the ordered roster:
    // equal names are interchangeable, so the oracle fixes the name
    // sequence of the page, not which tied member comes first.
    let mut ordered: Vec<&str> = members
        .iter()
        .flat_map(|(u, n)| std::iter::repeat_n(o.name[*u].as_str(), *n))
        .collect();
    ordered.sort_unstable();
    let expected_names: Vec<&str> = ordered.into_iter().skip(skip).take(ROSTER_PAGE).collect();
    let ok = rows.len() == want_len
        && ids.iter().all(|i| members.contains_key(i.as_str()))
        && ids
            .iter()
            .zip(&names)
            .all(|(i, n)| o.name.get(i).is_some_and(|w| w == n))
        && names == expected_names
        && ids.iter().all(|i| {
            members
                .get(i.as_str())
                .is_some_and(|n| ids.iter().filter(|j| *j == i).count() <= *n)
        });
    if !ok {
        return Err(wrong(
            "group_roster",
            format!("{gid} skip {skip}: {} rows, oracle {want_len}", rows.len()),
        ));
    }
    Ok(())
}

fn check_review(a: &mut impl Answers, o: &Oracle, id: &str) -> Result<()> {
    let rows = one(Planned::AccessReview { id: id.into() }, a)?;
    let want = match o.status.get(id).map(String::as_str) {
        Some("active") => "ok",
        Some("inactive") => "blocked",
        _ => "unknown",
    };
    if strs(&rows, 1) != [want.to_string()] {
        return Err(wrong(
            "access_review",
            format!("{id}: got {:?}, oracle {want}", strs(&rows, 1)),
        ));
    }
    Ok(())
}

fn check_path(a: &mut impl Answers, o: &Oracle, from: &str, to: &str) -> Result<()> {
    let rows = one(
        Planned::ReportingPath {
            from: from.into(),
            to: to.into(),
        },
        a,
    )?;
    let got = match rows.as_slice() {
        [row] => row.first().and_then(Value::as_int),
        _ => {
            return Err(wrong(
                "reporting_path",
                format!("{from}->{to}: {} rows", rows.len()),
            ))
        }
    };
    let want = o.hops(from, to);
    if got != want {
        return Err(wrong(
            "reporting_path",
            format!("{from}->{to}: got {got:?}, oracle {want:?}"),
        ));
    }
    Ok(())
}

/// The dataset hook's entry: the connection scans the oracle, then answers.
pub fn verify(conn: &mut Connection, graph: &IdentityGraph) -> Result<()> {
    let oracle = Oracle::scan(conn)?;
    audit_with(conn, &oracle, graph)
}

fn audit_with<A: Answers>(a: &mut A, o: &Oracle, graph: &IdentityGraph) -> Result<()> {
    let users = sample(graph);
    for id in &users {
        check_access(a, o, id)?;
        check_org(a, o, id)?;
        check_manager(a, o, id)?;
        check_nested_admin(a, o, id)?;
        check_sod(a, o, id)?;
        check_stale(a, o, id)?;
        check_review(a, o, id)?;
        if let Some(q) = user_search_q(id) {
            check_search(a, o, &q)?;
        }
    }
    let first_group = graph
        .groups
        .first()
        .ok_or_else(|| bad("the generated graph has no group to audit a roster for"))?;
    for gid in [&graph.planted.fan_group, &first_group.id] {
        check_roster(a, o, gid, 0)?;
        check_roster(a, o, gid, 5)?;
    }
    for pair in users.windows(2) {
        check_path(a, o, &pair[0], &pair[1])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::{generate, IdentityConfig};
    use crate::load::load_identity;
    use crate::loadtest::PlannedStatement;

    #[test]
    fn a_wrong_answer_says_what_to_do() {
        let text = wrong("volume", "x".to_string()).to_string();
        assert!(
            text.contains("How to fix:") && text.contains("Escalate when:"),
            "{text}"
        );
    }

    fn loaded() -> (relate::Database, IdentityGraph) {
        let graph = generate(&IdentityConfig {
            seed: 42,
            scale: 0.05,
            nest_depth: 4,
            group_k: 12,
        });
        let db = relate::Database::open(":memory:").expect("open");
        let mut conn = db.connect().expect("connect");
        load_identity(&mut conn, &graph).expect("load");
        (db, graph)
    }

    /// Real answers with one use case's answer corrupted.
    struct Seeded<'a> {
        conn: &'a mut Connection,
        target: &'static str,
        corrupt: fn(&mut Vec<Vec<Value>>),
    }

    impl Answers for Seeded<'_> {
        fn rows(&mut self, statement: &PlannedStatement) -> Result<Vec<Vec<Value>>> {
            let mut rows = self.conn.rows(statement)?;
            if statement.cypher.contains(self.target) {
                (self.corrupt)(&mut rows);
            }
            Ok(rows)
        }
    }

    #[test]
    fn the_engine_passes_its_own_audit_on_the_loaded_graph() {
        let (db, graph) = loaded();
        let mut conn = db.connect().expect("connect");
        verify(&mut conn, &graph).expect("the audit passes on a correct engine");
    }

    #[test]
    fn parallel_membership_edges_are_rows_not_a_wrong_answer() {
        // The workload's nested grants CREATE a second MEMBER_OF edge for a
        // user already in the group; the roster then holds one row per edge.
        let (db, graph) = loaded();
        let mut conn = db.connect().expect("connect");
        let gid = graph.planted.fan_group.clone();
        conn.query(&format!(
            "MATCH (u:User)-[:MEMBER_OF]->(g:Group {{id: '{gid}'}}) \
             WITH u, g LIMIT 3 CREATE (u)-[:MEMBER_OF]->(g)"
        ))
        .expect("parallel edges");
        verify(&mut conn, &graph).expect("parallel edges are rows, not a wrong answer");
    }

    fn red(target: &'static str, corrupt: fn(&mut Vec<Vec<Value>>), what: &str) {
        let (db, graph) = loaded();
        let mut conn = db.connect().expect("connect");
        let oracle = Oracle::scan(&mut conn).expect("scan");
        let mut seeded = Seeded {
            conn: &mut conn,
            target,
            corrupt,
        };
        let err = audit_with(&mut seeded, &oracle, &graph).expect_err(what);
        assert!(err.to_string().contains(what), "{what}: {err}");
    }

    fn drop_last(rows: &mut Vec<Vec<Value>>) {
        rows.pop();
    }

    #[test]
    fn a_dropped_effective_access_pair_goes_red() {
        red("UNION", drop_last, "effective_access");
    }

    #[test]
    fn a_null_effective_access_cell_goes_red() {
        red(
            "UNION",
            |rows| {
                if let Some(r) = rows.first_mut() {
                    r[0] = Value::Null;
                }
            },
            "effective_access",
        );
    }

    #[test]
    fn a_dropped_manager_goes_red() {
        red(
            "MATCH (u:User {id: $id})-[:REPORTS_TO*1..8]->(m:User)",
            drop_last,
            "org_walk",
        );
    }

    #[test]
    fn a_wrong_manager_goes_red() {
        red(
            "OPTIONAL MATCH (u)-[:REPORTS_TO]->(m:User)",
            |rows| {
                for r in rows.iter_mut() {
                    r[1] = Value::String("user-nobody".into());
                }
            },
            "optional_manager",
        );
    }

    #[test]
    fn a_missed_nested_admin_goes_red() {
        red("{name: 'admin'}", drop_last, "detect_nested_admin");
    }

    #[test]
    fn a_missed_sod_user_goes_red() {
        red("'requester'", drop_last, "detect_sod");
    }

    #[test]
    fn a_missed_stale_grant_goes_red() {
        red("g.until < date", drop_last, "stale_grants");
    }

    #[test]
    fn a_null_stale_grant_id_goes_red() {
        red(
            "g.until < date",
            |rows| {
                if let Some(r) = rows.first_mut() {
                    r[0] = Value::Null;
                }
            },
            "stale_grants",
        );
    }

    #[test]
    fn a_dropped_search_hit_goes_red() {
        red("CONTAINS $q", drop_last, "search_directory");
    }

    #[test]
    fn a_dropped_roster_row_goes_red() {
        red("SKIP $skip", drop_last, "group_roster");
    }

    #[test]
    fn a_null_roster_name_goes_red() {
        red(
            "SKIP $skip",
            |rows| {
                if let Some(r) = rows.first_mut() {
                    r[1] = Value::Null;
                }
            },
            "group_roster",
        );
    }

    #[test]
    fn a_wrong_review_goes_red() {
        red(
            "AS review",
            |rows| {
                for r in rows.iter_mut() {
                    r[1] = Value::String("unknown".into());
                }
            },
            "access_review",
        );
    }

    #[test]
    fn a_wrong_path_length_goes_red() {
        red(
            "length(shortestPath",
            |rows| {
                rows[0][0] = match rows[0][0].as_int() {
                    Some(n) => Value::Int(n + 1),
                    None => Value::Int(1),
                }
            },
            "reporting_path",
        );
    }
}
