//! The map-entity operand rule and its read, at the expression tier:
//! `keys()`, `properties()` and a map projection's target classify their
//! operand here once — NULL, a map, a node or a relationship — and read its
//! backing map from that typed classification, so the null policy, the
//! admitted kinds, the type-mismatch sentence, the entity store read and the
//! virtual-entity fallback have one home. Every unadmitted kind lands on the
//! typed mismatch error, never on a null or an empty map; the mismatch arm
//! names no kinds itself — [`camel_value_name`]'s exhaustive match is the
//! one place a new `Value` variant must be named.

use std::sync::Arc;

use relate_core::{
    camel_value_name, is_virtual_id, Error, Node, PropertyMap, Relationship, Result, Value,
};

use super::entity_access::EntityAccess;
use crate::overlay::ExecGraph;

/// A non-null map-entity operand, classified once by [`MapOperand::admit`]
/// (or [`MapOperand::classify`]); its one operation is
/// [`MapOperand::read`].
pub(super) struct MapOperand<'v> {
    value: &'v Value,
    kind: Kind<'v>,
}

/// The admitted kinds, each carrying its typed payload.
enum Kind<'v> {
    Map(&'v Arc<relate_core::ValueMap>),
    Node(&'v Node),
    Relationship(&'v Relationship),
}

impl<'v> MapOperand<'v> {
    /// The map-entity rule `keys()` and a map projection share: `None` for
    /// NULL (which propagates), the operand for a map or an entity, and
    /// the shared type mismatch for every other kind.
    pub(super) fn admit(v: &'v Value) -> Result<Option<Self>> {
        Self::classify(v, |other| {
            Error::map_entity_mismatch(camel_value_name(other))
        })
    }

    /// The one classification, with the caller's authored rejection for an
    /// unadmitted kind (`properties()` names itself in its own sentence).
    pub(super) fn classify(
        v: &'v Value,
        mismatch: impl FnOnce(&Value) -> Error,
    ) -> Result<Option<Self>> {
        let kind = match v {
            Value::Null => return Ok(None),
            Value::Map(map) => Kind::Map(map),
            Value::Node(node) => Kind::Node(node),
            Value::Relationship(rel) => Kind::Relationship(rel),
            other => return Err(mismatch(other)),
        };
        Ok(Some(Self { value: v, kind }))
    }

    /// The operand's backing map: a map's own entries, or an entity's store
    /// entry — classified first ([`EntityAccess::read`]: a batch deletion
    /// refused, a committed deletion the empty map), then the CIP-257
    /// policy ([`backing_properties`]) over the store read the kind selects
    /// (`reader` names the consumer in the internal error).
    pub(super) fn read(
        &self,
        graph: &ExecGraph<'_>,
        reader: &'static str,
    ) -> Result<BackingMap<'v>> {
        let committed_deleted = EntityAccess::read(
            graph,
            self.value,
            Some(crate::store::empty_properties()),
            || None,
        )?;
        if let Some(empty) = committed_deleted {
            return Ok(BackingMap(Resolved::Stored(empty)));
        }
        let (id, own, stored, entity) = match self.kind {
            Kind::Map(map) => return Ok(BackingMap(Resolved::Own(map))),
            Kind::Node(node) => (
                node.id,
                node.properties_arc(),
                graph.node(node.id).map(|fresh| fresh.into_properties()),
                "node",
            ),
            Kind::Relationship(rel) => (
                rel.id,
                rel.properties_arc(),
                graph.rel(rel.id).map(|fresh| fresh.into_properties()),
                "relationship",
            ),
        };
        backing_properties(id, own, stored)
            .map(|map| BackingMap(Resolved::Stored(map)))
            .ok_or_else(|| {
                Error::execution(format!("internal: {reader} {entity} has no store entry"))
            })
    }
}

/// A map-entity operand's resolved backing map, read only through
/// [`BackingMap::entries`] or [`BackingMap::into_value`]: which kind it
/// came from stays inside.
pub(super) struct BackingMap<'v>(Resolved<'v>);

/// A map's own entries, or an entity's store entry.
enum Resolved<'v> {
    Own(&'v Arc<relate_core::ValueMap>),
    Stored(Arc<PropertyMap>),
}

impl BackingMap<'_> {
    /// Every `(key, value)` entry, in key order.
    pub(super) fn entries(&self) -> Box<dyn Iterator<Item = (&String, &Value)> + '_> {
        match &self.0 {
            Resolved::Own(map) => Box::new(map.iter()),
            Resolved::Stored(map) => Box::new(map.iter()),
        }
    }

    /// The map as the value `properties()` returns: a map operand is shared
    /// as-is, a store entry converts through the canonical
    /// [`PropertyMap`] → map conversion.
    pub(super) fn into_value(self) -> Value {
        match self.0 {
            Resolved::Own(map) => Value::Map(Arc::clone(map)),
            Resolved::Stored(map) => Value::map(relate_core::ValueMap::from(&*map)),
        }
    }
}

/// CIP-257: the property map that backs an entity's reads. A virtual entity
/// — a synthesized value with a negative id and no store entry — carries its
/// own map; every other entity reads the store entry `stored` returns.
/// `None` means the value names an entry the store does not have.
///
/// The one policy behind `properties()` and `keys()`: `keys()` reads the
/// keys of the very map `properties()` returns, so a virtual entity can
/// never report one map's values under another map's keys.
fn backing_properties(
    id: i64,
    own: &Arc<PropertyMap>,
    stored: Option<Arc<PropertyMap>>,
) -> Option<Arc<PropertyMap>> {
    stored.or_else(|| is_virtual_id(id).then(|| Arc::clone(own)))
}

/// [`backing_properties`]' single-key sibling for a property read, which
/// must not materialize the whole map: the own-map fallback applies only to
/// a virtual entity, so a real id reads the store alone.
pub(super) fn virtual_own_prop(id: i64, own: &PropertyMap, key: &str) -> Option<Value> {
    is_virtual_id(id).then(|| own.get(key).cloned()).flatten()
}
