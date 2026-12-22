//! Today's row store: two parallel power-of-two vectors, one `Arc<str>` per
//! string (ADR-0033). The baseline every other layout is measured against.

use relate::Value;

use crate::codec::Codec;

pub struct Today;

pub struct TodayRec {
    keys: Vec<u32>,
    vals: Vec<Value>,
}

impl Codec for Today {
    const NAME: &'static str = "today";
    type Rec = TodayRec;

    fn encode(props: &[(u32, Value)]) -> TodayRec {
        let cap = if props.is_empty() {
            0
        } else {
            props.len().next_power_of_two()
        };
        let mut keys = Vec::with_capacity(cap);
        let mut vals = Vec::with_capacity(cap);
        for (k, v) in props {
            keys.push(*k);
            // A fresh `Arc<str>` per string, as the live store holds one.
            vals.push(match v {
                Value::String(s) => Value::String(s.as_ref().into()),
                other => other.clone(),
            });
        }
        TodayRec { keys, vals }
    }

    /// Both vectors at capacity (a `u32` plus one `Value` slot per entry)
    /// plus string content; no allocator overhead.
    fn analytic_bytes(rec: &TodayRec) -> usize {
        let strings: usize = rec
            .vals
            .iter()
            .map(|v| if let Value::String(s) = v { s.len() } else { 0 })
            .sum();
        rec.keys.capacity() * (4 + std::mem::size_of::<Value>()) + strings
    }

    fn get(rec: &TodayRec, key: u32) -> Option<Value> {
        let i = rec.keys.iter().position(|k| *k == key)?;
        Some(rec.vals[i].clone())
    }

    fn get_int(rec: &TodayRec, key: u32) -> Option<i64> {
        let i = rec.keys.iter().position(|k| *k == key)?;
        match rec.vals[i] {
            Value::Int(n) => Some(n),
            _ => None,
        }
    }

    fn decode(rec: &TodayRec) -> Vec<(u32, Value)> {
        rec.keys
            .iter()
            .copied()
            .zip(rec.vals.iter().cloned())
            .collect()
    }
}
