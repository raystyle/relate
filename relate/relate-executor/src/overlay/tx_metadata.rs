//! The metadata a transaction carries (`tx.setMetaData` / `tx.getMetaData`).

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

use relate_core::{Value, ValueMap};

/// One transaction's attached metadata map: the value `tx.setMetaData`
/// replaces and `tx.getMetaData` reads. An explicit transaction owns one for
/// its whole life, so it ends with the commit or the rollback and the next
/// transaction starts empty; every other statement is its own transaction
/// and uses the view's own slot, so nothing survives the statement.
#[derive(Clone, Default)]
pub struct TxMetadata(Arc<RwLock<Arc<ValueMap>>>);

impl TxMetadata {
    fn read_guard(&self) -> std::sync::RwLockReadGuard<'_, Arc<ValueMap>> {
        self.0
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn write_guard(&self) -> std::sync::RwLockWriteGuard<'_, Arc<ValueMap>> {
        self.0
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Replace the attached map (never a merge).
    pub(crate) fn replace(&self, map: Arc<ValueMap>) {
        *self.write_guard() = map;
    }

    /// The attached map, the empty map when none was set.
    pub(crate) fn current(&self) -> Value {
        Value::Map(Arc::clone(&*self.read_guard()))
    }

    /// Convert the metadata map to a `BTreeMap<String, Value>`.
    pub fn to_btree_map(&self) -> BTreeMap<String, Value> {
        let map = Arc::clone(&*self.read_guard());
        (*map).clone().into()
    }
}
