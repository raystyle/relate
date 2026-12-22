use super::*;

fn key(i: usize) -> String {
    format!("k{i:03}")
}

#[test]
fn empty_reserves_nothing_and_one_entry_reserves_one_slot() {
    let mut map = ValueMap::new();
    assert_eq!(map.slot_capacity(), Some(0));
    map.insert("a".into(), Value::Int(1));
    assert_eq!(map.slot_capacity(), Some(1));
    assert_eq!(map.get("a"), Some(&Value::Int(1)));
}

#[test]
fn small_tier_is_sorted_and_deduplicated_on_collect() {
    let map: ValueMap = [("b", 1), ("a", 2), ("b", 3)]
        .into_iter()
        .map(|(k, v)| (k.to_string(), Value::Int(v)))
        .collect();
    let got: Vec<_> = map.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
    assert_eq!(got, [("a", Value::Int(2)), ("b", Value::Int(3))]);
}

#[test]
fn promotes_past_small_max_and_demotes_with_hysteresis() {
    let mut map = ValueMap::new();
    for i in 0..SMALL_MAX {
        map.insert(key(i), Value::Int(i as i64));
    }
    assert!(!map.is_large());
    map.insert(key(SMALL_MAX), Value::Null);
    assert!(map.is_large());
    // Dropping to just under SMALL_MAX does not demote.
    for i in (DEMOTE_AT + 1..=SMALL_MAX).rev() {
        map.remove(&key(i));
        assert!(map.is_large(), "demoted early at len {}", map.len());
    }
    assert_eq!(map.len(), DEMOTE_AT + 1);
    map.remove(&key(0));
    assert!(!map.is_large());
    assert_eq!(map.len(), DEMOTE_AT);
    assert_eq!(map.slot_capacity(), Some(DEMOTE_AT));
    let keys: Vec<_> = map.keys().cloned().collect();
    let mut sorted = keys.clone();
    sorted.sort();
    assert_eq!(keys, sorted);
}

#[test]
fn equality_and_order_agree_across_tiers() {
    let small: ValueMap = (0..4).map(|i| (key(i), Value::Int(i as i64))).collect();
    let btree: BTreeMap<String, Value> = (0..4).map(|i| (key(i), Value::Int(i as i64))).collect();
    assert_eq!(small, btree);
    let large: ValueMap = (0..40).map(|i| (key(i), Value::Int(i as i64))).collect();
    assert!(large.is_large());
    let mut rebuilt = ValueMap::new();
    for (k, v) in large.iter().rev() {
        rebuilt.insert(k.clone(), v.clone());
    }
    assert_eq!(large, rebuilt);
    assert_eq!(BTreeMap::from(large).len(), 40);
}

#[test]
fn values_mut_and_get_mut_reach_both_tiers() {
    for n in [3, 40] {
        let mut map: ValueMap = (0..n).map(|i| (key(i), Value::Int(0))).collect();
        for v in map.values_mut() {
            *v = Value::Int(1);
        }
        *map.get_mut(&key(0)).unwrap() = Value::Int(7);
        assert_eq!(map.get(&key(0)), Some(&Value::Int(7)));
        assert_eq!(map.get(&key(1)), Some(&Value::Int(1)));
    }
}
