//! Shared test fixtures and helpers for `xtask` unit tests.

use std::collections::BTreeSet;

use crate::workspace::{closure, Dep, DepKind, DepTarget, Package, FACADE_DIR};

pub(crate) fn fixture_id(dir: &str) -> String {
    format!("path+file:///ws/{dir}#1.0.0")
}

pub(crate) fn registry_id(name: &str) -> String {
    format!("registry+https://example/{name}#1.0.0")
}

fn dir_name(dir: &str) -> &str {
    dir.rsplit('/')
        .next()
        .filter(|segment| !segment.is_empty())
        .expect("fixture dir carries a non-empty last segment")
}

impl Package {
    /// Build a fixture workspace member from its workspace-relative
    /// directory and path dependencies `&(target_dir, kind)`.
    pub(crate) fn fixture(dir: &str, deps: &[(&str, DepKind)]) -> Self {
        let name = dir_name(dir);
        Self {
            id: fixture_id(dir),
            name: name.to_string(),
            dir: dir.to_string(),
            deps: deps
                .iter()
                .map(|(path, kind)| Dep {
                    name: dir_name(path).to_string(),
                    kind: *kind,
                    target: DepTarget::Path((*path).to_string()),
                })
                .collect(),
            roots: vec![format!("{dir}/src/lib.rs")],
        }
    }

    pub(crate) fn with_registry_dep(mut self, name: &str, kind: DepKind) -> Self {
        self.deps.push(Dep {
            name: name.to_string(),
            kind,
            target: DepTarget::Registry,
        });
        self
    }
}

/// The facade with normal, build and dev edges, a transitive chain, a
/// registry dependency, and members no closure reaches: the dev-only test
/// support (whose own normal edge cycles back), a dev-only surface, and an
/// unrelated surface.
pub(crate) fn facade_workspace() -> Vec<Package> {
    vec![
        Package::fixture(
            "relate/relate",
            &[
                ("relate/relate-core", DepKind::Normal),
                ("relate/relate-model", DepKind::Build),
                ("testing/relate-test-support", DepKind::Dev),
            ],
        )
        .with_registry_dep("serde", DepKind::Normal),
        Package::fixture(
            "relate/relate-core",
            &[("relate/relate-executor", DepKind::Normal)],
        ),
        Package::fixture(
            "relate/relate-executor",
            &[
                ("relate/relate-markdown", DepKind::Normal),
                ("surfaces/relate-formatter", DepKind::Dev),
            ],
        ),
        Package::fixture("relate/relate-markdown", &[]),
        Package::fixture("relate/relate-model", &[]),
        Package::fixture(
            "testing/relate-test-support",
            &[("relate/relate", DepKind::Normal)],
        ),
        Package::fixture("surfaces/relate-formatter", &[]),
        Package::fixture("surfaces/relate-cli", &[]),
    ]
}

/// The workspace members reached from the facade along publish (normal
/// and build) edges, including the facade itself.
pub(crate) fn facade_publish_members(workspace: &[Package]) -> Vec<&Package> {
    closure(workspace, FACADE_DIR, DepKind::is_publish_edge)
        .expect("fixture workspace has a valid facade closure")
}

pub(crate) fn string_set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| (*s).to_string()).collect()
}
