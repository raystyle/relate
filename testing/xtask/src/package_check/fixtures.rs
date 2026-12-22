//! Cross-stage test fixtures: the closure and build evidence the stage
//! tests share. Compiled only under `cfg(test)`.

use super::evidence::{Artifact, BuildEvidence};
use crate::test_fixtures::{facade_publish_members, facade_workspace};
use crate::workspace::{Package, FACADE_DIR};
use std::path::{Path, PathBuf};

/// The fake workspace root every fixture path hangs from.
pub(super) const ROOT: &str = "/ws";

/// The fake extracted facade manifest the fixtures name.
pub(super) const FACADE_MANIFEST: &str = "/tmp/pkg/relate-1.0.0/Cargo.toml";

/// The fixture workspace root as a path.
pub(super) fn root() -> &'static Path {
    Path::new(ROOT)
}

/// The fixture manifest path of the workspace member in `dir`.
pub(super) fn member_manifest(dir: &str) -> String {
    format!("{ROOT}/{dir}/Cargo.toml")
}

/// One `compiler-artifact` record for `manifest` with the given target
/// kind, serialized by `serde_json` so escaping is its business.
pub(super) fn artifact_record(manifest: &str, kind: &str) -> String {
    serde_json::json!({
        "reason": "compiler-artifact",
        "manifest_path": manifest,
        "target": { "kind": [kind] },
        "filenames": [],
    })
    .to_string()
}

/// The four closure members the verification fixture mirrors: the
/// facade's normal and build edges, dev-only members left out.
pub(super) fn verification_closure() -> Vec<Package> {
    let workspace = facade_workspace();
    let members: Vec<Package> = facade_publish_members(&workspace)
        .into_iter()
        .filter(|package| package.dir != FACADE_DIR)
        .cloned()
        .collect();
    let names: Vec<&str> = members.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "relate-core",
            "relate-executor",
            "relate-markdown",
            "relate-model",
        ]
    );
    members
}

/// The artifacts a green build produces for `closure`, plus the
/// extracted facade's own. Every member's workspace manifest is derived
/// from its directory; one member's, named by `varied` (package name and
/// manifest path), is the entry a caller varies (workspace or registry
/// cache).
pub(super) fn verification_evidence(closure: &[Package], varied: (&str, &str)) -> BuildEvidence {
    let (varied_name, varied_manifest) = varied;
    let mut manifests: Vec<PathBuf> = closure
        .iter()
        .map(|package| {
            if package.name == varied_name {
                PathBuf::from(varied_manifest)
            } else {
                PathBuf::from(member_manifest(&package.dir))
            }
        })
        .collect();
    manifests.push(FACADE_MANIFEST.into());
    BuildEvidence {
        artifacts: manifests
            .into_iter()
            .map(|manifest| Artifact {
                manifest,
                files: Vec::new(),
            })
            .collect(),
        examples: 24,
    }
}
