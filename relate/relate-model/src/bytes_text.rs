//! The one text form of a byte array (ADR-0915): standard base64 with
//! padding. The durable tags (`__type: "bytes"`, the tagged WAL and
//! checkpoint JSON) and the wire JSON all spell a byte array this way, and
//! every decode is strict.

use base64::engine::general_purpose::STANDARD;
use base64::Engine;

/// Standard padded base64 of `bytes`.
pub fn bytes_to_base64(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}

/// The bytes `text` spells, or `None` when it is not standard padded
/// base64 (a missing pad, a character outside the alphabet and
/// non-canonical trailing bits are all refused).
pub fn bytes_from_base64(text: &str) -> Option<Vec<u8>> {
    STANDARD.decode(text).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_and_refuses_loose_spellings() {
        for raw in [&[][..], &[0], &[0, 255], &[1, 2, 3]] {
            assert_eq!(bytes_from_base64(&bytes_to_base64(raw)).unwrap(), raw);
        }
        assert_eq!(bytes_to_base64(&[0, 255]), "AP8=");
        for bad in ["AP8", "AP-=", "AP9=", "A", "AP8=="] {
            assert_eq!(bytes_from_base64(bad), None, "{bad}");
        }
    }
}
