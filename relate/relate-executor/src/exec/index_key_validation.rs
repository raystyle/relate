//! The range-index key-size limit at the write boundary (ADR-0764): a
//! property value whose encoded range-index key exceeds Neo4j's 8175-byte
//! cap fails the statement. The check reads the redo slice the boundary
//! classified once for both of its validators (ADR-0172's classification,
//! [`super::redo_slice`]) and runs at every boundary scope — the
//! statement, the `CALL { … } IN TRANSACTIONS` batch, and the batched
//! bulk-write chunk (ADR-0209), through [`super::write_boundary`].

use std::collections::BTreeSet;

use relate_core::{Error, Result, Temporal, Value};
use relate_error::NestedErrorClass;

use crate::overlay::ExecGraph;
use crate::redo::{IndexFacts, IndexKindSpec};

use super::redo_slice::ValidationSlice;

/// The key-value size cap of a native range index entry, in bytes: Neo4j's
/// `DynamicSizeUtil.FIXED_MAX_KEY_VALUE_SIZE_CAP` — the cap the 8192-byte
/// index page yields after its 17-byte offload header (`9 + 4 + 4`), kept
/// fixed for larger pages. An entry whose key exceeds it cannot be stored.
const RANGE_INDEX_KEY_VALUE_SIZE_CAP: usize = 8175;

/// The entity-id field every native index key carries, in bytes.
const ENTITY_ID_SIZE: usize = 8;

/// The per-slot type-id byte every native index key value carries.
const TYPE_ID_SIZE: usize = 1;

/// The biggest key size a static (non-string) value occupies — Neo4j's
/// `GenericKey.BIGGEST_STATIC_SIZE`, the worst case its own validator
/// prices unmapped categories at. The arms below that cannot be property
/// values (property admission rejects them before storage) return it.
const BIGGEST_STATIC_SIZE: usize = 32;

/// Validate the boundary slice's touched entities against every range
/// index's key-size cap (ADR-0764). The slice's entity guard runs first,
/// so a boundary that touched no entity pays no fact resolution; the
/// walk is touched entities × range facts and stops at the first
/// over-cap entry. An entity enters the check only when it carries the
/// index's labels or type under Neo4j's index membership — a node that
/// carries any of a node index's labels (the single-label index's one
/// label, or any label of the disjunctive `A|B` form), a relationship
/// whose type is one of a relationship index's types — and holds
/// every indexed property, the same membership that puts it in the index;
/// it is judged on its final overlay state, so a label added after a
/// property, or the property that completes a composite tuple, is checked
/// the same way as the property itself.
pub(super) fn validate_index_key_sizes(
    graph: &ExecGraph<'_>,
    slice: &ValidationSlice,
) -> Result<()> {
    if !slice.touches_entities() {
        return Ok(());
    }
    for facts in graph
        .index_facts()?
        .into_iter()
        .filter(|facts| facts.kind == IndexKindSpec::Range)
    {
        if facts.relationship {
            walk_rels(graph, &slice.rels, &facts)?;
        } else {
            walk_nodes(graph, &slice.nodes, &facts)?;
        }
    }
    Ok(())
}

/// The node walk: membership under Neo4j's disjunctive-label index
/// semantics — the node carries any of the index's labels (for the
/// single-label index, the one label, which is also the engine's own
/// containment rule; for the `A|B` form, every member Neo4j indexes).
/// The label check is in place — no label list is cloned.
fn walk_nodes(graph: &ExecGraph<'_>, ids: &BTreeSet<i64>, facts: &IndexFacts) -> Result<()> {
    for &id in ids {
        graph.cancel_tick()?;
        let member = facts
            .labels
            .iter()
            .any(|label| graph.node_has_label(id, label) == Some(true));
        if member {
            check_entry(facts, |key| graph.node_prop(id, key))?;
        }
    }
    Ok(())
}

/// The relationship walk: the relationship's single type against the
/// index's types, compared without cloning the type string.
fn walk_rels(graph: &ExecGraph<'_>, ids: &BTreeSet<i64>, facts: &IndexFacts) -> Result<()> {
    for &id in ids {
        graph.cancel_tick()?;
        let member = graph.rel_type_shared(id).is_some_and(|rel_type| {
            facts
                .labels
                .iter()
                .any(|label| label.as_str() == &*rel_type)
        });
        if member {
            check_entry(facts, |key| graph.rel_prop(id, key))?;
        }
    }
    Ok(())
}

/// One entity's entry under one index: the complete indexed tuple's key
/// size, summed per slot — no tuple materialized. A missing indexed
/// property keeps the entity out of the index, so it is out of the check
/// too.
fn check_entry(facts: &IndexFacts, prop: impl Fn(&str) -> Option<Value>) -> Result<()> {
    let mut size = ENTITY_ID_SIZE;
    for key in &facts.properties {
        let Some(value) = prop(key) else {
            return Ok(());
        };
        size += TYPE_ID_SIZE + key_value_size(&value, KeyLevel::Slot);
    }
    if size > RANGE_INDEX_KEY_VALUE_SIZE_CAP {
        return Err(index_key_size_error(&facts.name, size));
    }
    Ok(())
}

/// The over-cap rejection (ADR-0764 §4): Neo4j's `ArgumentError` class
/// leading the payload the bindings' nested-class scan reads, then
/// Neo4j's sentence with the computed size and the index's name — without
/// the element id, which is Neo4j's own rendering.
fn index_key_size_error(index: &str, size: usize) -> Error {
    Error::execution(format!(
        "{}: The property value size: {size} is too large for the index: \
         `{index}` you are trying to add it to. See the Operations Manual \
         for index limitations",
        NestedErrorClass::ArgumentError.as_str(),
    ))
}

/// Which encoding level a value is priced for: a top-level index slot, or
/// an element inside a storable list — the one axis the Neo4j key
/// encodings differ on.
#[derive(Clone, Copy, PartialEq, Eq)]
enum KeyLevel {
    /// A slot of the index key itself: numbers carry their minimal box
    /// behind a type byte; a list carries the array fields plus its
    /// elements; a vector carries its dimension header.
    Slot,
    /// An element of a storable list: a number element is the raw 8-byte
    /// box the array's single number-type token already names, and no
    /// container shape can be a list element.
    Element,
}

/// The bytes one property value occupies inside a native range index key
/// at `level` — Neo4j's `GenericKey` value-size table (ADR-0764 §1), each
/// value shape priced once with its per-level sizes: a string is its
/// UTF-8 length behind a 2-byte length field, a list adds a 2-byte array
/// length plus one number-type token when it holds numbers, and every
/// other scalar carries its Neo4j static size at both levels.
fn key_value_size(value: &Value, level: KeyLevel) -> usize {
    match value {
        Value::String(s) => 2 + s.len(),
        Value::Bool(_) => 1,
        // A number is its minimal box behind a type byte at a slot
        // (Neo4j's `RawBits`: byte, short, int, long — a Cypher float is a
        // double); a list's number elements are the raw 8-byte boxes the
        // array's single type token already names.
        Value::Int(i) => match level {
            KeyLevel::Slot => 1 + number_box(*i),
            KeyLevel::Element => 8,
        },
        Value::Float(_) => match level {
            KeyLevel::Slot => 9,
            KeyLevel::Element => 8,
        },
        Value::Temporal(temporal) => temporal_key_size(temporal),
        Value::Point(point) => 3 + point_dimensions(point) * 8,
        Value::Uuid(_) => 16,
        // A byte array is a number array of one-byte elements: the 2-byte
        // array length, the number-type token and a byte per element
        // (ADR-0915; the boundary matches Neo4j's, 8163 bytes fit a range
        // index entry and 8164 do not). A list never holds one, so only
        // the slot level occurs.
        Value::Bytes(b) => 3 + b.len(),
        Value::Vector { coord, coords } => match level {
            KeyLevel::Slot => 4 + vector_coordinate_bytes(coord, coords),
            KeyLevel::Element => BIGGEST_STATIC_SIZE,
        },
        Value::List(items) => match level {
            KeyLevel::Slot => {
                let elements: usize = items
                    .iter()
                    .map(|item| key_value_size(item, KeyLevel::Element))
                    .sum();
                // A numeric list carries one number-type token for the
                // whole array (a Cypher integer list is a long array, a
                // float list a double array).
                let number_token = items
                    .iter()
                    .any(|item| matches!(item, Value::Int(_) | Value::Float(_)))
                    as usize;
                2 + number_token + elements
            }
            KeyLevel::Element => BIGGEST_STATIC_SIZE,
        },
        // A storable list holds one level of homogeneous scalars, so
        // these shapes never appear at the element level; at slot level
        // property admission rejects them before storage, so they never
        // reach an index either. Neo4j's own validator prices an unmapped
        // category at its biggest static size.
        Value::Null | Value::Map(_) | Value::Node(_) | Value::Relationship(_) | Value::Path(_) => {
            BIGGEST_STATIC_SIZE
        }
    }
}

/// The static key size of one temporal value — Neo4j's `Types` size
/// constants: epoch-day date and nano-of-day local time are one long; a
/// zoned time or a local datetime adds one int; a zoned datetime adds
/// two; a duration is its four fields.
fn temporal_key_size(temporal: &Temporal) -> usize {
    match temporal {
        Temporal::Date(_) | Temporal::CivilDate { .. } | Temporal::LocalTime(_) => 8,
        Temporal::Time { .. } | Temporal::LocalDateTime(_) | Temporal::CivilDateTime { .. } => 12,
        Temporal::DateTime { .. } | Temporal::CivilZoned(_) => 16,
        Temporal::Duration { .. } => 28,
    }
}

/// The raw-bits width of the minimal Java box an integer fits in —
/// Neo4j's `NumberType.numberKeySize`.
fn number_box(value: i64) -> usize {
    match value {
        -128..=127 => 1,
        -32_768..=32_767 => 2,
        -2_147_483_648..=2_147_483_647 => 4,
        _ => 8,
    }
}

/// The coordinate count of a point — 3 with a z coordinate, else 2.
fn point_dimensions(point: &relate_core::PointValue) -> usize {
    2 + point.z.is_some() as usize
}

/// The bytes one packed vector's coordinates occupy in its key: the
/// coordinate-kind's element size times the coordinate count.
fn vector_coordinate_bytes(
    coord: &relate_core::VectorCoordKind,
    coords: &relate_model::VectorCoords,
) -> usize {
    let element = match coord {
        relate_core::VectorCoordKind::Int8 => 1,
        relate_core::VectorCoordKind::Int16
        | relate_core::VectorCoordKind::Float16
        | relate_core::VectorCoordKind::BFloat16 => 2,
        relate_core::VectorCoordKind::Int32 | relate_core::VectorCoordKind::Float32 => 4,
        relate_core::VectorCoordKind::Int64 | relate_core::VectorCoordKind::Float64 => 8,
    };
    let dimensions = match coords {
        relate_model::VectorCoords::F32(xs) => xs.len(),
        relate_model::VectorCoords::F64(xs) => xs.len(),
        relate_model::VectorCoords::Int(xs) => xs.len(),
        relate_model::VectorCoords::F16(xs) => xs.len(),
        relate_model::VectorCoords::Bf16(xs) => xs.len(),
    };
    element * dimensions
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::test_support::{error_of, exec_autocommit};
    use crate::graph::Graph;

    /// A string of `n` ASCII characters, spelled the way the statements
    /// below build one. A local spelling, not a shared helper: the
    /// integration twin builds the same statement through a different
    /// crate's test tree, and one `format!` line is smaller than the
    /// cross-crate home the idiom would need.
    fn chars(n: usize) -> String {
        format!("reduce(s = '', i IN range(1, {n}) | s + 'x')")
    }

    /// The one message assertion: the class token, the computed size, the
    /// index's name, and Neo4j's trailing sentence.
    fn assert_size_error(text: &str, size: usize, index: &str) {
        assert_eq!(
            text,
            format!(
                "ArgumentError: The property value size: {size} is too large for the index: \
                 `{index}` you are trying to add it to. See the Operations Manual \
                 for index limitations"
            )
        );
    }

    /// The value-size table (ADR-0764 §1) against the Neo4j encodings it
    /// mirrors: one row per value shape and level, sized by the source
    /// constants.
    #[test]
    fn value_sizes_match_the_neo4j_key_encoding() {
        let slot = |value| key_value_size(&value, KeyLevel::Slot);
        let element = |value| key_value_size(&value, KeyLevel::Element);
        // A string is its UTF-8 length behind a 2-byte length field, at
        // either level.
        assert_eq!(slot(Value::String("".into())), 2);
        assert_eq!(slot(Value::String("abc".into())), 5);
        assert_eq!(element(Value::String("abc".into())), 5);
        // A number is its minimal box behind a type byte at a slot, and
        // the raw 8-byte box as a list element.
        assert_eq!(slot(Value::Int(1)), 2);
        assert_eq!(slot(Value::Int(30_000)), 3);
        assert_eq!(slot(Value::Int(2_000_000_000)), 5);
        assert_eq!(slot(Value::Int(3_000_000_000)), 9);
        assert_eq!(slot(Value::Float(1.5)), 9);
        assert_eq!(element(Value::Int(3_000_000_000)), 8);
        assert_eq!(element(Value::Float(1.5)), 8);
        assert_eq!(slot(Value::Bool(true)), 1);
        assert_eq!(slot(Value::Uuid(1)), 16);
        assert_eq!(slot(Value::Bytes(Vec::<u8>::new().into())), 3);
        assert_eq!(slot(Value::Bytes(vec![0u8; 8164].into())), 8167);
        assert_eq!(
            slot(Value::temporal(Temporal::Duration {
                months: 1,
                days: 0,
                nanos: 0
            })),
            28
        );
        assert_eq!(
            slot(Value::point(relate_core::PointValue::cartesian_2d(
                1.0, 2.0
            ))),
            19
        );
        assert_eq!(
            slot(Value::point(relate_core::PointValue::cartesian_3d(
                1.0, 2.0, 3.0
            ))),
            27
        );
        // A list adds its array length, one number-type token for a
        // numeric list (every element the raw 8-byte box), and each
        // element's own size.
        assert_eq!(
            slot(Value::List(vec![Value::Int(1), Value::Int(2)].into())),
            2 + 1 + 16
        );
        assert_eq!(
            slot(Value::List(vec![Value::Float(1.0), Value::Int(2)].into())),
            2 + 1 + 16
        );
        assert_eq!(
            slot(Value::List(
                vec![Value::String("ab".into()), Value::String("c".into())].into()
            )),
            2 + 4 + 3
        );
        assert_eq!(slot(Value::List(vec![Value::Bool(true)].into())), 2 + 1);
        assert_eq!(
            slot(Value::List(
                vec![Value::temporal(Temporal::Date(
                    chrono::NaiveDate::from_ymd_opt(2026, 12, 3).unwrap(),
                ))]
                .into()
            )),
            2 + 8
        );
    }

    /// A string over the cap on a range-indexed property fails the
    /// statement with the size, the index's name and Neo4j's sentence —
    /// the parity repro (a 10000-character name on `:G(name)`) — and the
    /// refused statement writes nothing.
    #[test]
    fn a_string_over_the_cap_on_a_range_index_fails() {
        let g = Graph::default();
        exec_autocommit(&g, "CREATE RANGE INDEX g_name FOR (n:G) ON (n.name)").unwrap();
        let statement = format!("CREATE (:G {{name: {}}})", chars(10_000));
        assert_size_error(&error_of(exec_autocommit(&g, &statement)), 10_011, "g_name");
        let count = exec_autocommit(&g, "MATCH (n:G) RETURN count(n) AS c").unwrap();
        assert_eq!(count.rows, vec![vec![Value::Int(0)]]);
    }

    /// The exact single-property boundary: a UTF-8 length of 8164 is the
    /// 8175-byte cap exactly (8 entity id + 1 type + 2 length + 8164), and
    /// one more character crosses it.
    #[test]
    fn the_single_property_boundary_is_the_cap_exactly() {
        let g = Graph::default();
        exec_autocommit(&g, "CREATE RANGE INDEX g_name FOR (n:G) ON (n.name)").unwrap();
        exec_autocommit(&g, &format!("CREATE (:G {{name: {}}})", chars(8164))).unwrap();
        let statement = format!("CREATE (:G {{name: {}}})", chars(8165));
        assert_size_error(&error_of(exec_autocommit(&g, &statement)), 8176, "g_name");
    }

    /// A composite's boundary shifts by its other slots: an integer slot
    /// costs 3 key bytes, so the name's own ceiling drops to 8161.
    #[test]
    fn a_composite_boundary_shifts_by_the_other_slots() {
        let g = Graph::default();
        exec_autocommit(&g, "CREATE RANGE INDEX g_pair FOR (n:G) ON (n.name, n.age)").unwrap();
        exec_autocommit(
            &g,
            &format!("CREATE (:G {{name: {}, age: 1}})", chars(8161)),
        )
        .unwrap();
        let statement = format!("CREATE (:G {{name: {}, age: 1}})", chars(8162));
        assert_size_error(&error_of(exec_autocommit(&g, &statement)), 8176, "g_pair");
        // Without the second property the entity is not in the composite
        // index at all, so the name alone is unchecked here.
        exec_autocommit(&g, &format!("CREATE (:G {{name: {}}})", chars(9_000))).unwrap();
    }

    /// The same value on a property no index covers commits — the limit
    /// is the index's, not the property store's.
    #[test]
    fn a_large_string_on_a_non_indexed_property_commits() {
        let g = Graph::default();
        exec_autocommit(&g, "CREATE RANGE INDEX g_name FOR (n:G) ON (n.name)").unwrap();
        exec_autocommit(
            &g,
            &format!("CREATE (:G {{name: 'a', bio: {}}})", chars(10_000)),
        )
        .unwrap();
    }

    /// A TEXT index does not carry the range cap (its Lucene term limit is
    /// its own), so a string the range cap would refuse commits under a
    /// text index alone.
    #[test]
    fn a_text_index_alone_does_not_check() {
        let g = Graph::default();
        exec_autocommit(&g, "CREATE TEXT INDEX g_text FOR (n:G) ON (n.name)").unwrap();
        exec_autocommit(&g, &format!("CREATE (:G {{name: {}}})", chars(10_000))).unwrap();
    }

    /// A uniqueness constraint's backing index checks like a range index
    /// and names the constraint.
    #[test]
    fn a_uniqueness_backing_index_checks() {
        let g = Graph::default();
        exec_autocommit(
            &g,
            "CREATE CONSTRAINT uq FOR (n:G) REQUIRE n.name IS UNIQUE",
        )
        .unwrap();
        let statement = format!("CREATE (:G {{name: {}}})", chars(10_000));
        assert_size_error(&error_of(exec_autocommit(&g, &statement)), 10_011, "uq");
    }

    /// A relationship range index checks a relationship property the same
    /// way.
    #[test]
    fn a_relationship_range_index_checks() {
        let g = Graph::default();
        exec_autocommit(&g, "CREATE RANGE INDEX r_role FOR ()-[r:R]-() ON (r.role)").unwrap();
        let statement = format!("CREATE (:A)-[:R {{role: {}}}]->(:B)", chars(10_000));
        assert_size_error(&error_of(exec_autocommit(&g, &statement)), 10_011, "r_role");
    }

    /// A label added after the property puts the existing value into the
    /// label's index, so the same refusal comes from the label write.
    #[test]
    fn a_label_added_after_the_property_checks() {
        let g = Graph::default();
        exec_autocommit(&g, "CREATE RANGE INDEX g_name FOR (n:G) ON (n.name)").unwrap();
        let statement = format!("CREATE (n {{name: {}}}) SET n:G", chars(10_000));
        assert_size_error(&error_of(exec_autocommit(&g, &statement)), 10_011, "g_name");
    }

    /// A multi-label range index (`A|B`) takes Neo4j's disjunctive-label
    /// membership — a node carrying either label is an index member — so
    /// the over-cap name refuses under either label alone and under both.
    #[test]
    fn a_multi_label_index_takes_the_neo4j_membership() {
        let g = Graph::default();
        exec_autocommit(&g, "CREATE RANGE INDEX ab_name FOR (n:A|B) ON (n.name)").unwrap();
        // Only `A`: still a member of Neo4j's `A|B` index, so the name
        // refuses.
        let either = format!("CREATE (:A {{name: {}}})", chars(10_000));
        assert_size_error(&error_of(exec_autocommit(&g, &either)), 10_011, "ab_name");
        // Both labels: a member the same way.
        let both = format!("CREATE (:A:B {{name: {}}})", chars(10_000));
        assert_size_error(&error_of(exec_autocommit(&g, &both)), 10_011, "ab_name");
    }

    /// A list of strings is priced per element, so a list whose elements
    /// sum past the cap fails while no single element does.
    #[test]
    fn a_string_list_over_the_cap_fails() {
        let g = Graph::default();
        exec_autocommit(&g, "CREATE RANGE INDEX g_name FOR (n:G) ON (n.name)").unwrap();
        // 2000 ten-character elements: 2 + 2000 * (2 + 10) = 24002 key
        // bytes for the value alone.
        let list = "reduce(a = [], i IN range(1, 2000) | a + ['xxxxxxxxxx'])";
        let statement = format!("CREATE (:G {{name: {list}}})");
        assert_size_error(
            &error_of(exec_autocommit(&g, &statement)),
            8 + 1 + 24_002,
            "g_name",
        );
    }

    /// The boundary reads the final state, so a statement that writes an
    /// over-cap value and repairs it in a later clause commits — the one
    /// documented divergence from Neo4j's per-write validation
    /// (ADR-0764, accepted with the write-verb shape it buys).
    #[test]
    fn a_same_statement_repair_commits() {
        let g = Graph::default();
        exec_autocommit(&g, "CREATE RANGE INDEX g_name FOR (n:G) ON (n.name)").unwrap();
        exec_autocommit(
            &g,
            &format!("CREATE (n:G {{name: {}}}) SET n.name = 'x'", chars(10_000)),
        )
        .unwrap();
    }

    /// A store with no range index pays nothing: the boundary resolves
    /// the facts once and stops at the empty set.
    #[test]
    fn no_range_index_no_check() {
        let g = Graph::default();
        exec_autocommit(&g, &format!("CREATE (:G {{name: {}}})", chars(10_000))).unwrap();
    }
}
