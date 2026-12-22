//! The token dictionaries behind label, relationship-type and property-key
//! ids (ADR-0033, ADR-0900), and their plan-time [`TokenResolver`] seam
//! (ADR-0541). Each kind has its own dictionary — its own dense id space and
//! its own lock-free id→name reads.

use std::sync::Arc;

use relate_core::Value;
use relate_names::{LabelId, LabelSetId, PropKeyId, RelTypeId, Token};

use super::label_sets::LabelSets;
use super::record::encode;
use super::token_dict::TokenDict;

#[derive(Debug, Default)]
pub(crate) struct Interner {
    /// The label dictionary: dense `LabelId`s, lock-free id→name reads.
    labels: TokenDict<LabelId>,
    /// The relationship-type dictionary: dense `RelTypeId`s, lock-free
    /// id→name reads. A separate id space from labels and property keys
    /// (ADR-0900).
    rel_types: TokenDict<RelTypeId>,
    /// The property-key dictionary: dense `PropKeyId`s, lock-free id→name
    /// reads. A separate id space from labels and rel types (ADR-0900).
    keys: TokenDict<PropKeyId>,
    /// The label-set table (ADR-0900 decision 7): each distinct sorted
    /// `LabelId` list interned once into a dense `LabelSetId`, with one
    /// lazily built shared string list per set. Its own byte account,
    /// summed by [`Interner::bytes`].
    label_sets: LabelSets,
}

#[cfg(test)]
thread_local! {
    /// `Interner::key_id` calls on this thread — test-only, read through
    /// [`take_get_id_calls`].
    static GET_ID_CALLS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Returns and resets this thread's `Interner::key_id` call count.
#[cfg(test)]
pub(crate) fn take_get_id_calls() -> u64 {
    GET_ID_CALLS.with(|c| c.replace(0))
}

impl relate_names::TokenResolver for Interner {
    fn resolve_label(&self, name: &str) -> Token<LabelId> {
        Token::from_option(self.label_id(name))
    }

    fn resolve_rel_type(&self, name: &str) -> Token<RelTypeId> {
        Token::from_option(self.rel_type_id(name))
    }

    fn resolve_key(&self, name: &str) -> Token<PropKeyId> {
        Token::from_option(self.key_id(name))
    }
}

impl Interner {
    /// Retained bytes of all four tables: the three token dictionaries plus
    /// the label-set table's entries and their lazily built strings.
    pub(crate) fn bytes(&self) -> u64 {
        self.labels.bytes() + self.rel_types.bytes() + self.keys.bytes() + self.label_sets.bytes()
    }

    /// The id of `name` in the label dictionary, minting it on first sight.
    pub(crate) fn intern_label(&self, name: &str) -> LabelId {
        self.labels.intern(name)
    }

    /// The label id of `name`, when some node has carried it.
    pub(crate) fn label_id(&self, name: &str) -> Option<LabelId> {
        #[cfg(test)]
        GET_ID_CALLS.with(|c| c.set(c.get() + 1));
        self.labels.get_id(name)
    }

    /// The text of label `id`: borrowed, no `Arc` clone.
    pub(crate) fn label_name(&self, id: LabelId) -> &str {
        self.labels.name(id)
    }

    /// The id of `name` in the relationship-type dictionary, minting it on
    /// first sight.
    pub(crate) fn intern_rel_type(&self, name: &str) -> RelTypeId {
        self.rel_types.intern(name)
    }

    /// The relationship-type id of `name`, when some rel has carried it.
    pub(crate) fn rel_type_id(&self, name: &str) -> Option<RelTypeId> {
        #[cfg(test)]
        GET_ID_CALLS.with(|c| c.set(c.get() + 1));
        self.rel_types.get_id(name)
    }

    /// The text of relationship-type `id`: borrowed, no `Arc` clone.
    pub(crate) fn rel_type_name(&self, id: RelTypeId) -> &str {
        self.rel_types.name(id)
    }

    /// The shared spelling of relationship-type `id` — one refcount bump
    /// (the live record keeps its type spelling beside the id).
    pub(crate) fn rel_type_name_arc(&self, id: RelTypeId) -> Arc<str> {
        self.rel_types.name_arc(id)
    }

    /// The id of `name` in the property-key dictionary, minting it on first
    /// sight.
    pub(crate) fn intern_key(&self, name: &str) -> PropKeyId {
        self.keys.intern(name)
    }

    /// The property-key id of `name`, when some entity has carried it.
    pub(crate) fn key_id(&self, name: &str) -> Option<PropKeyId> {
        #[cfg(test)]
        GET_ID_CALLS.with(|c| c.set(c.get() + 1));
        self.keys.get_id(name)
    }

    /// The text of property-key `id`: borrowed, no `Arc` clone.
    pub(crate) fn key_name(&self, id: PropKeyId) -> &str {
        self.keys.name(id)
    }

    /// The shared spelling of property-key `id` — one refcount bump (the
    /// restore name cache keeps the spelling beside the id).
    pub(crate) fn key_name_arc(&self, id: PropKeyId) -> Arc<str> {
        self.keys.name_arc(id)
    }

    /// Distinct interned strings — the census harness's key count.
    #[cfg(any(test, feature = "research"))]
    pub(crate) fn key_count(&self) -> usize {
        self.keys.len() + self.labels.len() + self.rel_types.len()
    }

    /// The set id of `ids`, minting it on first sight. The table owns the
    /// canonical spelling (sorted, deduplicated), so callers need not.
    pub(crate) fn intern_label_set(&self, ids: &[LabelId]) -> LabelSetId {
        self.label_sets.intern(ids)
    }

    /// The id of an already interned set — a pure read, never a mint (the
    /// redo estimate consults it).
    pub(crate) fn label_set_id(&self, ids: &[LabelId]) -> Option<LabelSetId> {
        self.label_sets.get(ids)
    }

    /// The sorted label ids of `set`.
    pub(crate) fn label_set_ids(&self, set: LabelSetId) -> &[LabelId] {
        self.label_sets.ids(set)
    }

    /// `set`'s label strings, in id order — built once per set on the first
    /// hand-out and shared by every later one.
    pub(crate) fn label_set_strings(&self, set: LabelSetId) -> Arc<Vec<String>> {
        self.label_sets.strings(set, |id| self.label_name(id))
    }

    /// The byte length of the packed record `props` would be written as
    /// once every name is interned, without interning one: a name not yet
    /// minted takes the next free id in turn, the id the apply would mint.
    /// A record's length depends on its ids only through their width, so
    /// pricing a batch interns no token and the apply's own token charge
    /// stays the apply's. An estimate under concurrent interning: ids minted
    /// between the peek and the apply can cross a key-width boundary the peek
    /// did not, so a record can later be a byte or two per entry longer.
    pub(crate) fn peek_record_len<'a>(
        &self,
        props: impl IntoIterator<Item = (&'a str, &'a Value)>,
    ) -> u64 {
        let mut next = u32::try_from(self.keys.len()).expect("key ids fit u32");
        let record = encode(props.into_iter().map(|(name, value)| {
            let id = self.key_id(name).map(PropKeyId::raw).unwrap_or_else(|| {
                next += 1;
                next - 1
            });
            (id, value)
        }))
        .expect("admitted properties are storable and their key ids are distinct");
        record.len() as u64
    }

    /// The label strings for `ids`, in id order, freshly built and uncharged
    /// — the redo estimate's shape. Building a set's shared list would charge
    /// the interner's byte account mid-measurement, inflating the batch delta
    /// the estimate just computed.
    pub(crate) fn label_strings(&self, ids: &[LabelId]) -> Vec<String> {
        ids.iter()
            .map(|id| String::from(self.label_name(*id)))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_dictionary_roundtrip() {
        let i = Interner::default();
        let a = i.intern_key("since");
        let b = i.intern_key("since");
        assert_eq!(a, b);
        assert_eq!(i.key_name(a), "since");
        assert_eq!(i.key_id("other"), None);
    }

    #[test]
    fn peek_record_len_equals_the_record_written_after_interning() {
        use crate::store::CompactProps;
        let i = Interner::default();
        // "a" is minted, "b" and "c" are not; enough fresh names to push
        // the ids past a width step is covered by the 300-name case.
        i.intern_key("a");
        let cases: Vec<Vec<(String, Value)>> = vec![
            vec![],
            vec![
                ("a".into(), Value::Int(1)),
                ("b".into(), Value::String("x".into())),
            ],
            (0..300).map(|n| (format!("k{n}"), Value::Int(n))).collect(),
        ];
        for props in cases {
            let before = i.key_count();
            let peeked = i.peek_record_len(props.iter().map(|(k, v)| (k.as_str(), v)));
            assert_eq!(before, i.key_count(), "peeking interns nothing");
            let written = CompactProps::from_map(&i, props.iter().cloned().collect());
            assert_eq!(peeked, written.record_len(), "{} props", props.len());
        }
    }

    #[test]
    fn resolver_matches_interner_ids() {
        use relate_names::{Token, TokenResolver};
        let i = Interner::default();
        // Each kind resolves against its own dictionary (ADR-0900).
        for name in ["since", "age"] {
            let id = i.intern_key(name);
            assert_eq!(i.resolve_key(name), Token::Id(id));
        }
        let knows = i.intern_rel_type("KNOWS");
        assert_eq!(i.resolve_rel_type("KNOWS"), Token::Id(knows));
        let person = i.intern_label("Person");
        assert_eq!(i.resolve_label("Person"), Token::Id(person));
        for name in ["Absent", "MISSING", "nokey"] {
            assert_eq!(i.resolve_key(name), Token::Absent);
            assert_eq!(i.resolve_rel_type(name), Token::Absent);
            assert_eq!(i.resolve_label(name), Token::Absent);
        }
    }

    /// The key dictionary numbers dense from 0, and a key and a label
    /// spelled the same hold independent ids: the two dictionaries are
    /// separate, so label 0 and key 0 may name different tokens.
    #[test]
    fn label_and_key_dictionaries_are_independent() {
        let i = Interner::default();
        let label = i.intern_label("Shared");
        assert_eq!(label.raw(), 0, "the first label interned is id 0");
        let key = i.intern_key("Shared");
        assert_eq!(key, PropKeyId::from_raw(0), "the first key is id 0 too");
        // Numerically equal, semantically distinct.
        assert_eq!(i.label_name(label), "Shared");
        assert_eq!(i.key_name(key), "Shared");
        assert_eq!(i.label_id("Shared"), Some(label));
        // The key lookup never sees the label: the key dictionary holds the
        // key id alone.
        assert_eq!(i.key_id("Shared"), Some(key));
        let other_label = i.intern_label("Other");
        assert_eq!(
            other_label.raw(),
            1,
            "labels number dense from the label table"
        );
        let other_key = i.intern_key("Other");
        assert_eq!(
            other_key,
            PropKeyId::from_raw(1),
            "keys number dense from the key table"
        );
    }

    /// The relationship-type dictionary numbers dense from 0 too, and a
    /// rel type, a label and a property key spelled the same hold
    /// independent ids across three separate dictionaries: rel-type 0,
    /// label 0 and key 0 name different tokens.
    #[test]
    fn rel_type_label_and_key_dictionaries_are_independent() {
        let i = Interner::default();
        let rel_type = i.intern_rel_type("Shared");
        assert_eq!(
            rel_type,
            RelTypeId::from_raw(0),
            "the first rel type is id 0"
        );
        let label = i.intern_label("Shared");
        assert_eq!(label.raw(), 0, "the first label is id 0 too");
        let key = i.intern_key("Shared");
        assert_eq!(key, PropKeyId::from_raw(0), "the first key is id 0 too");
        // Numerically equal, semantically distinct: each lookup sees only
        // its own dictionary.
        assert_eq!(i.rel_type_name(rel_type), "Shared");
        assert_eq!(i.label_name(label), "Shared");
        assert_eq!(i.key_name(key), "Shared");
        assert_eq!(i.rel_type_id("Shared"), Some(rel_type));
        assert_eq!(i.label_id("Shared"), Some(label));
        assert_eq!(i.key_id("Shared"), Some(key));
        // A second name is dense from each dictionary independently.
        assert_eq!(i.intern_rel_type("Other"), RelTypeId::from_raw(1));
        assert_eq!(i.intern_label("Other").raw(), 1);
        assert_eq!(i.intern_key("Other"), PropKeyId::from_raw(1));
    }

    /// The id table is append-only and concurrent `intern_key` calls race to
    /// mint ids. Every distinct string must get exactly one id, repeated
    /// interns of the same string must agree, and no id may ever resolve to
    /// the wrong string.
    #[test]
    fn intern_concurrent_ids_are_stable_and_unique() {
        use std::collections::{HashMap, HashSet};
        use std::sync::Arc as StdArc;

        let interner = StdArc::new(Interner::default());
        let words: Vec<String> = (0..64).map(|n| format!("key-{n}")).collect();

        let handles: Vec<_> = (0..8)
            .map(|t| {
                let interner = StdArc::clone(&interner);
                let words = words.clone();
                std::thread::spawn(move || {
                    let mut seen = HashMap::new();
                    for round in 0..32 {
                        for n in 0..words.len() {
                            // Rotate start so threads interleave differently.
                            let w = &words[(n + t + round) % words.len()];
                            let id = interner.intern_key(w);
                            // Idempotent: the same string always yields the
                            // same id, even under concurrent first-sight.
                            if let Some(prev) = seen.insert(w.clone(), id) {
                                assert_eq!(prev, id, "id changed for {w}");
                            }
                            // The reverse direction must agree immediately.
                            assert_eq!(interner.key_name(id), w.as_str());
                        }
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }

        // Exactly one id per distinct string, and the id space is dense from 0.
        let ids: HashSet<u32> = words.iter().map(|w| interner.intern_key(w).raw()).collect();
        assert_eq!(ids.len(), words.len(), "duplicate ids for distinct strings");
        assert_eq!(*ids.iter().min().unwrap(), 0);
        assert_eq!(*ids.iter().max().unwrap(), (words.len() - 1) as u32);
    }
}
