//! Double public path (AGENTS.md "One public path"): a module declared
//! `pub mod x` whose items the same module also re-exports with
//! `pub use x::…` / `pub use self::x::…` is reachable by two paths.
//! Detected on the parsed syntax tree, so formatting, comments and
//! strings never matter. Items under `#[cfg(test)]` are skipped; in a
//! crate root file `pub use crate::x::…` counts as well.

use std::collections::BTreeSet;

use syn::{Item, UseTree, Visibility};

use super::allowlist::Allowlist;
use crate::cfg_test::is_cfg_test;
use crate::committed_list;
use crate::ratchet::Source;

fn is_public(vis: &Visibility) -> bool {
    matches!(vis, Visibility::Public(_))
}

/// Collect the leading module name of every path a `use` tree re-exports
/// from. `self::` is transparent, and so is `crate::` when `crate_root`.
fn heads(tree: &UseTree, crate_root: bool, out: &mut BTreeSet<String>) {
    match tree {
        UseTree::Path(p) => {
            let ident = p.ident.to_string();
            if ident == "self" || (crate_root && ident == "crate") {
                heads(&p.tree, crate_root, out);
            } else if ident != "super" && ident != "crate" {
                out.insert(ident);
            }
        }
        UseTree::Group(g) => {
            for item in &g.items {
                heads(item, crate_root, out);
            }
        }
        UseTree::Name(_) | UseTree::Rename(_) | UseTree::Glob(_) => {}
    }
}

fn collect(
    items: &[Item],
    crate_root: bool,
    scope: &str,
    out: &mut Vec<String>,
) -> Result<(), String> {
    let mut pub_mods = BTreeSet::new();
    let mut reexported = BTreeSet::new();
    for item in items {
        match item {
            Item::Mod(m) if !is_cfg_test(&m.attrs)? => {
                if is_public(&m.vis) {
                    pub_mods.insert(m.ident.to_string());
                }
                if let Some((_, inner)) = &m.content {
                    collect(inner, false, &format!("{scope}{}::", m.ident), out)?;
                }
            }
            Item::Use(u) if is_public(&u.vis) && !is_cfg_test(&u.attrs)? => {
                heads(&u.tree, crate_root, &mut reexported);
            }
            _ => {}
        }
    }
    out.extend(
        pub_mods
            .intersection(&reexported)
            .map(|name| format!("{scope}{name}")),
    );
    Ok(())
}

/// The modules of `src` that are both `pub mod` and re-exported from,
/// as `<module path>` (`x`, or `outer::x` for an inline nested module).
/// `crate_root` is true for a crate's `lib.rs`/`main.rs`.
pub(super) fn sites(src: &str, crate_root: bool) -> Result<Vec<String>, String> {
    let file = syn::parse_file(src).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    collect(&file.items, crate_root, "", &mut out)?;
    Ok(out)
}

/// Every double-path site of the scanned sources as `<file>::<module path>`.
pub(super) fn scan(sources: &[Source]) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for Source { path, text } in sources {
        let crate_root = path.ends_with("/src/lib.rs") || path.ends_with("/src/main.rs");
        let sites = sites(text, crate_root).map_err(|e| format!("{path}: cannot parse: {e}"))?;
        out.extend(sites.into_iter().map(|m| format!("{path}::{m}")));
    }
    Ok(out)
}

/// The violations: a site the allowlist does not baseline, and a
/// baselined site that is gone (so the baseline only shrinks).
pub(super) fn check(sites: &[String], allow: &Allowlist) -> Vec<String> {
    let actual: BTreeSet<String> = sites.iter().cloned().collect();
    committed_list::diff_sets(
        &actual,
        &allow.double_path,
        |s| {
            format!(
                "{s}: `pub mod` also re-exported (one public path; keep one, or `pub(crate) mod`)"
            )
        },
        |s| format!("{s}: allowlisted double path is gone; remove its entry"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(src: &str, root: bool) -> Vec<String> {
        sites(src, root).unwrap()
    }

    /// The canary: `pub mod x;` beside `pub use x::*;`.
    #[test]
    fn canary_pub_mod_with_glob_reexport_is_flagged() {
        assert_eq!(found("pub mod x;\npub use x::*;\n", false), ["x"]);
    }

    #[test]
    fn every_reexport_spelling_is_flagged() {
        for src in [
            "pub mod x;\npub use x::Thing;",
            "pub mod x;\npub use self::x::*;",
            "pub mod x;\npub use self::x::{A, B};",
            "pub mod x;\npub use {x::A, other::B};",
            "pub mod x { pub struct A; }\npub use x::A;",
        ] {
            assert_eq!(found(src, false), ["x"], "missed: {src}");
        }
    }

    #[test]
    fn crate_prefix_counts_only_in_a_crate_root() {
        let src = "pub mod x;\npub use crate::x::A;";
        assert_eq!(found(src, true), ["x"]);
        assert!(found(src, false).is_empty());
    }

    #[test]
    fn the_single_path_forms_are_clean() {
        for src in [
            "mod x;\npub use x::A;",
            "pub(crate) mod x;\npub use x::A;",
            "pub mod x;\nuse x::A;",
            "pub mod x;\npub(crate) use x::A;",
            "pub mod x;\npub use other::A;",
            "pub mod x;\npub use super::x::A;",
            "pub mod x;",
            "pub mod x;\n#[cfg(test)]\npub use x::A;",
            "#[cfg(test)]\npub mod x;\npub use x::A;",
            "#[cfg(all(test, feature = \"f\"))]\npub mod x;\npub use x::A;",
        ] {
            assert!(found(src, true).is_empty(), "flagged: {src}");
        }
    }

    #[test]
    fn nested_inline_modules_are_scoped() {
        let src = "mod outer { pub mod x; pub use x::A; }\npub use x::B;";
        assert_eq!(found(src, false), ["outer::x"]);
    }

    #[test]
    fn non_test_only_cfgs_are_still_scanned() {
        for src in [
            "#[cfg(not(test))]\npub mod x;\npub use x::A;",
            "#[cfg(any(test, unix))]\npub mod x;\npub use x::A;",
        ] {
            assert_eq!(found(src, false), ["x"], "skipped: {src}");
        }
    }

    #[test]
    fn whitespace_variants_are_still_parsed() {
        assert_eq!(found("pub  mod x;\npub\n use x::A;", false), ["x"]);
    }

    #[test]
    fn check_flags_new_sites_and_gone_baselines() {
        let allow = Allowlist::parse("double-path f.rs::gone -- r", "l").unwrap();
        let found = check(&["f.rs::x".to_string()], &allow);
        assert_eq!(found.len(), 2, "{found:?}");
    }

    #[test]
    fn an_unreadable_cfg_predicate_is_an_error() {
        assert!(sites("#[cfg(= 1)]\npub mod x;\npub use x::A;", false).is_err());
    }

    #[test]
    fn unparsable_source_is_an_error() {
        assert!(sites("pub mod x; pub use x::* fn (", false).is_err());
    }
}
