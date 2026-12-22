//! The fraud load test's answer audit (ADR-1010: a loadtest checks its
//! answers). After the timed phase, on the quiescent final store, a fixed
//! deterministic sample of accounts is run through the catalog's own read
//! statements ([`planned_cypher`]) and each answer is compared with an oracle
//! computed in Rust from one plain scan of the TRANSFER edges.
//!
//! The audit runs outside the timed region (after the workers finished and
//! the report's durations were taken), so it cannot move ops/s or p99. It
//! reports nothing: a wrong answer fails the run.
//!
//! Checked per sampled account: outgoing volume and count, fan-out degree,
//! recent transfers (top 20 by `ts`, tie-robust), counterparties, amount
//! bands, and the shortest outgoing path between consecutive sampled pairs.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use relate::{Connection, Result, Value};

use super::fraud::{planned_cypher, Planned};
use super::{OpKind, PlannedStatement};
use crate::fraud::FraudGraph;

/// Accounts sampled, spread evenly over the ordinary pool.
const SAMPLE: usize = 12;
/// The catalog's `recent_transfers` page size.
const RECENT_LIMIT: usize = 20;
/// The catalog's `counterparties` page size.
const COUNTERPARTY_LIMIT: usize = 20;
/// The catalog's `payment_path` hop bound.
const MAX_HOPS: i64 = 3;

/// Where the audit gets the engine's answers: a connection, or (in tests) a
/// wrapper that perturbs them to prove the audit goes red.
pub(crate) trait Answers {
    fn rows(&mut self, statement: &PlannedStatement) -> Result<Vec<Vec<Value>>>;
}

impl Answers for Connection {
    fn rows(&mut self, statement: &PlannedStatement) -> Result<Vec<Vec<Value>>> {
        debug_assert!(matches!(statement.kind, OpKind::Read));
        let params: BTreeMap<String, Value> = statement
            .params
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone().into()))
            .collect();
        Ok(self
            .query_with_params(&statement.cypher, params)?
            .rows
            .into_iter()
            .map(|row| row.into_iter().collect())
            .collect())
    }
}

#[derive(Debug, Clone)]
struct Edge {
    to: String,
    id: String,
    amount: f64,
    ts: i64,
}

/// The oracle: every TRANSFER between accounts, from one scan.
pub(crate) struct Oracle {
    out: HashMap<String, Vec<Edge>>,
}

impl Oracle {
    pub(crate) fn scan(conn: &mut Connection) -> Result<Self> {
        let result = conn.query(
            "MATCH (a:Account)-[t:TRANSFER]->(b:Account) \
             RETURN a.id AS f, b.id AS t, t.id AS id, t.amount AS amount, t.ts AS ts",
        )?;
        let mut out: HashMap<String, Vec<Edge>> = HashMap::new();
        for row in &result.rows {
            let cell = |i: usize| row.get(i).ok_or_else(|| bad("scan row is short"));
            let text = |i: usize| -> Result<String> {
                Ok(cell(i)?
                    .as_string()
                    .ok_or_else(|| bad("scan cell is not text"))?
                    .to_string())
            };
            let edge = Edge {
                to: text(1)?,
                id: text(2)?,
                amount: cell(3)?
                    .as_number()
                    .ok_or_else(|| bad("scan amount is not a float"))?,
                ts: cell(4)?
                    .as_int()
                    .ok_or_else(|| bad("scan ts is not an integer"))?,
            };
            out.entry(text(0)?).or_default().push(edge);
        }
        Ok(Self { out })
    }

    fn edges(&self, id: &str) -> &[Edge] {
        self.out.get(id).map_or(&[], Vec::as_slice)
    }

    /// Shortest directed hop count within `MAX_HOPS`, if any.
    fn hops(&self, from: &str, to: &str) -> Option<i64> {
        let mut seen = BTreeSet::from([from.to_string()]);
        let mut queue = VecDeque::from([(from.to_string(), 0i64)]);
        while let Some((at, depth)) = queue.pop_front() {
            if depth == MAX_HOPS {
                continue;
            }
            for e in self.edges(&at) {
                if e.to == to {
                    return Some(depth + 1);
                }
                if seen.insert(e.to.clone()) {
                    queue.push_back((e.to.clone(), depth + 1));
                }
            }
        }
        None
    }

    /// Accounts adjacent to `id` over TRANSFER in either direction.
    fn counterparties(&self, id: &str) -> BTreeSet<String> {
        let mut set: BTreeSet<String> = self.edges(id).iter().map(|e| e.to.clone()).collect();
        for (from, edges) in &self.out {
            if edges.iter().any(|e| e.to == id) {
                set.insert(from.clone());
            }
        }
        set
    }
}

fn bad(msg: &str) -> relate::Error {
    relate::Error::semantic(format!("fraud answer audit: {msg}"))
}

fn wrong(what: &str, detail: String) -> relate::Error {
    relate::Error::semantic(format!(
        "fraud answer audit: wrong answer for {what}: {detail}{}",
        crate::harness::WRONG_ANSWER_REMEDIATION
    ))
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-6 * b.abs().max(1.0)
}

/// The deterministic sample: every `len / SAMPLE`-th ordinary account, in
/// graph order, plus the planted fan-out source.
fn sample(graph: &FraudGraph) -> Vec<String> {
    let ordinary: Vec<&str> = graph
        .accounts
        .iter()
        .filter(|a| a.planted.is_none())
        .map(|a| a.id.as_str())
        .collect();
    let step = (ordinary.len() / SAMPLE).max(1);
    let mut picked: Vec<String> = ordinary
        .iter()
        .step_by(step)
        .take(SAMPLE)
        .map(|s| s.to_string())
        .collect();
    picked.push(graph.planted.fanout_source.clone());
    picked
}

fn one(planned: Planned, answers: &mut impl Answers) -> Result<Vec<Vec<Value>>> {
    let statements = planned_cypher(&planned);
    let [statement] = statements.as_slice() else {
        return Err(bad("a read op plans exactly one statement"));
    };
    answers.rows(statement)
}

fn check_volume(a: &mut impl Answers, o: &Oracle, id: &str) -> Result<()> {
    let rows = one(Planned::Volume { id: id.into() }, a)?;
    let [row] = rows.as_slice() else {
        return Err(wrong(
            "outgoing_volume",
            format!("{id}: {} rows", rows.len()),
        ));
    };
    let want_n = o.edges(id).len() as i64;
    let want_sum: f64 = o.edges(id).iter().map(|e| e.amount).sum();
    // An account with no transfers sums to null or zero; both are "none".
    let got_sum = row.first().and_then(Value::as_number).unwrap_or(0.0);
    let got_n = row.get(1).and_then(Value::as_int);
    if got_n != Some(want_n) || !close(got_sum, want_sum) {
        return Err(wrong(
            "outgoing_volume",
            format!("{id}: got sum {got_sum} n {got_n:?}, oracle sum {want_sum} n {want_n}"),
        ));
    }
    Ok(())
}

fn check_fanout(a: &mut impl Answers, o: &Oracle, id: &str, k: usize) -> Result<()> {
    let rows = one(Planned::Fanout { id: id.into(), k }, a)?;
    let distinct = o
        .edges(id)
        .iter()
        .map(|e| &e.to)
        .collect::<BTreeSet<_>>()
        .len();
    match (distinct >= k, rows.as_slice()) {
        (false, []) => Ok(()),
        (true, [row]) if row.get(1).and_then(Value::as_int) == Some(distinct as i64) => Ok(()),
        _ => Err(wrong(
            "detect_fanout",
            format!(
                "{id}: oracle degree {distinct} (k {k}), got {} rows {rows:?}",
                rows.len()
            ),
        )),
    }
}

fn check_recent(a: &mut impl Answers, o: &Oracle, id: &str) -> Result<()> {
    let rows = one(Planned::Recent { id: id.into() }, a)?;
    let mut edges: Vec<&Edge> = o.edges(id).iter().collect();
    edges.sort_by_key(|e| std::cmp::Reverse(e.ts));
    let want_len = edges.len().min(RECENT_LIMIT);
    if rows.len() != want_len {
        return Err(wrong(
            "recent_transfers",
            format!("{id}: {} rows, oracle {want_len}", rows.len()),
        ));
    }
    let by_id: HashMap<&str, &Edge> = edges.iter().map(|e| (e.id.as_str(), *e)).collect();
    let mut last_ts = i64::MAX;
    let mut got_ids = BTreeSet::new();
    for row in &rows {
        let tid = row.first().and_then(Value::as_string).unwrap_or_default();
        let Some(edge) = by_id.get(tid) else {
            return Err(wrong(
                "recent_transfers",
                format!("{id}: unknown transfer {tid}"),
            ));
        };
        let amount = row.get(1).and_then(Value::as_number);
        let to = row.get(2).and_then(Value::as_string);
        if !amount.is_some_and(|x| close(x, edge.amount)) || to != Some(edge.to.as_str()) {
            return Err(wrong(
                "recent_transfers",
                format!("{id}: {tid} has wrong amount or target"),
            ));
        }
        if edge.ts > last_ts {
            return Err(wrong(
                "recent_transfers",
                format!("{id}: not ordered by ts descending"),
            ));
        }
        last_ts = edge.ts;
        got_ids.insert(tid.to_string());
    }
    // Every transfer strictly newer than the page's cut-off must be present.
    if let Some(cut) = edges.get(want_len.wrapping_sub(1)).map(|e| e.ts) {
        if let Some(missing) = edges
            .iter()
            .find(|e| e.ts > cut && !got_ids.contains(&e.id))
        {
            return Err(wrong(
                "recent_transfers",
                format!("{id}: missing newer transfer {}", missing.id),
            ));
        }
    }
    Ok(())
}

fn check_counterparties(a: &mut impl Answers, o: &Oracle, id: &str) -> Result<()> {
    let rows = one(Planned::Counterparties { id: id.into() }, a)?;
    let want = o.counterparties(id);
    let got: Vec<&str> = rows
        .iter()
        .filter_map(|r| r.first().and_then(Value::as_string))
        .collect();
    let distinct: BTreeSet<&str> = got.iter().copied().collect();
    if got.len() != rows.len()
        || distinct.len() != got.len()
        || got.len() != want.len().min(COUNTERPARTY_LIMIT)
        || !distinct.iter().all(|c| want.contains(*c))
    {
        return Err(wrong(
            "counterparties",
            format!(
                "{id}: got {} (oracle {} distinct neighbours)",
                got.len(),
                want.len()
            ),
        ));
    }
    Ok(())
}

fn check_bands(a: &mut impl Answers, o: &Oracle, id: &str) -> Result<()> {
    let rows = one(Planned::AmountBand { id: id.into() }, a)?;
    let mut want: BTreeMap<&str, i64> = BTreeMap::new();
    for e in o.edges(id) {
        *want
            .entry(if e.amount >= 1000.0 { "large" } else { "small" })
            .or_default() += 1;
    }
    let got: BTreeMap<&str, i64> = rows
        .iter()
        .filter_map(|r| Some((r.first()?.as_string()?, r.get(1)?.as_int()?)))
        .collect();
    if got != want || got.len() != rows.len() {
        return Err(wrong(
            "amount_band",
            format!("{id}: got {got:?}, oracle {want:?}"),
        ));
    }
    Ok(())
}

fn check_path(a: &mut impl Answers, o: &Oracle, from: &str, to: &str) -> Result<()> {
    let rows = one(
        Planned::PaymentPath {
            from: from.into(),
            to: to.into(),
        },
        a,
    )?;
    let got = match rows.as_slice() {
        [row] => row.first().and_then(Value::as_int),
        _ => {
            return Err(wrong(
                "payment_path",
                format!("{from}->{to}: {} rows", rows.len()),
            ))
        }
    };
    let want = o.hops(from, to);
    if got != want {
        return Err(wrong(
            "payment_path",
            format!("{from}->{to}: got {got:?}, oracle {want:?}"),
        ));
    }
    Ok(())
}

/// The dataset hook's entry: the connection scans the oracle, then answers.
pub fn verify(conn: &mut Connection, graph: &FraudGraph) -> Result<()> {
    let oracle = Oracle::scan(conn)?;
    audit_with(conn, &oracle, graph)
}

pub(crate) fn audit_with<A: Answers>(a: &mut A, oracle: &Oracle, graph: &FraudGraph) -> Result<()> {
    let accounts = sample(graph);
    for id in &accounts {
        check_volume(a, oracle, id)?;
        check_fanout(a, oracle, id, graph.planted.fanout_k)?;
        check_recent(a, oracle, id)?;
        check_counterparties(a, oracle, id)?;
        check_bands(a, oracle, id)?;
    }
    for pair in accounts.windows(2) {
        check_path(a, oracle, &pair[0], &pair[1])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fraud::{generate, FraudConfig};
    use crate::load::load_fraud;

    fn loaded() -> (relate::Database, FraudGraph) {
        let graph = generate(&FraudConfig {
            seed: 42,
            scale: 0.05,
            fanout_k: 12,
            cycle_len: 4,
        });
        let db = relate::Database::open(":memory:").expect("open");
        let mut conn = db.connect().expect("connect");
        load_fraud(&mut conn, &graph).expect("load");
        (db, graph)
    }

    /// Answers the real engine gives, with one use case's answer corrupted.
    struct Seeded<'a> {
        conn: &'a mut Connection,
        /// Substring of the statement whose answer is corrupted.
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

    #[test]
    fn a_wrong_answer_says_what_to_do() {
        let text = wrong("volume", "x".to_string()).to_string();
        assert!(
            text.contains("How to fix:") && text.contains("Escalate when:"),
            "{text}"
        );
    }

    #[test]
    fn a_wrong_volume_goes_red() {
        red(
            "sum(t.amount) AS volume",
            |rows| rows[0][0] = Value::Float(rows[0][0].as_number().unwrap_or(0.0) + 1.0),
            "outgoing_volume",
        );
    }

    #[test]
    fn a_wrong_count_goes_red() {
        red(
            "sum(t.amount) AS volume",
            |rows| rows[0][1] = Value::Int(rows[0][1].as_int().unwrap_or(0) + 1),
            "outgoing_volume",
        );
    }

    #[test]
    fn a_wrong_fanout_degree_goes_red() {
        red(
            "count(DISTINCT b) AS n WHERE",
            |rows| {
                if let Some(row) = rows.first_mut() {
                    row[1] = Value::Int(row[1].as_int().unwrap_or(0) + 1);
                }
            },
            "detect_fanout",
        );
    }

    #[test]
    fn a_dropped_recent_transfer_goes_red() {
        red(
            "ORDER BY t.ts DESC LIMIT 20",
            |rows| {
                rows.pop();
            },
            "recent_transfers",
        );
    }

    #[test]
    fn a_misordered_recent_page_goes_red() {
        red(
            "ORDER BY t.ts DESC LIMIT 20",
            |rows| rows.reverse(),
            "recent_transfers",
        );
    }

    #[test]
    fn a_dropped_counterparty_goes_red() {
        red(
            "RETURN DISTINCT b.id AS id LIMIT 20",
            |rows| {
                rows.pop();
            },
            "counterparties",
        );
    }

    #[test]
    fn a_wrong_amount_band_goes_red() {
        red(
            "AS band, count(*) AS n",
            |rows| {
                if let Some(row) = rows.first_mut() {
                    row[1] = Value::Int(row[1].as_int().unwrap_or(0) + 1);
                }
            },
            "amount_band",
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
            "payment_path",
        );
    }
}
