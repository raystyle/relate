//! The persistence-codec test corpus, split by value family:
//! round-trips, offset strictness, fail-closed refusals.

mod offsets;
mod rejects;
mod roundtrip;

use super::*;
use crate::value::{GeometryValue, PointValue, VectorCoordKind};
use crate::vector::coords::VectorCoords;
use chrono::{Duration, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, TimeZone};
use indexmap::IndexMap;
