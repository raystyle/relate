use super::*;
use crate::codec::cache::SessionCache;

#[test]
fn bounded_lru_tracks_bytes_on_overwrite_remove_and_eviction() {
    let mut lru: BoundedLru<&str, u32> = BoundedLru::new(10);
    lru.insert("a", 1, 4);
    lru.insert("b", 2, 4);
    assert_eq!(lru.used_bytes(), 8);

    assert_eq!(lru.touch(&"a"), Some(&1));
    lru.insert("c", 3, 4);
    assert_eq!(lru.used_bytes(), 8);
    assert_eq!(lru.touch(&"b"), None);
    assert_eq!(lru.touch(&"a"), Some(&1));
    assert_eq!(lru.touch(&"c"), Some(&3));

    lru.insert("a", 10, 6);
    assert_eq!(lru.used_bytes(), 10);
    assert_eq!(lru.touch(&"a"), Some(&10));
    assert_eq!(lru.touch(&"c"), Some(&3));

    assert_eq!(lru.remove(&"a"), Some(10));
    assert_eq!(lru.remove(&"a"), None);
    assert_eq!(lru.used_bytes(), 4);

    lru.insert("c", 30, 12);
    assert_eq!(lru.touch(&"c"), None);
    assert_eq!(lru.used_bytes(), 0);
}

#[test]
fn bounded_lru_evict_until_fits_reclaims_lru_entries_up_to_budget() {
    let mut lru: BoundedLru<&str, u32> = BoundedLru::new(12);
    lru.insert("a", 1, 4);
    lru.insert("b", 2, 4);
    lru.insert("c", 3, 4);
    assert_eq!(lru.touch(&"a"), Some(&1));

    lru.evict_until_fits(4);
    assert_eq!(lru.used_bytes(), 8);
    assert_eq!(lru.touch(&"b"), None);
    assert_eq!(lru.touch(&"c"), Some(&3));
    assert_eq!(lru.touch(&"a"), Some(&1));

    lru.evict_until_fits(20);
    assert_eq!(lru.used_bytes(), 0);
    assert_eq!(lru.touch(&"a"), None);
    assert_eq!(lru.touch(&"c"), None);
}

#[test]
fn bounded_lru_retain_reclaims_bytes_and_preserves_lru_order() {
    let mut lru: BoundedLru<&str, u32> = BoundedLru::new(16);
    lru.retain(|_| true);
    assert_eq!(lru.used_bytes(), 0);

    lru.insert("a", 1, 4);
    lru.insert("b", 2, 4);
    lru.insert("c", 3, 4);
    assert_eq!(lru.touch(&"a"), Some(&1));

    lru.retain(|k| *k != "b");
    assert_eq!(lru.used_bytes(), 8);
    assert_eq!(lru.touch(&"b"), None);

    lru.insert("d", 4, 12);
    assert_eq!(lru.used_bytes(), 16);
    assert_eq!(lru.touch(&"c"), None);
    assert_eq!(lru.touch(&"a"), Some(&1));
    assert_eq!(lru.touch(&"d"), Some(&4));

    lru.retain(|_| false);
    assert_eq!(lru.used_bytes(), 0);
    assert_eq!(lru.touch(&"a"), None);
    assert_eq!(lru.touch(&"d"), None);
}

#[test]
fn oversized_file_is_served_inline_without_exceeding_cache_cap() {
    let mut cache = SessionCache::new(8);
    let kept = FolderFile {
        path: "k.txt".into(),
        bytes: b"1234".to_vec(),
    };
    let huge = FolderFile {
        path: "h.txt".into(),
        bytes: b"0123456789".to_vec(),
    };
    let kept_sha = bytes_sha256(&kept.bytes);
    let huge_sha = bytes_sha256(&huge.bytes);

    cache.insert_file(kept_sha.clone(), kept.bytes.clone());
    cache.insert_file(huge_sha.clone(), huge.bytes.clone());
    assert_eq!(cache.entries.used_bytes(), 4);
    assert!(cache.entries.used_bytes() <= cache.entries.max_bytes());
    assert_eq!(cache.get_file(&kept_sha), Some(kept.bytes.as_slice()));
    assert_eq!(cache.get_file(&huge_sha), None);
}

#[test]
fn session_cache_bounds_combined_file_and_ontology_bytes() {
    let mut cache = SessionCache::new(32);
    let ont = CodecOntology(json!({"nodes": {}}));
    let ont_sha = ontology_sha256(&ont);
    let f1 = b"111111111111".to_vec();
    let f2 = b"222222222222".to_vec();
    let f3 = b"333333333333333333333333".to_vec();
    let s1 = bytes_sha256(&f1);
    let s2 = bytes_sha256(&f2);
    let s3 = bytes_sha256(&f3);

    cache.insert_ontology(ont_sha.clone(), ont.clone(), 20);
    cache.insert_file(s1.clone(), f1);
    assert_eq!(cache.entries.used_bytes(), 32);

    // Touch ontology so f1 is least-recently-used when f2 arrives.
    assert!(cache.get_ontology(&ont_sha).is_some());
    cache.insert_file(s2.clone(), f2);
    assert_eq!(cache.entries.used_bytes(), 32);
    assert!(cache.get_file(&s1).is_none());
    assert!(cache.get_ontology(&ont_sha).is_some());

    cache.insert_file(s3.clone(), f3);
    assert_eq!(cache.entries.used_bytes(), 24);
    assert!(cache.entries.used_bytes() <= cache.entries.max_bytes());
    assert!(cache.get_file(&s2).is_none());
    assert!(cache.get_ontology(&ont_sha).is_none());
    assert!(cache.get_file(&s3).is_some());
}
