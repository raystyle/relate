//! The `structured` folder codec child: serves `relate-codec/1` on stdio.

#![forbid(unsafe_code)]

fn main() {
    relate_wire::codec::serve(relate_storage_codec_structured::StructuredCodec::open);
}
