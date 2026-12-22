//! The host closure: resolve the patched extracted package and walk the
//! result, so the verdict names exactly the workspace members the build
//! compiles.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::workspace::{
    cargo_arg, expect_success, host_triple, run_cargo, DepKind, Package, FACADE,
};

/// The typed slice of a full `cargo metadata` resolution the closure
/// reads: each node's dependency edges and the package names their ids
/// map to. A missing `resolve` — the `--no-deps` shape — is a
/// deserialize error, never an empty graph.
#[derive(Debug, serde::Deserialize)]
pub(super) struct ResolvedMetadata {
    packages: Vec<ResolvedPackage>,
    resolve: ResolvedGraph,
}

#[derive(Debug, serde::Deserialize)]
struct ResolvedPackage {
    id: String,
    name: String,
}

#[derive(Debug, serde::Deserialize)]
struct ResolvedGraph {
    root: String,
    nodes: Vec<ResolvedNode>,
}

#[derive(Debug, serde::Deserialize)]
struct ResolvedNode {
    id: String,
    deps: Vec<ResolvedEdge>,
}

#[derive(Debug, serde::Deserialize)]
struct ResolvedEdge {
    pkg: String,
    dep_kinds: Vec<ResolvedDepKind>,
}

#[derive(Debug, serde::Deserialize)]
struct ResolvedDepKind {
    /// `null` is a normal dependency; `"dev"` and `"build"` are the
    /// other two. The vocabulary is the workspace graph's `DepKind`, so
    /// the check never carries a second kind table.
    kind: DepKind,
}

/// Resolve the patched extracted package and read its graph for the
/// host platform: `--filter-platform` drops packages no host build can
/// reach (another platform's dependencies), so the answer names what
/// `cargo build` compiles here rather than every platform's manifest
/// declarations.
pub(super) fn load_resolved_metadata(manifest: &Path) -> Result<ResolvedMetadata, String> {
    let host = host_triple()?;
    let output = run_cargo(&[
        "metadata",
        "--format-version",
        "1",
        "--filter-platform",
        &host,
        "--manifest-path",
        cargo_arg(manifest)?,
    ])?;
    expect_success(&output, "`cargo metadata` (extracted package)")?;
    serde_json::from_slice(&output.stdout)
        .map_err(|e| format!("invalid cargo metadata for the extracted package: {e}"))
}

/// The extracted package's closure over its *resolved* graph: the
/// workspace members a host build of the patched package compiles,
/// following normal and build edges, the facade excluded. Optional
/// dependencies that stayed inactive and other platforms' target
/// dependencies are absent from the filtered resolve, so the verdict
/// never demands an artifact the build does not produce.
pub(super) fn resolved_closure<'a>(
    metadata: &ResolvedMetadata,
    packages: &'a [Package],
) -> Result<Vec<&'a Package>, String> {
    let by_id: BTreeMap<&str, &Package> = packages.iter().map(|p| (p.id.as_str(), p)).collect();
    let by_name: BTreeMap<&str, &Package> = packages.iter().map(|p| (p.name.as_str(), p)).collect();
    let names: BTreeMap<&str, &str> = metadata
        .packages
        .iter()
        .map(|p| (p.id.as_str(), p.name.as_str()))
        .collect();
    let nodes: BTreeMap<&str, &ResolvedNode> = metadata
        .resolve
        .nodes
        .iter()
        .map(|n| (n.id.as_str(), n))
        .collect();
    let root = metadata.resolve.root.as_str();
    let root_name = names
        .get(root)
        .ok_or_else(|| format!("cargo metadata: resolve root {root} names no package"))?;
    if *root_name != FACADE {
        return Err(format!(
            "cargo metadata: resolve root is '{root_name}', expected '{FACADE}'"
        ));
    }
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        let node = nodes
            .get(id)
            .ok_or_else(|| format!("cargo metadata: resolve has no node for package {id}"))?;
        for edge in &node.deps {
            if edge.dep_kinds.is_empty() {
                return Err(format!(
                    "cargo metadata: dependency edge to {} carries no dep_kinds",
                    edge.pkg
                ));
            }
            if edge.dep_kinds.iter().all(|kind| kind.kind.is_dev()) {
                continue;
            }
            stack.push(edge.pkg.as_str());
        }
    }
    let mut members: BTreeMap<&str, &Package> = BTreeMap::new();
    for id in &seen {
        // The root is the extracted facade itself — the package under
        // test, not a patch target. Its id names the scratch copy, so it
        // never matches a workspace member.
        if *id == root {
            continue;
        }
        if let Some(package) = by_id.get(id) {
            members.insert(package.dir.as_str(), package);
            continue;
        }
        // A resolved package whose name a workspace member carries but
        // whose id differs is path-spelling drift between the workspace
        // metadata and the patched build. Read as an external
        // dependency it would green the check while patching nothing,
        // so it is refused here.
        if let Some(name) = names.get(id) {
            if let Some(workspace) = by_name.get(name) {
                return Err(format!(
                    "cargo metadata: resolved workspace member {name} carries id {id}, expected {}",
                    workspace.id
                ));
            }
        }
    }
    let mut closure: Vec<&Package> = members
        .into_values()
        .filter(|package| package.name != FACADE)
        .collect();
    closure.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(closure)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::package_check::fixtures::verification_closure;
    use crate::test_fixtures::{facade_publish_members, facade_workspace, fixture_id, registry_id};
    use crate::workspace::{package_index, PathDep, FACADE_DIR};

    /// The facade workspace paired with its `--filter-platform` resolution,
    /// shaped like cargo's: the publish closure's members carry their full
    /// edges, and any leaf target they name (dev-only members and registry
    /// crates) appears as an empty node so `packages` and `nodes` stay closed
    /// under `deps`; unrelated workspace members are absent.
    fn fixture_resolved() -> (Vec<Package>, ResolvedMetadata) {
        let workspace = facade_workspace();
        let by_dir = package_index(&workspace);
        let mut entries: BTreeMap<String, (String, Vec<ResolvedEdge>)> = BTreeMap::new();

        for package in facade_publish_members(&workspace) {
            let mut deps = Vec::new();
            for dep in &package.deps {
                let (pkg_id, pkg_name) = match dep.path_dep(&by_dir) {
                    Some(PathDep::Member(member)) => (member.id.clone(), member.name.as_str()),
                    Some(PathDep::External(dir)) => {
                        panic!("fixture path dep '{dir}' targets no workspace member")
                    }
                    None => (registry_id(&dep.name), dep.name.as_str()),
                };
                entries
                    .entry(pkg_id.clone())
                    .or_insert_with(|| (pkg_name.to_string(), Vec::new()));
                deps.push(ResolvedEdge {
                    pkg: pkg_id,
                    dep_kinds: vec![ResolvedDepKind { kind: dep.kind }],
                });
            }
            entries.insert(package.id.clone(), (package.name.clone(), deps));
        }

        let (packages, nodes) = entries
            .into_iter()
            .map(|(id, (name, deps))| {
                (
                    ResolvedPackage {
                        id: id.clone(),
                        name,
                    },
                    ResolvedNode { id, deps },
                )
            })
            .unzip();

        let root = by_dir
            .get(FACADE_DIR)
            .expect("fixture workspace carries the facade")
            .id
            .clone();
        let resolved = ResolvedMetadata {
            packages,
            resolve: ResolvedGraph { root, nodes },
        };
        (workspace, resolved)
    }

    fn replace_id(resolved: &mut ResolvedMetadata, old: &str, new: &str) {
        let rewrite = |slot: &mut String| {
            if slot == old {
                *slot = new.to_string();
            }
        };
        for package in &mut resolved.packages {
            rewrite(&mut package.id);
        }
        for node in &mut resolved.resolve.nodes {
            rewrite(&mut node.id);
            for edge in &mut node.deps {
                rewrite(&mut edge.pkg);
            }
        }
    }

    fn drop_edge(resolved: &mut ResolvedMetadata, from: &str, pkg: &str) {
        let node = resolved
            .resolve
            .nodes
            .iter_mut()
            .find(|node| node.id == from)
            .unwrap_or_else(|| panic!("fixture resolve has no node '{from}'"));
        node.deps.retain(|edge| edge.pkg != pkg);
    }

    #[test]
    fn closure_follows_normal_and_build_edges_from_the_facade() {
        let (packages, resolved) = fixture_resolved();
        let closure = resolved_closure(&resolved, &packages).unwrap();
        let names: Vec<&str> = closure.iter().map(|p| p.name.as_str()).collect();
        let expected: Vec<String> = verification_closure().into_iter().map(|p| p.name).collect();
        assert_eq!(names, expected);
    }

    #[test]
    fn closure_follows_the_resolution_not_the_manifest_declarations() {
        // The build did not resolve the build-dependency (an inactive
        // optional member, say): the closure must not demand its
        // artifact, even though the manifests declare it.
        let (packages, mut resolved) = fixture_resolved();
        let root = resolved.resolve.root.clone();
        let model_id = fixture_id("relate/relate-model");
        drop_edge(&mut resolved, &root, &model_id);
        let closure = resolved_closure(&resolved, &packages).unwrap();
        assert!(!closure.iter().any(|p| p.name == "relate-model"));
        assert!(closure.iter().any(|p| p.name == "relate-executor"));
    }

    #[test]
    fn a_resolved_workspace_member_with_a_different_id_is_an_error() {
        // The same name at a different path is drift, not an external
        // dependency: it must never silently leave the check green.
        let old = fixture_id("relate/relate-model");
        let new = fixture_id("elsewhere/relate-model");
        let (packages, mut resolved) = fixture_resolved();
        replace_id(&mut resolved, &old, &new);
        let error = resolved_closure(&resolved, &packages).unwrap_err();
        assert!(error.contains("expected"), "{error}");
        assert!(error.contains(&new), "{error}");
    }
}
