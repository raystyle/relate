//! The `lines-codec` child (ADR-0834): serves `relate-codec/1` on stdio
//! until the host closes stdin.

#![forbid(unsafe_code)]

fn main() {
    relate_wire::codec::serve(relate_codec_fixture::LinesCodec::open)
}
