use std::collections::BTreeSet;
use std::fmt;

use crate::workspace::{package_index, DepKind, Package, PathDep};

/// Special directory roles singled out by R2, R3, R7, R8, and R9. Every
/// directory appears at most once (verified by `role_dirs_are_unique_and_placed`).
const ROLE_DIRS: &[(Role, &[&str])] = &[
    // Engine leaf crates that built-in folder codecs may also link (ADR-0877, ADR-0896).
    (
        Role::CodecDepLeaf,
        &[
            "relate/relate-core",
            "relate/relate-model",
            "relate/relate-markdown",
        ],
    ),
    // Remaining engine leaf crates an extensions child may link (ADR-0434).
    (
        Role::LeafEngine,
        &[
            "relate/relate-error",
            "relate/relate-parser",
            "relate/relate-splitter",
            "relate/relate-catalog",
        ],
    ),
    // Write-engine crates (R8: talk to query engine only via relate-engine-api).
    (
        Role::WriteEngine,
        &["relate/relate-storage", "relate/relate-write-local"],
    ),
    // Query-engine crates (R8).
    (Role::QueryEngine, &["relate/relate-executor"]),
    // Built-in folder codec crates (R9: link CodecDepLeaf only).
    (Role::Codec, &["relate/relate-codec-markdown"]),
    // Shared test support (R2, R3, R7).
    (Role::TestSupport, &["testing/relate-test-support"]),
    // The one extensions-group package a surface may link (ADR-0431 §11).
    (Role::WireKit, &["extensions/relate-wire"]),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Group {
    Engine,
    Surfaces,
    Testing,
    /// The first-party extension crates (ADR-0431 §11): the importer
    /// children — subprocesses the CLI host spawns, never libraries the
    /// engine or a surface links into a product binary — and the wire kit,
    /// the one group member a surface links on the product path
    /// (`Role::WireKit` in `ROLE_DIRS`).
    Extensions,
    /// The fork's own crate (FORK.md): the multi-store local daemon. It
    /// links engine crates and surfaces as a host (the CLI embeds it via
    /// the relate-cli hook, so a surface linking a daemon would be a
    /// cycle), and its deps are never reachable from the engine — the
    /// fork's zero-intrusion discipline, checked as its own group.
    Daemon,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rule {
    R1,
    R2,
    R3,
    /// `extensions/*` dependency directions (ADR-0431 §11's placement
    /// rules): a first-party extension child may reach the engine's leaf
    /// crates and its own group's kit, and no further — never a surface
    /// (the host is not linkable into a child, ADR-0430 §6's trust shape)
    /// and never the testing group beyond test-support dev deps.
    R7,
    R5,
    /// A write-engine crate (the storage toolkit and a local or future
    /// clustering write engine) must not take a normal or build dependency
    /// on a query-engine crate. The shared contracts live in
    /// `relate-engine-api`. A dev dependency is allowed so the toolkit's
    /// tests can build the in-memory graph.
    R8,
    /// A built-in folder codec crate takes normal and build dependencies
    /// on `Role::CodecDepLeaf` crates (`ROLE_DIRS`) only.
    R9,
}

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Rule::R1 => "R1",
            Rule::R2 => "R2",
            Rule::R3 => "R3",
            Rule::R7 => "R7",
            Rule::R5 => "R5",
            Rule::R8 => "R8",
            Rule::R9 => "R9",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Violation {
    Edge {
        from: String,
        to: String,
        kind: DepKind,
        rule: Rule,
    },
    Misplaced {
        package: String,
        dir: String,
    },
    ExternalPath {
        from: String,
        to: String,
        path: String,
        kind: DepKind,
    },
}

impl Violation {
    fn misplaced(package: &Package) -> Self {
        Self::Misplaced {
            package: package.name.clone(),
            dir: package.dir.clone(),
        }
    }

    fn edge(from: &Package, to: &Package, kind: DepKind, rule: Rule) -> Self {
        Self::Edge {
            from: from.name.clone(),
            to: to.name.clone(),
            kind,
            rule,
        }
    }

    fn external(from: &Package, to: &str, path: &str, kind: DepKind) -> Self {
        Self::ExternalPath {
            from: from.name.clone(),
            to: to.to_string(),
            path: path.to_string(),
            kind,
        }
    }
}

impl fmt::Display for Violation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Violation::Edge {
                from,
                to,
                kind,
                rule,
            } => write!(f, "{from} -> {to} ({kind}): {rule}"),
            Violation::Misplaced { package, dir } => {
                write!(f, "{package} ({dir}): {}", Rule::R5)
            }
            Violation::ExternalPath {
                from,
                to,
                path,
                kind,
            } => write!(
                f,
                "{from} -> {to} ({kind}): path dependency '{path}' targets outside workspace members"
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub packages: usize,
    pub edges: usize,
    pub violations: Vec<Violation>,
}

/// Where the package at `dir` sits, or `None` when it is not directly
/// under one of the four groups (the group is `Placement::group`).
fn classify(dir: &str) -> Option<Placement> {
    // The fork's daemon crate sits at depth 1 (`daemon/`), its group being
    // its directory (FORK.md's layout: one crate, no sub-group).
    if dir == "daemon" {
        return Some(Placement {
            group: Group::Daemon,
            role: Role::DaemonHost,
        });
    }
    let mut parts = dir.split('/');
    let group = match parts.next()? {
        "relate" => Group::Engine,
        "surfaces" => Group::Surfaces,
        "testing" => Group::Testing,
        "extensions" => Group::Extensions,
        "daemon" => Group::Daemon,
        _ => return None,
    };
    match (parts.next(), parts.next()) {
        (Some(name), None) if !name.is_empty() => Some(Placement {
            group,
            role: role_of(dir),
        }),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    Plain,
    /// The fork's daemon crate (FORK.md): the host the merged CLI embeds.
    DaemonHost,
    CodecDepLeaf,
    LeafEngine,
    WriteEngine,
    QueryEngine,
    Codec,
    TestSupport,
    WireKit,
}

impl Role {
    fn is_leaf_engine(self) -> bool {
        matches!(self, Self::CodecDepLeaf | Self::LeafEngine)
    }
}

/// Where a package sits: its top-level group and any special role declared
/// in [`ROLE_DIRS`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Placement {
    group: Group,
    role: Role,
}

fn role_of(dir: &str) -> Role {
    ROLE_DIRS
        .iter()
        .find_map(|&(role, dirs)| dirs.contains(&dir).then_some(role))
        .unwrap_or(Role::Plain)
}

fn engine_internal_rule(from: Role, to: Role) -> Option<Rule> {
    match (from, to) {
        (Role::WriteEngine, Role::QueryEngine) => Some(Rule::R8),
        (Role::Codec, role) if role != Role::CodecDepLeaf => Some(Rule::R9),
        _ => None,
    }
}

fn rule_for(from: Placement, kind: DepKind, to: Placement) -> Option<Rule> {
    if kind.is_dev() && to.role == Role::TestSupport {
        return None;
    }
    match (from.group, kind.is_publish_edge()) {
        (Group::Engine, true) if to.group == Group::Engine => {
            engine_internal_rule(from.role, to.role)
        }
        (Group::Engine, true) => Some(Rule::R1),
        (Group::Engine, false) => (to.group != Group::Engine).then_some(Rule::R2),
        // Surfaces reach the extensions group for the wire kit only on
        // the product path (ADR-0431 §11): a surface linking an importer
        // child would re-create the compiled-in importer surface the
        // extraction retired. Dev deps are test ties — the e2e suites'
        // pins against the importer crates' own constants — and may
        // reach any member, because a dev edge never ships in a binary.
        // The fork's merged CLI (relate-cli) embeds relate-daemon's
        // dispatch ahead of its own (FORK.md) — the daemon is a sanctioned
        // product-path target for surfaces, the WireKit precedent's shape.
        (Group::Surfaces, true) => (!(matches!(to.group, Group::Engine | Group::Surfaces)
            || to.role == Role::WireKit
            || to.role == Role::DaemonHost))
            .then_some(Rule::R3),
        (Group::Surfaces, false) => (!matches!(
            to.group,
            Group::Engine | Group::Surfaces | Group::Extensions
        ))
        .then_some(Rule::R3),
        // First-party children reach the engine's LEAF crates (the
        // Database-free set) and their own group's kit, nothing further
        // (ADR-0434).
        (Group::Extensions, _) => {
            (!(to.role.is_leaf_engine() || to.group == Group::Extensions)).then_some(Rule::R7)
        }
        (Group::Testing, _) => None,
        // The fork's daemon is the host every surface embed into; it may
        // reach engine, surfaces, and the linkable extensions kit on its
        // product path (FORK.md's shape: relate-cli links it, and it
        // links relate-bolt/http/mcp/auth). Dev edges are test ties.
        (Group::Daemon, true) => (!matches!(
            to.group,
            Group::Engine | Group::Surfaces | Group::Extensions
        ))
        .then_some(Rule::R3),
        (Group::Daemon, false) => None,
    }
}

pub fn check(packages: &[Package]) -> Report {
    let by_dir = package_index(packages);
    let mut violations = Vec::new();
    let mut edges = BTreeSet::new();

    for package in packages {
        let Some(from) = classify(&package.dir) else {
            violations.push(Violation::misplaced(package));
            continue;
        };
        for dep in &package.deps {
            let Some(target) = dep.path_dep(&by_dir) else {
                continue;
            };
            if !edges.insert((package.dir.as_str(), target.dir(), dep.kind)) {
                continue;
            }
            match target {
                PathDep::Member(member) => {
                    let Some(to) = classify(&member.dir) else {
                        continue;
                    };
                    let Some(rule) = rule_for(from, dep.kind, to) else {
                        continue;
                    };
                    violations.push(Violation::edge(package, member, dep.kind, rule));
                }
                PathDep::External(dir) => {
                    violations.push(Violation::external(package, &dep.name, dir, dep.kind));
                }
            }
        }
    }

    Report {
        packages: packages.len(),
        edges: edges.len(),
        violations,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn role_dirs_are_unique_and_placed() {
        let mut seen = BTreeSet::new();
        for &(role, dirs) in ROLE_DIRS {
            let expected_group = match role {
                Role::CodecDepLeaf
                | Role::LeafEngine
                | Role::WriteEngine
                | Role::QueryEngine
                | Role::Codec => Group::Engine,
                Role::TestSupport => Group::Testing,
                Role::WireKit => Group::Extensions,
                Role::DaemonHost => Group::Daemon,
                Role::Plain => panic!("Role::Plain does not belong in ROLE_DIRS"),
            };
            for &dir in dirs {
                assert!(seen.insert(dir), "duplicate directory '{dir}' in ROLE_DIRS");
                let placed = classify(dir).expect("ROLE_DIRS entry must classify");
                assert_eq!(placed.group, expected_group, "group mismatch for '{dir}'");
            }
        }
    }

    fn assert_refused(from_dir: &str, target_dir: &str, kind: DepKind, rule: Rule) {
        let from = Package::fixture(from_dir, &[(target_dir, kind)]);
        let from_name = from.name.clone();
        let target_name = Package::fixture(target_dir, &[]).name;
        let v = violations(from);
        assert_eq!(
            v,
            [format!("{from_name} -> {target_name} ({kind}): {rule}")],
            "{from_dir} -> {target_dir} ({kind})"
        );
    }

    fn assert_refused_for_publish_kinds(from_dir: &str, target_dir: &str, rule: Rule) {
        for kind in DepKind::ALL.into_iter().filter(|k| k.is_publish_edge()) {
            assert_refused(from_dir, target_dir, kind, rule);
        }
    }

    fn workspace(extra: Package) -> Vec<Package> {
        vec![
            Package::fixture("relate/relate-core", &[]),
            Package::fixture("relate/relate-model", &[]),
            Package::fixture("relate/relate-markdown", &[]),
            Package::fixture("relate/relate", &[("relate/relate-core", DepKind::Normal)]),
            Package::fixture("relate/relate-executor", &[]),
            Package::fixture("surfaces/relate-formatter", &[]),
            // The wire kit and the importer children (ADR-0431 §11): the
            // extensions group's members.
            Package::fixture("extensions/relate-wire", &[]),
            Package::fixture(
                "extensions/relate-git-to-graph",
                &[
                    ("extensions/relate-wire", DepKind::Normal),
                    ("relate/relate-core", DepKind::Normal),
                ],
            ),
            Package::fixture("testing/relate-test-support", &[]),
            Package::fixture("testing/relate-query-latency", &[]),
            extra,
        ]
    }

    fn violations(extra: Package) -> Vec<String> {
        check(&workspace(extra))
            .violations
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    #[test]
    fn engine_normal_dep_on_surface_is_rejected() {
        let v = violations(Package::fixture(
            "relate/relate-storage",
            &[("surfaces/relate-formatter", DepKind::Normal)],
        ));
        assert_eq!(v, ["relate-storage -> relate-formatter (normal): R1"]);
    }

    #[test]
    fn engine_build_dep_on_testing_is_rejected() {
        let v = violations(Package::fixture(
            "relate/relate-storage",
            &[("testing/relate-test-support", DepKind::Build)],
        ));
        assert_eq!(v, ["relate-storage -> relate-test-support (build): R1"]);
    }

    #[test]
    fn write_engine_normal_dep_on_query_engine_is_rejected() {
        let v = violations(Package::fixture(
            "relate/relate-storage",
            &[("relate/relate-executor", DepKind::Normal)],
        ));
        assert_eq!(v, ["relate-storage -> relate-executor (normal): R8"]);
    }

    #[test]
    fn write_engine_dev_dep_on_query_engine_is_allowed() {
        let v = violations(Package::fixture(
            "relate/relate-storage",
            &[("relate/relate-executor", DepKind::Dev)],
        ));
        assert!(v.is_empty(), "{v:?}");
    }

    #[test]
    fn engine_dev_dep_on_test_support_is_allowed() {
        let v = violations(Package::fixture(
            "relate/relate-storage",
            &[
                ("testing/relate-test-support", DepKind::Dev),
                ("relate/relate-core", DepKind::Dev),
            ],
        ));
        assert!(v.is_empty(), "{v:?}");
    }

    #[test]
    fn engine_dev_dep_on_other_testing_package_is_rejected() {
        let v = violations(Package::fixture(
            "relate/relate-storage",
            &[("testing/relate-query-latency", DepKind::Dev)],
        ));
        assert_eq!(v, ["relate-storage -> relate-query-latency (dev): R2"]);
    }

    #[test]
    fn engine_dev_dep_on_surface_is_rejected() {
        let v = violations(Package::fixture(
            "relate/relate-storage",
            &[("surfaces/relate-formatter", DepKind::Dev)],
        ));
        assert_eq!(v, ["relate-storage -> relate-formatter (dev): R2"]);
    }

    #[test]
    fn surface_normal_dep_on_testing_is_rejected() {
        let v = violations(Package::fixture(
            "surfaces/relate-cli",
            &[("testing/relate-test-support", DepKind::Normal)],
        ));
        assert_eq!(v, ["relate-cli -> relate-test-support (normal): R3"]);
    }

    #[test]
    fn surface_deps_on_engine_and_surfaces_are_allowed() {
        let v = violations(Package::fixture(
            "surfaces/relate-cli",
            &[
                ("relate/relate", DepKind::Normal),
                ("surfaces/relate-formatter", DepKind::Build),
                ("testing/relate-test-support", DepKind::Dev),
            ],
        ));
        assert!(v.is_empty(), "{v:?}");
    }

    #[test]
    fn surface_dev_dep_on_other_testing_package_is_rejected() {
        let v = violations(Package::fixture(
            "surfaces/relate-cli",
            &[("testing/relate-query-latency", DepKind::Dev)],
        ));
        assert_eq!(v, ["relate-cli -> relate-query-latency (dev): R3"]);
    }

    #[test]
    fn testing_dep_on_surface_is_allowed() {
        let v = violations(Package::fixture(
            "testing/relate-datasets",
            &[
                ("surfaces/relate-formatter", DepKind::Normal),
                ("relate/relate", DepKind::Build),
                ("testing/relate-query-latency", DepKind::Dev),
            ],
        ));
        assert!(v.is_empty(), "{v:?}");
    }

    #[test]
    fn member_outside_the_group_folders_is_rejected() {
        let v = violations(Package::fixture("legacy/relate-old", &[]));
        assert_eq!(v, ["relate-old (legacy/relate-old): R5"]);
    }

    #[test]
    fn member_nested_too_deep_is_rejected() {
        let v = violations(Package::fixture("surfaces/nested/relate-deep", &[]));
        assert_eq!(v, ["relate-deep (surfaces/nested/relate-deep): R5"]);
    }

    #[test]
    fn external_path_dependency_is_counted_and_reported() {
        let report = check(&workspace(Package::fixture(
            "relate/relate-storage",
            &[("vendor/external-crate", DepKind::Normal)],
        )));
        assert_eq!(report.edges, 4);
        let rendered: Vec<String> = report.violations.iter().map(ToString::to_string).collect();
        assert_eq!(
            rendered,
            ["relate-storage -> external-crate (normal): path dependency 'vendor/external-crate' targets outside workspace members"]
        );
    }

    #[test]
    fn duplicate_edges_are_counted_once() {
        let report = check(&workspace(Package::fixture(
            "relate/relate-storage",
            &[
                ("surfaces/relate-formatter", DepKind::Normal),
                ("surfaces/relate-formatter", DepKind::Normal),
            ],
        )));
        assert_eq!(report.packages, 11);
        // The fixture's own edges (relate→core, git-to-graph→wire and
        // →core) plus the deduplicated storage→formatter pair.
        assert_eq!(report.edges, 4);
        assert_eq!(report.violations.len(), 1);
    }

    #[test]
    fn a_codec_crate_reaches_core_model_and_the_vault_grammar() {
        let v = violations(Package::fixture(
            "relate/relate-codec-markdown",
            &[
                ("relate/relate-core", DepKind::Normal),
                ("relate/relate-model", DepKind::Normal),
                ("relate/relate-markdown", DepKind::Build),
                ("relate/relate-executor", DepKind::Dev),
                ("testing/relate-test-support", DepKind::Dev),
            ],
        ));
        assert!(v.is_empty(), "{v:?}");
    }

    #[test]
    fn a_codec_crate_linking_any_other_engine_crate_is_rejected() {
        assert_refused_for_publish_kinds(
            "relate/relate-codec-markdown",
            "relate/relate-executor",
            Rule::R9,
        );
    }

    // --- the extensions group's placement rules (ADR-0431 §11) ---

    /// A first-party child reaches the engine's leaf crates and its own
    /// group's kit — the wire kit and the sibling importer's lib — and
    /// nothing further.
    #[test]
    fn extension_children_reach_the_engine_and_their_group() {
        let v = violations(Package::fixture(
            "extensions/relate-fs-to-graph",
            &[
                ("relate/relate-core", DepKind::Normal),
                ("extensions/relate-wire", DepKind::Normal),
                ("extensions/relate-git-to-graph", DepKind::Normal),
                ("testing/relate-test-support", DepKind::Dev),
            ],
        ));
        assert!(v.is_empty(), "{v:?}");
    }

    /// The vault grammar is a leaf an extension child links: the YAML span
    /// kit reads scalars through its core-schema toolkit, and a markdown
    /// codec child would link it whole (ADR-0896).
    #[test]
    fn extension_children_reach_the_vault_grammar() {
        let v = violations(Package::fixture(
            "extensions/relate-codec-yaml",
            &[("relate/relate-markdown", DepKind::Normal)],
        ));
        assert!(v.is_empty(), "{v:?}");
    }

    /// A first-party child may not link a surface (the host is not
    /// linkable into a child, ADR-0430 §6) nor a testing package beyond
    /// test support.
    #[test]
    fn extension_children_never_link_surfaces_or_testing() {
        const CHILD: &str = "extensions/relate-fs-to-graph";
        for target in ["surfaces/relate-formatter", "testing/relate-query-latency"] {
            assert_refused_for_publish_kinds(CHILD, target, Rule::R7);
            assert_refused(CHILD, target, DepKind::Dev, Rule::R7);
        }
    }

    /// A first-party child carries no `Database` and never links non-leaf
    /// engine internals (ADR-0434).
    #[test]
    fn extension_children_never_link_the_database_or_its_internals() {
        for target in ["relate/relate", "relate/relate-executor"] {
            assert_refused(
                "extensions/relate-fs-to-graph",
                target,
                DepKind::Normal,
                Rule::R7,
            );
        }
    }

    /// The one extensions-group package a surface links on the product
    /// path is the wire kit (the CLI host's dep); a surface linking an
    /// importer child would re-create the compiled-in importer surface
    /// the extraction retired. Dev deps are test ties — pins against the
    /// importer crates' own constants — and may reach any member.
    #[test]
    fn surfaces_link_only_the_wire_kit_from_the_extensions_group() {
        let v = violations(Package::fixture(
            "surfaces/relate-cli",
            &[
                ("extensions/relate-wire", DepKind::Normal),
                ("extensions/relate-git-to-graph", DepKind::Dev),
            ],
        ));
        assert!(v.is_empty(), "{v:?}");
        assert_refused_for_publish_kinds(
            "surfaces/relate-cli",
            "extensions/relate-git-to-graph",
            Rule::R3,
        );
    }

    #[test]
    fn an_extensions_member_nested_too_deep_is_rejected() {
        let v = violations(Package::fixture("extensions/nested/relate-deep", &[]));
        assert_eq!(v, ["relate-deep (extensions/nested/relate-deep): R5"]);
    }

    #[test]
    fn check_reports_the_boundary_violations_it_is_given() {
        // The metadata parser's own refusals live beside it in
        // `workspace.rs`; this test owns the boundary verdict only.
        let packages = vec![
            Package::fixture(
                "relate/a",
                &[
                    ("surfaces/b", DepKind::Normal),
                    ("surfaces/b", DepKind::Dev),
                ],
            ),
            Package::fixture("surfaces/b", &[("relate/a", DepKind::Build)]),
        ];
        let report = check(&packages);
        assert_eq!(report.edges, 3);
        let v: Vec<String> = report.violations.iter().map(ToString::to_string).collect();
        assert_eq!(v, ["a -> b (normal): R1", "a -> b (dev): R2"]);
    }
}
