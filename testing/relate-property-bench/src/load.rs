//! Streams every node's properties out of a store as `(key id, Value)`
//! pairs sorted by key id, scalar values only.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use relate::{BatchFlow, CancelToken, Database, OpenMode, OpenOptions, StreamEvent, Value};
use relate_test_support::pokec::{self, PokecShape};

/// Where the nodes come from.
pub enum Source<'a> {
    /// A store directory, opened read-only.
    Store(&'a Path),
    /// The synthetic pokec fixture with this many `:User` nodes.
    Pokec(usize),
}

pub type Props = Vec<(u32, Value)>;

pub struct Loaded {
    /// Every `stride`-th node, in store order.
    pub sample: Vec<Props>,
    pub nodes: u64,
    /// Property values that are not null, boolean, integer, float or
    /// string, stored as their debug text so every layout sees scalars.
    pub coerced_values: u64,
}

pub fn open(source: &Source) -> Result<Database, String> {
    match source {
        Source::Store(dir) => {
            let path = dir.to_str().ok_or("store path is not UTF-8")?;
            // The scan walks every node, so the per-expression cap that guards
            // interactive statements is lifted (0 disables it).
            let opts = OpenOptions {
                mode: OpenMode::ReadOnly,
                expression_memory_limit: Some(0),
                ..OpenOptions::default()
            };
            Database::open_with(path, opts).map_err(|e| format!("open {path}: {e}"))
        }
        Source::Pokec(nodes) => pokec::open(PokecShape {
            nodes: *nodes,
            rels: 0,
            ..PokecShape::TINY
        })
        .map_err(|e| format!("pokec fixture: {e}")),
    }
}

/// Visit every node's properties once, retaining at most about `cap` of
/// them. `each` sees every node.
pub fn load(
    db: &Database,
    cap: usize,
    mut each: impl FnMut(&Props) + Send,
) -> Result<Loaded, String> {
    let mut conn = db.connect().map_err(|e| format!("connect: {e}"))?;
    let total = match conn
        .query("MATCH (n) RETURN count(n)")
        .map_err(|e| format!("count: {e}"))?
        .rows
        .first()
        .and_then(|r| r.first())
    {
        Some(Value::Int(n)) => *n as usize,
        other => return Err(format!("count(n) answered {other:?}")),
    };
    let stride = total.div_ceil(cap.max(1)).max(1);
    let mut ids: HashMap<String, u32> = HashMap::new();
    let mut loaded = Loaded {
        sample: Vec::new(),
        nodes: 0,
        coerced_values: 0,
    };
    conn.query_streaming(
        "MATCH (n) RETURN properties(n) AS p",
        BTreeMap::new(),
        CancelToken::new(),
        |event| {
            if let StreamEvent::Batch(rows) = event {
                for row in rows {
                    let Some(Value::Map(map)) = row.first() else {
                        return Err(relate::Error::Internal(format!(
                            "properties(n) was {:?}",
                            row.first()
                        )));
                    };
                    let mut props: Props = Vec::with_capacity(map.len());
                    for (name, v) in map.iter() {
                        let next = ids.len() as u32;
                        let id = *ids.entry(name.clone()).or_insert(next);
                        match v {
                            Value::Null => {}
                            Value::Bool(_) | Value::Int(_) | Value::Float(_) | Value::String(_) => {
                                props.push((id, v.clone()))
                            }
                            other => {
                                loaded.coerced_values += 1;
                                props.push((
                                    id,
                                    Value::String(format!("{other:?}").as_str().into()),
                                ));
                            }
                        }
                    }
                    props.sort_unstable_by_key(|(k, _)| *k);
                    each(&props);
                    if (loaded.nodes as usize).is_multiple_of(stride) {
                        loaded.sample.push(props);
                    }
                    loaded.nodes += 1;
                }
            }
            Ok(BatchFlow::Continue)
        },
    )
    .map_err(|e| format!("scan: {e}"))?;
    Ok(loaded)
}
