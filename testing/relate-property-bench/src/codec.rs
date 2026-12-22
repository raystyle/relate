//! The record codec a layout implements and the benchmark drives; the one
//! module both [`crate::layout`] and [`crate::bench`] depend on.

use relate::Value;

/// One layout's record type and its operations.
pub trait Codec {
    const NAME: &'static str;
    type Rec;
    /// Encode properties sorted ascending by key id.
    fn encode(props: &[(u32, Value)]) -> Self::Rec;
    /// Bytes the layout itself defines, with no allocator overhead.
    fn analytic_bytes(rec: &Self::Rec) -> usize;
    /// Owned point read.
    fn get(rec: &Self::Rec, key: u32) -> Option<Value>;
    /// Borrowed integer read: no allocation, `None` unless an integer.
    fn get_int(rec: &Self::Rec, key: u32) -> Option<i64>;
    fn decode(rec: &Self::Rec) -> Vec<(u32, Value)>;
}
