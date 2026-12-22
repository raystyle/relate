//! The connection's negotiated dialect (ADR-0329, ADR-0484) and its
//! capability methods: Bolt 4.4 carries negotiated `patch_bolt` patches;
//! Bolt 5.4 carries none. A leaf beside `version`.

use crate::patches::{BoltPatch, BoltPatches};
use crate::version::BoltVersion;

/// The connection's negotiated dialect (ADR-0329, ADR-0484).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Dialect {
    /// Bolt 4.4 with its negotiated `patch_bolt` set (ADR-0329).
    V4_4 { patches: BoltPatches },
    /// Bolt 5.4 (ADR-0484): no `patch_bolt` axis exists at 5.x.
    V5_4,
}

impl Dialect {
    /// The initial dialect for `version`, with no patches negotiated yet.
    pub(crate) const fn for_version(version: BoltVersion) -> Self {
        match version {
            BoltVersion::V4_4 => Self::V4_4 {
                patches: BoltPatches::NONE,
            },
            BoltVersion::V5_4 => Self::V5_4,
        }
    }

    /// The negotiated Bolt version.
    pub(crate) const fn version(self) -> BoltVersion {
        match self {
            Self::V4_4 { .. } => BoltVersion::V4_4,
            Self::V5_4 => BoltVersion::V5_4,
        }
    }

    /// Whether this dialect speaks the 5.x session protocol (ADR-0484).
    pub(crate) fn speaks_5x(self) -> bool {
        self.version().speaks_5x()
    }

    /// Whether the ending SUCCESS carries the `statuses` list beside the
    /// legacy notifications (ADR-0941): a 5.x connection only, so a 4.4
    /// connection's summary stays exactly what it was.
    pub(crate) fn carries_gql_statuses(self) -> bool {
        self.speaks_5x()
    }

    /// Apply negotiated `patch_bolt` patches on Bolt 4.4 and return the
    /// HELLO SUCCESS metadata names; a no-op returning `None` on Bolt 5.4.
    pub(crate) fn negotiate_patches(
        &mut self,
        requested: BoltPatches,
    ) -> Option<Vec<&'static str>> {
        match self {
            Self::V4_4 { patches } => {
                *patches = requested;
                patches.hello_metadata()
            }
            Self::V5_4 => None,
        }
    }

    /// Whether the UTC DateTime structures `0x49`/`0x69` apply on this
    /// connection: negotiated through the 4.4 `utc` patch (ADR-0329) or
    /// unconditionally on a 5.x connection (ADR-0484 decision 7).
    pub(crate) fn utc_datetime_structures(self) -> bool {
        match self {
            Self::V4_4 { patches } => patches.applies(BoltPatch::Utc),
            Self::V5_4 => true,
        }
    }

    /// Whether the graph structures carry element-id fields (ADR-0484
    /// decision 6): the 5.x structures do, the 4.4 ones do not.
    pub(crate) fn element_ids(self) -> bool {
        self.speaks_5x()
    }

    #[cfg(test)]
    pub(crate) fn plain_44() -> Self {
        Self::for_version(BoltVersion::V4_4)
    }

    #[cfg(test)]
    pub(crate) fn utc_44() -> Self {
        Self::V4_4 {
            patches: BoltPatches::utc(),
        }
    }

    #[cfg(test)]
    pub(crate) fn at_5_4() -> Self {
        Self::for_version(BoltVersion::V5_4)
    }
}
