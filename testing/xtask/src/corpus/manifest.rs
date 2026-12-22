//! `bug.toml`: one corpus bug's manifest (ADR-0995).
//!
//! The file is a restricted TOML subset: `key = value` lines whose values
//! are JSON-spelled strings, integers or arrays (valid TOML either way), `#`
//! comment lines and blank lines. The reader needs no TOML dependency, the
//! same shape the golden-store records use. Unknown keys are refused.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::Value;

/// How a bug is injected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Kind {
    /// A runtime switch in the materialized tree (`inject.patch`).
    Switch,
    /// A plain revert for the static lane (`revert.patch`).
    Static,
}

/// How the trigger predicate is derived (ADR-0995 decision 5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum PredicateKind {
    Guard,
    Dual,
    PanicPrecondition,
    ReachOnly,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Manifest {
    pub(crate) id: String,
    /// Pull request numbers only: the corpus carries no tracker ids.
    pub(crate) prs: Vec<u64>,
    pub(crate) fix_sha: String,
    pub(crate) class: String,
    pub(crate) components: Vec<String>,
    pub(crate) kind: Kind,
    /// The main commit of the last verified port.
    pub(crate) base_sha: String,
    pub(crate) port_tier: u8,
    /// `package::test_filter` entries: the witness tests.
    pub(crate) witness: Vec<String>,
    /// Every test function the fix added (hindsight-free detect excludes them).
    pub(crate) fix_tests: Vec<String>,
    pub(crate) predicate_kind: PredicateKind,
    pub(crate) status: String,
}

/// Text that must never appear in a corpus file: the repository is public
/// and the corpus carries pull request numbers only.
const FORBIDDEN: &[&str] = &["REL8-", "LABS-", "CIP-"];

/// An id like `B123` or `FX1`: capital letters then digits.
fn valid_id(id: &str) -> bool {
    let letters = id.chars().take_while(char::is_ascii_uppercase).count();
    letters > 0 && id.len() > letters && id[letters..].chars().all(|c| c.is_ascii_digit())
}

pub(crate) fn parse(text: &str) -> Result<Manifest, String> {
    if let Some(bad) = FORBIDDEN.iter().find(|f| text.contains(**f)) {
        return Err(format!(
            "the manifest names `{bad}`: pull request numbers only"
        ));
    }
    let mut map: BTreeMap<String, Value> = BTreeMap::new();
    for (n, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = line
            .split_once(" = ")
            .ok_or_else(|| format!("line {}: expected `key = value`", n + 1))?;
        let value: Value = serde_json::from_str(value)
            .map_err(|e| format!("line {}: `{key}` is not a JSON-spelled value: {e}", n + 1))?;
        if map.insert(key.to_string(), value).is_some() {
            return Err(format!("line {}: duplicate key `{key}`", n + 1));
        }
    }
    let manifest: Manifest = serde_json::from_value(Value::Object(map.into_iter().collect()))
        .map_err(|e| format!("manifest: {e}"))?;
    if !valid_id(&manifest.id) {
        return Err(format!(
            "id `{}` is not capital letters then digits",
            manifest.id
        ));
    }
    if manifest.witness.is_empty() {
        return Err("a bug with no witness test cannot be verified".into());
    }
    for w in &manifest.witness {
        if !w.contains("::") {
            return Err(format!("witness `{w}` is not `package::test_filter`"));
        }
    }
    if !(1..=5).contains(&manifest.port_tier) {
        return Err(format!("port_tier {} is not 1..=5", manifest.port_tier));
    }
    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) const GOOD: &str = r#"
# a manifest
id = "FX1"
prs = [1546]
fix_sha = "abc"
class = "WRONG-RESULT"
components = ["relate-core"]
kind = "switch"
base_sha = "def"
port_tier = 1
witness = ["relate-core::guard_rejects_long_input"]
fix_tests = ["guard_rejects_long_input"]
predicate_kind = "guard"
status = "verified"
"#;

    #[test]
    fn a_complete_manifest_parses() {
        let m = parse(GOOD).unwrap();
        assert_eq!(
            (m.id.as_str(), m.kind, m.port_tier),
            ("FX1", Kind::Switch, 1)
        );
        assert_eq!(m.predicate_kind, PredicateKind::Guard);
    }

    #[test]
    fn tracker_ids_are_refused() {
        let err = parse(&GOOD.replace("WRONG-RESULT", "REL8-12")).unwrap_err();
        assert!(err.contains("REL8-"), "{err}");
    }

    #[test]
    fn unknown_missing_and_duplicate_keys_are_refused() {
        assert!(parse(&format!("{GOOD}extra = 1\n")).is_err());
        assert!(parse(&GOOD.replace("status = \"verified\"\n", "")).is_err());
        assert!(parse(&format!("{GOOD}id = \"FX2\"\n"))
            .unwrap_err()
            .contains("duplicate"));
    }

    #[test]
    fn a_bad_id_or_witness_is_refused() {
        assert!(parse(&GOOD.replace("\"FX1\"", "\"fx1\"")).is_err());
        assert!(parse(&GOOD.replace("relate-core::guard", "guard")).is_err());
        assert!(parse(&GOOD.replace("[\"relate-core::guard_rejects_long_input\"]", "[]")).is_err());
        assert!(parse(&GOOD.replace("port_tier = 1", "port_tier = 9")).is_err());
    }
}
