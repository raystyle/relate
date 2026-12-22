//! The workspace's package graph — the one vocabulary every maintenance
//! command reads: the cargo runner every invocation goes through, the
//! one non-zero-exit judge (`expect_success`), `cargo metadata` loaded
//! and parsed into the member packages (`Package`, `Dep`, `DepKind`),
//! the load+parse composition (`workspace_graph`), and a generic
//! dependency-closure traversal (`closure`) over workspace-relative dirs.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Output};

/// The published facade crate (`relate::Database`) and its workspace dir.
pub(crate) const FACADE: &str = "relate";
pub(crate) const FACADE_DIR: &str = "relate/relate";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum DepKind {
    Normal,
    Dev,
    Build,
}

impl DepKind {
    #[cfg(test)]
    pub(crate) const ALL: [DepKind; 3] = [DepKind::Normal, DepKind::Dev, DepKind::Build];

    /// Normal and build dependencies ship in a published crate's manifest and
    /// participate in runtime/compile-time boundary rules; dev dependencies do not.
    pub(crate) fn is_publish_edge(self) -> bool {
        matches!(self, DepKind::Normal | DepKind::Build)
    }

    pub(crate) fn is_dev(self) -> bool {
        !self.is_publish_edge()
    }
}

impl<'de> serde::Deserialize<'de> for DepKind {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        match Option::<String>::deserialize(deserializer)?.as_deref() {
            None => Ok(DepKind::Normal),
            Some("dev") => Ok(DepKind::Dev),
            Some("build") => Ok(DepKind::Build),
            Some(other) => Err(serde::de::Error::unknown_variant(other, &["dev", "build"])),
        }
    }
}

impl fmt::Display for DepKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            DepKind::Normal => "normal",
            DepKind::Dev => "dev",
            DepKind::Build => "build",
        })
    }
}

/// Where a declared dependency resolves from in `cargo metadata`:
/// a filesystem path (workspace-relative for members, or a path outside
/// the workspace) or a registry crate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DepTarget {
    Path(String),
    Registry,
}

/// Outcome of resolving a path [`Dep`] against the workspace's member index.
pub(crate) enum PathDep<'a> {
    Member(&'a Package),
    External(&'a str),
}

impl<'a> PathDep<'a> {
    pub(crate) fn dir(&self) -> &'a str {
        match self {
            PathDep::Member(package) => package.dir.as_str(),
            PathDep::External(dir) => dir,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Dep {
    pub(crate) name: String,
    pub(crate) kind: DepKind,
    pub(crate) target: DepTarget,
}

impl Dep {
    /// Resolve a path dependency against `by_dir` into a workspace member
    /// or an out-of-workspace path; returns `None` for a registry crate.
    pub(crate) fn path_dep<'a>(
        &'a self,
        by_dir: &BTreeMap<&str, &'a Package>,
    ) -> Option<PathDep<'a>> {
        match &self.target {
            DepTarget::Path(dir) => Some(match by_dir.get(dir.as_str()) {
                Some(member) => PathDep::Member(member),
                None => PathDep::External(dir.as_str()),
            }),
            DepTarget::Registry => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Package {
    /// Cargo's package id (`path+file://…`): the resolved graph's key,
    /// so the check never round-trips an id through a display name.
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) dir: String,
    pub(crate) deps: Vec<Dep>,
    /// Workspace-relative source root of every crate target (lib, bin,
    /// test, bench, example, build script), sorted and unique.
    pub(crate) roots: Vec<String>,
}

/// The `cargo metadata --no-deps` document the workspace graph is read
/// from, typed: a schema change is a deserialize error, never a silent
/// fold. `dependencies` carries no default — cargo always emits it, and
/// a missing array must not read as "no edges".
#[derive(Debug, serde::Deserialize)]
struct Metadata {
    workspace_root: PathBuf,
    workspace_members: Vec<String>,
    packages: Vec<MetadataPackage>,
}

#[derive(Debug, serde::Deserialize)]
struct MetadataPackage {
    id: String,
    name: String,
    manifest_path: PathBuf,
    dependencies: Vec<MetadataDependency>,
    targets: Vec<MetadataTarget>,
}

#[derive(Debug, serde::Deserialize)]
struct MetadataTarget {
    src_path: PathBuf,
}

#[derive(Debug, serde::Deserialize)]
struct MetadataDependency {
    name: String,
    /// `null` is a normal dependency; `"dev"` and `"build"` are the
    /// other two. An unknown string is a schema breach, refused by
    /// serde — never folded into a default.
    kind: DepKind,
    /// Absent for a registry dependency; a workspace path otherwise.
    path: Option<PathBuf>,
}

/// The workspace members `cargo metadata` reports, parsed into the
/// package graph: cargo's id, name, workspace-relative directory, and
/// dependencies (kind, plus the workspace-relative path for
/// workspace-internal edges), sorted by name. Members are the traversal's
/// roots, so a member id with no package entry is refused by name —
/// never dropped.
fn parse_metadata(metadata: &Metadata) -> Result<Vec<Package>, String> {
    let mut by_id: BTreeMap<&str, &MetadataPackage> = BTreeMap::new();
    for package in &metadata.packages {
        if by_id.insert(package.id.as_str(), package).is_some() {
            return Err(format!(
                "cargo metadata: duplicate package id {}",
                package.id
            ));
        }
    }
    let mut out = Vec::new();
    for id in &metadata.workspace_members {
        let package = by_id
            .get(id.as_str())
            .ok_or_else(|| format!("cargo metadata: workspace member {id} has no package entry"))?;
        let dir = package.manifest_path.parent().ok_or_else(|| {
            format!(
                "cargo metadata: package {} has an unparented manifest_path",
                package.name
            )
        })?;
        let deps = package
            .dependencies
            .iter()
            .map(|dep| Dep {
                name: dep.name.clone(),
                kind: dep.kind,
                target: match dep.path.as_deref() {
                    Some(path) => DepTarget::Path(relative(&metadata.workspace_root, path)),
                    None => DepTarget::Registry,
                },
            })
            .collect();
        let mut roots: Vec<String> = package
            .targets
            .iter()
            .map(|target| relative(&metadata.workspace_root, &target.src_path))
            .collect();
        roots.sort();
        roots.dedup();
        out.push(Package {
            id: package.id.clone(),
            name: package.name.clone(),
            dir: relative(&metadata.workspace_root, dir),
            deps,
            roots,
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// A path rendered workspace-relative, with `/` separators — the
/// directory form every consumer of the graph keys on.
fn relative(root: &Path, path: &Path) -> String {
    let rel = path.strip_prefix(root).unwrap_or(path);
    rel.components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// The cargo binary every command invokes: `$CARGO` when run through
/// `cargo run`, else `cargo` on PATH.
fn cargo_binary() -> String {
    std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string())
}

/// The host target triple cargo builds for by default, from the
/// toolchain's own verbose version output. `cargo metadata
/// --filter-platform` needs it to name the graph `cargo build` resolves
/// on this machine, not every platform's declared edges.
pub(crate) fn host_triple() -> Result<String, String> {
    let output = run_cargo(&["-Vv"])?;
    expect_success(&output, "`cargo -Vv`")?;
    let stdout = std::str::from_utf8(&output.stdout)
        .map_err(|e| format!("`cargo -Vv` is not valid UTF-8: {e}"))?;
    stdout
        .lines()
        .find_map(|line| line.strip_prefix("host: "))
        .map(str::to_owned)
        .ok_or_else(|| "`cargo -Vv` carries no host target triple".to_string())
}

/// A path cargo must receive as a command argument. A non-UTF-8 path is
/// refused loudly — never lossily rewritten into a different path. The
/// one conversion policy for every path handed to cargo.
pub(crate) fn cargo_arg(path: &Path) -> Result<&str, String> {
    path.to_str().ok_or_else(|| {
        format!(
            "{} is not valid UTF-8 — cargo cannot take it as an argument",
            path.display()
        )
    })
}

/// Run `$CARGO` (else `cargo`) with `args`, capturing the output. A
/// spawn failure is an error; the exit status is judged by the caller,
/// with the caller's own error text.
pub(crate) fn run_cargo(args: &[&str]) -> Result<Output, String> {
    let cargo = cargo_binary();
    Command::new(&cargo)
        .args(args)
        .output()
        .map_err(|e| format!("failed to run `{cargo} {}`: {e}", args.join(" ")))
}

/// The one non-zero-child-exit judge: a failed child exit becomes a
/// clear error carrying its stderr. Every child spawn — cargo or any
/// other — passes through this; the policy is spelled once, and no
/// caller re-implements it.
pub(crate) fn expect_success(output: &Output, command: &str) -> Result<(), String> {
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "{command} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

/// `cargo metadata --format-version 1 --no-deps` for the workspace at
/// `root`, parsed as JSON. The manifest path pins the graph to the same
/// root every caller joins its paths onto — the graph can never come
/// from a different workspace than the check's paths claim.
fn load_metadata(root: &Path) -> Result<Metadata, String> {
    let manifest = root.join("Cargo.toml");
    let manifest_arg = cargo_arg(&manifest)?;
    let output = run_cargo(&[
        "metadata",
        "--format-version",
        "1",
        "--no-deps",
        "--manifest-path",
        manifest_arg,
    ])?;
    expect_success(&output, "`cargo metadata`")?;
    serde_json::from_slice(&output.stdout).map_err(|e| format!("invalid cargo metadata: {e}"))
}

/// The workspace package graph at `root`: metadata loaded and parsed in
/// one call — the composition every command spells.
pub(crate) fn workspace_graph(root: &Path) -> Result<Vec<Package>, String> {
    load_metadata(root).and_then(|m| parse_metadata(&m))
}

/// Index workspace members by their workspace-relative directory.
pub(crate) fn package_index(packages: &[Package]) -> BTreeMap<&str, &Package> {
    packages.iter().map(|p| (p.dir.as_str(), p)).collect()
}

/// Workspace members reachable from `root_dir` via path dependencies whose
/// kind satisfies `follow`, including the root package, sorted by name.
/// Keyed strictly by workspace-relative directory; fails closed if
/// `root_dir` is absent or if a followed path dependency targets a
/// directory outside the workspace members.
pub(crate) fn closure<'a>(
    packages: &'a [Package],
    root_dir: &str,
    follow: impl Fn(DepKind) -> bool,
) -> Result<Vec<&'a Package>, String> {
    let by_dir = package_index(packages);
    let root = by_dir
        .get(root_dir)
        .copied()
        .ok_or_else(|| format!("workspace has no package at '{root_dir}'"))?;

    let mut seen: BTreeMap<&str, &Package> = BTreeMap::new();
    let mut stack: Vec<&Package> = vec![root];
    while let Some(pkg) = stack.pop() {
        if seen.insert(pkg.dir.as_str(), pkg).is_some() {
            continue;
        }
        for dep in &pkg.deps {
            if !follow(dep.kind) {
                continue;
            }
            match dep.path_dep(&by_dir) {
                Some(PathDep::Member(target)) => stack.push(target),
                Some(PathDep::External(dir)) => {
                    return Err(format!(
                        "package '{}' has {} path dependency '{}' ('{}') outside workspace members",
                        pkg.name, dep.kind, dep.name, dir
                    ));
                }
                None => {}
            }
        }
    }
    let mut out: Vec<&Package> = seen.into_values().collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The typed `cargo metadata` document: `members` are the
    /// workspace_members, `packages` the packages array.
    fn metadata(
        members: &[&str],
        packages: &[serde_json::Value],
    ) -> Result<Metadata, serde_json::Error> {
        serde_json::from_value(serde_json::json!({
            "workspace_root": "/ws",
            "workspace_members": members,
            "packages": packages,
        }))
    }

    #[test]
    fn parses_workspace_members_and_their_edges() {
        let metadata = metadata(
            &[
                "path+file:///ws/relate/a#0.1.0",
                "path+file:///ws/surfaces/b#0.1.0",
            ],
            &[
                serde_json::json!({
                    "id": "path+file:///ws/relate/a#0.1.0",
                    "name": "a",
                    "manifest_path": "/ws/relate/a/Cargo.toml",
                    "targets": [],
                    "dependencies": [
                        { "name": "b", "kind": null, "path": "/ws/surfaces/b" },
                        { "name": "serde_json", "kind": null },
                        { "name": "b", "kind": "dev", "path": "/ws/surfaces/b" }
                    ]
                }),
                serde_json::json!({
                    "id": "path+file:///ws/surfaces/b#0.1.0",
                    "name": "b",
                    "manifest_path": "/ws/surfaces/b/Cargo.toml",
                    "targets": [],
                    "dependencies": [
                        { "name": "a", "kind": "build", "path": "/ws/relate/a" }
                    ]
                }),
                serde_json::json!({
                    "id": "registry+https://example/serde_json#1.0.0",
                    "name": "serde_json",
                    "manifest_path": "/registry/serde_json/Cargo.toml",
                    "targets": [],
                    "dependencies": []
                }),
            ],
        )
        .unwrap();
        let packages = parse_metadata(&metadata).unwrap();
        assert_eq!(packages.len(), 2);
        assert_eq!(packages[0].id, "path+file:///ws/relate/a#0.1.0");
        assert_eq!(packages[0].dir, "relate/a");
        assert_eq!(
            packages[0].deps,
            vec![
                Dep {
                    name: "b".to_string(),
                    kind: DepKind::Normal,
                    target: DepTarget::Path("surfaces/b".to_string()),
                },
                Dep {
                    name: "serde_json".to_string(),
                    kind: DepKind::Normal,
                    target: DepTarget::Registry,
                },
                Dep {
                    name: "b".to_string(),
                    kind: DepKind::Dev,
                    target: DepTarget::Path("surfaces/b".to_string()),
                },
            ]
        );
    }

    #[test]
    fn malformed_dependency_metadata_is_refused_not_folded() {
        // `dependencies` has no serde default: a missing array must not
        // read as "no edges", or both gates green while checking none.
        let missing = metadata(
            &["path+file:///ws/relate/a#0.1.0"],
            &[serde_json::json!({
                "id": "path+file:///ws/relate/a#0.1.0",
                "name": "a",
                "manifest_path": "/ws/relate/a/Cargo.toml",
            })],
        )
        .unwrap_err();
        assert!(
            missing.to_string().contains("missing field `dependencies`"),
            "{missing}"
        );
        let kind = metadata(
            &["path+file:///ws/relate/a#0.1.0"],
            &[serde_json::json!({
                "id": "path+file:///ws/relate/a#0.1.0",
                "name": "a",
                "manifest_path": "/ws/relate/a/Cargo.toml",
                "targets": [],
                    "dependencies": [{ "name": "b", "kind": "optional" }],
            })],
        )
        .unwrap_err();
        assert!(kind.to_string().contains("unknown variant"), "{kind}");
        let path = metadata(
            &["path+file:///ws/relate/a#0.1.0"],
            &[serde_json::json!({
                "id": "path+file:///ws/relate/a#0.1.0",
                "name": "a",
                "manifest_path": "/ws/relate/a/Cargo.toml",
                "targets": [],
                    "dependencies": [{ "name": "b", "kind": null, "path": 7 }],
            })],
        )
        .unwrap_err();
        assert!(path.to_string().contains("invalid type"), "{path}");
    }

    #[test]
    fn a_workspace_member_without_a_package_entry_is_an_error() {
        let metadata = metadata(&["path+file:///ws/relate/missing#0.1.0"], &[]).unwrap();
        let error = parse_metadata(&metadata).unwrap_err();
        assert!(error.contains("has no package entry"), "{error}");
    }

    #[test]
    fn an_unparented_manifest_path_is_an_error() {
        let metadata = metadata(
            &["path+file:///ws/relate/a#0.1.0"],
            &[serde_json::json!({
                "id": "path+file:///ws/relate/a#0.1.0",
                "name": "a",
                "manifest_path": "",
                "targets": [],
                "dependencies": [],
            })],
        )
        .unwrap();
        let error = parse_metadata(&metadata).unwrap_err();
        assert!(error.contains("unparented manifest_path"), "{error}");
    }

    #[test]
    fn closure_follows_selected_edges_and_terminates_on_cycles() {
        let packages = vec![
            Package::fixture(
                "relate/a",
                &[
                    ("relate/b", DepKind::Normal),
                    ("testing/dev-only", DepKind::Dev),
                ],
            )
            .with_registry_dep("serde", DepKind::Normal),
            Package::fixture("relate/b", &[("relate/a", DepKind::Build)]),
            Package::fixture("testing/dev-only", &[]),
        ];
        let reached: Vec<&str> = closure(&packages, "relate/a", DepKind::is_publish_edge)
            .expect("closure")
            .into_iter()
            .map(|p| p.name.as_str())
            .collect();
        assert_eq!(reached, ["a", "b"]);
    }

    #[test]
    fn closure_errors_when_root_dir_is_missing() {
        let packages = vec![Package::fixture("relate/relate-core", &[])];
        let err = closure(&packages, FACADE_DIR, DepKind::is_publish_edge)
            .expect_err("missing root must error");
        assert!(err.contains(FACADE_DIR), "{err}");
    }

    #[test]
    fn closure_errors_on_followed_path_dependency_outside_workspace() {
        let packages = vec![Package::fixture(
            "relate/relate",
            &[("vendor/external-crate", DepKind::Normal)],
        )];
        let err = closure(&packages, FACADE_DIR, DepKind::is_publish_edge)
            .expect_err("unresolved path dep must error");
        assert!(err.contains("vendor/external-crate"), "{err}");
        assert!(err.contains("outside workspace members"), "{err}");
    }
}
