//! Cross-kind protocol-compatibility refusal (ADR-0431 §8, ADR-0447,
//! ADR-0834 §5): one fail-closed check and one refusal sentence shared by
//! single-kind manifest validation (`PackagePayload::check_protocol`) and
//! multi-kind pre-download channel resolution.

use relate_formatter::sanitize_error_text;

/// A package declaring a protocol this host does not speak — never a
/// negotiation. Untrusted package fields (`name`, `version`, `declared`)
/// are sanitized once at construction so [`Display`](std::fmt::Display) is
/// a pure render that cannot leak raw control bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtocolMismatch {
    name: String,
    version: String,
    declared: String,
    first_served: &'static str,
    other_served: Vec<&'static str>,
}

impl ProtocolMismatch {
    /// Refuse when `declared` matches neither `first_served` nor any entry of
    /// `other_served`, owning the one protocol-mismatch wording for both
    /// single-kind and multi-kind checks. Taking `first_served` separately
    /// guarantees a non-empty served set at compile time so
    /// [`Display`](std::fmt::Display) never renders an empty list.
    pub fn check(
        name: &str,
        version: &str,
        declared: &str,
        first_served: &'static str,
        other_served: &[&'static str],
    ) -> Result<(), Self> {
        if declared == first_served || other_served.contains(&declared) {
            return Ok(());
        }
        Err(Self {
            name: sanitize_error_text(name),
            version: sanitize_error_text(version),
            declared: sanitize_error_text(declared),
            first_served,
            other_served: other_served.to_vec(),
        })
    }
}

impl std::fmt::Display for ProtocolMismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "package '{}' {} speaks protocol '{}', but this host speaks '{}'",
            self.name, self.version, self.declared, self.first_served
        )?;
        for protocol in &self.other_served {
            write!(f, ", '{protocol}'")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_mismatch_checks_membership_formats_served_and_sanitizes_inputs() {
        assert!(ProtocolMismatch::check("pkg", "1.0.0", "a", "a", &[]).is_ok());
        assert!(ProtocolMismatch::check("pkg", "1.0.0", "b", "a", &["b"]).is_ok());

        let single = ProtocolMismatch::check("pkg", "1.0.0", "old", "a", &[]).unwrap_err();
        assert_eq!(
            single.to_string(),
            "package 'pkg' 1.0.0 speaks protocol 'old', but this host speaks 'a'"
        );

        let multiple = ProtocolMismatch::check("pkg", "1.0.0", "old", "a", &["b"]).unwrap_err();
        assert_eq!(
            multiple.to_string(),
            "package 'pkg' 1.0.0 speaks protocol 'old', but this host speaks 'a', 'b'"
        );

        let hostile =
            ProtocolMismatch::check("p\nkg", "1.0\x1b", "bad\rproto", "a", &[]).unwrap_err();
        assert_eq!(
            hostile.to_string(),
            "package 'p kg' 1.0 speaks protocol 'bad proto', but this host speaks 'a'"
        );
    }
}
