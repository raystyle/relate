//! Per-kind token ids (ADR-0900): one dense `u32` id space each for labels,
//! relationship types and property keys, so a label id cannot be passed
//! where a property key is expected. [`LabelSetId`] is the same typed-id
//! shape for an interned *set* of label ids (ADR-0900 decision 7).
//!
//! Only the engine's token dictionaries mint these (they hand out ids dense
//! from 0 in first-seen order); everything else receives and forwards them.

macro_rules! token_id {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        #[repr(transparent)]
        pub struct $name(u32);

        impl $name {
            /// Wraps a raw dictionary id. Called by the dictionary that
            /// minted `raw`, and by decoders of ids it minted.
            #[inline]
            pub const fn from_raw(raw: u32) -> Self {
                Self(raw)
            }

            /// The raw dictionary id.
            #[inline]
            pub const fn raw(self) -> u32 {
                self.0
            }

            /// The id as a table index.
            #[inline]
            pub const fn index(self) -> usize {
                self.0 as usize
            }
        }
    };
}

token_id!(
    /// A node label's id in the label dictionary.
    ///
    /// The kinds do not convert: a label id is rejected where a property-key
    /// id is expected (ADR-0900 decision 2).
    ///
    /// ```compile_fail
    /// use relate_names::{LabelId, PropKeyId};
    ///
    /// fn wants_key(_: PropKeyId) {}
    /// wants_key(LabelId::from_raw(0));
    /// ```
    LabelId
);
token_id!(
    /// A relationship type's id in the relationship-type dictionary.
    ///
    /// The kinds do not convert: a relationship-type id is rejected where a
    /// label id is expected (ADR-0900 decision 2).
    ///
    /// ```compile_fail
    /// use relate_names::{LabelId, RelTypeId};
    ///
    /// fn wants_label(_: LabelId) {}
    /// wants_label(RelTypeId::from_raw(0));
    /// ```
    RelTypeId
);
token_id!(
    /// A property key's id in the property-key dictionary.
    ///
    /// The kinds do not convert: a property-key id is rejected where a label
    /// id or a relationship-type id is expected (ADR-0900 decision 2).
    ///
    /// ```compile_fail
    /// use relate_names::{LabelId, PropKeyId};
    ///
    /// fn wants_label(_: LabelId) {}
    /// wants_label(PropKeyId::from_raw(0));
    /// ```
    ///
    /// ```compile_fail
    /// use relate_names::{PropKeyId, RelTypeId};
    ///
    /// fn wants_rel_type(_: RelTypeId) {}
    /// wants_rel_type(PropKeyId::from_raw(0));
    /// ```
    PropKeyId
);
token_id!(
    /// An interned node label set's id in the label-set table (ADR-0900
    /// decision 7) — not a name, the id of a hash-consed sorted set of
    /// [`LabelId`]s. Set 0 is the empty set.
    ///
    /// The kinds do not convert: a label-set id is rejected where a label id
    /// is expected.
    ///
    /// ```compile_fail
    /// use relate_names::{LabelId, LabelSetId};
    ///
    /// fn wants_label(_: LabelId) {}
    /// wants_label(LabelSetId::from_raw(0));
    /// ```
    LabelSetId
);
