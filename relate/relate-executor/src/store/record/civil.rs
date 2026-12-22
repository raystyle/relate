//! The record tags of the civil packs: the one mapping between a
//! [`CivilTag`] and its tag byte, shared by the encoder and the reader.

pub(crate) use relate_core::temporal::civil_pack::{pack, unpack, CivilTag, UNPACKED_MAX};

use super::{TAG_DATE, TAG_DATETIME, TAG_DATETIME_OFFSET};

pub(super) const fn record_tag(tag: CivilTag) -> u8 {
    match tag {
        CivilTag::Date => TAG_DATE,
        CivilTag::DateTime => TAG_DATETIME,
        CivilTag::DateTimeOffset => TAG_DATETIME_OFFSET,
    }
}

pub(super) const fn civil_tag(tag: u8) -> Option<CivilTag> {
    match tag {
        TAG_DATE => Some(CivilTag::Date),
        TAG_DATETIME => Some(CivilTag::DateTime),
        TAG_DATETIME_OFFSET => Some(CivilTag::DateTimeOffset),
        _ => None,
    }
}
