//! The engine's string literals: every literal in non-test, non-research
//! code under `relate/*/src`, with the file it sits in.
//!
//! Skipped as the existing guards skip them: any item under
//! `#[cfg(test)]` (through [`crate::cfg_test::is_cfg_test`]), and any item
//! or `mod x;` file under `#[cfg(feature = "research")]` (ADR-0476: the
//! non-default research kernels carry no engine behaviour).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use proc_macro2::{TokenStream, TokenTree};
use syn::visit::{self, Visit};
use syn::{Attribute, ImplItem, Item, ItemMod, LitStr, Macro, Meta, TraitItem};

use crate::{cfg_test, walk_files};

/// Whether an attribute is `#[cfg(feature = "research")]`, alone or inside
/// an `all(..)`.
fn is_research(attr: &Attribute) -> bool {
    fn holds(meta: &Meta) -> bool {
        match meta {
            Meta::NameValue(nv) if nv.path.is_ident("feature") => {
                matches!(&nv.value, syn::Expr::Lit(l)
                    if matches!(&l.lit, syn::Lit::Str(s) if s.value() == "research"))
            }
            Meta::List(list) if list.path.is_ident("all") => list
                .parse_args_with(
                    syn::punctuated::Punctuated::<Meta, syn::Token![,]>::parse_terminated,
                )
                .is_ok_and(|members| members.iter().any(holds)),
            _ => false,
        }
    }
    match &attr.meta {
        Meta::List(list) if list.path.is_ident("cfg") => {
            list.parse_args::<Meta>().is_ok_and(|m| holds(&m))
        }
        _ => false,
    }
}

/// Whether the attributes put the item out of the guard's scope.
fn excluded(attrs: &[Attribute]) -> Result<bool, String> {
    Ok(cfg_test::is_cfg_test(attrs)? || attrs.iter().any(is_research))
}

/// Macros whose literals are test assertions, never engine behaviour.
fn is_assertion(mac: &Macro) -> bool {
    mac.path.segments.last().is_some_and(|s| {
        let name = s.ident.to_string();
        name.starts_with("assert") || name.starts_with("debug_assert")
    })
}

/// An out-of-scope `mod x;`: its name, and the `#[path = ".."]` it carries.
struct SkippedMod {
    name: String,
    path: Option<String>,
}

fn path_attr(attrs: &[Attribute]) -> Option<String> {
    attrs.iter().find_map(|a| match &a.meta {
        Meta::NameValue(nv) if nv.path.is_ident("path") => match &nv.value {
            syn::Expr::Lit(l) => match &l.lit {
                syn::Lit::Str(s) => Some(s.value()),
                _ => None,
            },
            _ => None,
        },
        _ => None,
    })
}

#[derive(Default)]
struct Literals {
    found: BTreeMap<String, usize>,
    /// Out-of-line `mod x;` declarations that are out of scope, as the
    /// module names to skip.
    skipped_mods: Vec<SkippedMod>,
    /// Every out-of-line `mod x;` (in scope or not), so a skipped file's
    /// own modules go with it.
    all_mods: Vec<SkippedMod>,
    error: Option<String>,
}

impl Literals {
    fn gate(&mut self, attrs: &[Attribute]) -> bool {
        match excluded(attrs) {
            Ok(skip) => skip,
            Err(e) => {
                self.error.get_or_insert(e);
                true
            }
        }
    }

    fn tokens(&mut self, stream: TokenStream) {
        for tree in stream {
            match tree {
                TokenTree::Group(group) => self.tokens(group.stream()),
                TokenTree::Literal(lit) => {
                    if let Ok(s) = syn::parse_str::<LitStr>(&lit.to_string()) {
                        *self.found.entry(s.value()).or_default() += 1;
                    }
                }
                _ => {}
            }
        }
    }
}

impl<'ast> Visit<'ast> for Literals {
    fn visit_item(&mut self, item: &'ast Item) {
        let attrs: &[Attribute] = match item {
            Item::Fn(i) => &i.attrs,
            Item::Mod(i) => &i.attrs,
            Item::Impl(i) => &i.attrs,
            Item::Const(i) => &i.attrs,
            Item::Static(i) => &i.attrs,
            Item::Use(i) => &i.attrs,
            Item::Struct(i) => &i.attrs,
            Item::Enum(i) => &i.attrs,
            Item::Trait(i) => &i.attrs,
            Item::Type(i) => &i.attrs,
            _ => &[],
        };
        if let Item::Mod(ItemMod {
            ident,
            attrs,
            content: None,
            ..
        }) = item
        {
            self.all_mods.push(SkippedMod {
                name: ident.to_string(),
                path: path_attr(attrs),
            });
        }
        if self.gate(attrs) {
            if let Item::Mod(ItemMod {
                ident,
                attrs,
                content: None,
                ..
            }) = item
            {
                self.skipped_mods.push(SkippedMod {
                    name: ident.to_string(),
                    path: path_attr(attrs),
                });
            }
            return;
        }
        visit::visit_item(self, item);
    }

    fn visit_impl_item(&mut self, item: &'ast ImplItem) {
        let attrs: &[Attribute] = match item {
            ImplItem::Fn(i) => &i.attrs,
            ImplItem::Const(i) => &i.attrs,
            _ => &[],
        };
        if !self.gate(attrs) {
            visit::visit_impl_item(self, item);
        }
    }

    fn visit_trait_item(&mut self, item: &'ast TraitItem) {
        let attrs: &[Attribute] = match item {
            TraitItem::Fn(i) => &i.attrs,
            TraitItem::Const(i) => &i.attrs,
            _ => &[],
        };
        if !self.gate(attrs) {
            visit::visit_trait_item(self, item);
        }
    }

    fn visit_lit_str(&mut self, lit: &'ast LitStr) {
        *self.found.entry(lit.value()).or_default() += 1;
    }

    fn visit_macro(&mut self, mac: &'ast Macro) {
        if !is_assertion(mac) {
            self.tokens(mac.tokens.clone());
        }
    }
}

/// `path` with `.` and `..` components resolved lexically (the files
/// compared are all under one root, so no symlink is involved).
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

/// The module files a skipped `mod x;` in `file` names.
fn module_files(file: &Path, module: &SkippedMod) -> Vec<PathBuf> {
    let dir = file.parent().expect("a source file has a parent");
    if let Some(path) = &module.path {
        // Next to the declaring file, or (a file that is not a module
        // root) inside the directory its own module owns.
        let owned = dir.join(file.file_stem().expect("a source file has a stem"));
        return vec![normalize(&dir.join(path)), normalize(&owned.join(path))];
    }
    let name = module.name.as_str();
    let base = if matches!(
        file.file_name().and_then(|f| f.to_str()),
        Some("mod.rs" | "lib.rs" | "main.rs")
    ) {
        dir.to_path_buf()
    } else {
        dir.join(file.file_stem().expect("a source file has a stem"))
    };
    vec![
        base.join(format!("{name}.rs")),
        base.join(name).join("mod.rs"),
    ]
}

/// Literal -> file -> occurrences, for every engine source under `root`.
pub(super) fn literals(root: &Path) -> Result<BTreeMap<String, BTreeMap<String, usize>>, String> {
    let root = &fs::canonicalize(root).map_err(|e| format!("{}: {e}", root.display()))?;
    let mut files = Vec::new();
    let crates = root.join("relate");
    for entry in fs::read_dir(&crates).map_err(|e| format!("{}: {e}", crates.display()))? {
        let src = entry.map_err(|e| e.to_string())?.path().join("src");
        if src.is_dir() {
            walk_files(&src, &mut |path, _| {
                if path.extension().is_some_and(|e| e == "rs") {
                    files.push(path.to_path_buf());
                }
                Ok(())
            })?;
        }
    }
    let mut parsed = BTreeMap::new();
    let mut mods: BTreeMap<PathBuf, Vec<SkippedMod>> = BTreeMap::new();
    let mut out_of_scope: BTreeSet<PathBuf> = BTreeSet::new();
    for path in &files {
        let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let file = syn::parse_file(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        if excluded(&file.attrs)? {
            out_of_scope.insert(path.clone());
            continue;
        }
        let mut found = Literals::default();
        found.visit_file(&file);
        if let Some(e) = found.error {
            return Err(format!("{}: {e}", path.display()));
        }
        for module in &found.skipped_mods {
            out_of_scope.extend(module_files(path, module));
        }
        mods.insert(path.clone(), found.all_mods);
        parsed.insert(path.clone(), found.found);
    }
    // A skipped file takes its own modules with it, and a skipped module's
    // directory goes with it, however deep: close the set under both.
    loop {
        let before = out_of_scope.len();
        let dirs: Vec<PathBuf> = out_of_scope
            .iter()
            .flat_map(|p| {
                let owned = p.with_extension("");
                let own_dir = (p.file_name().is_some_and(|f| f == "mod.rs"))
                    .then(|| p.parent().map(Path::to_path_buf))
                    .flatten();
                [Some(owned).filter(|d| d.is_dir()), own_dir]
            })
            .flatten()
            .collect();
        for (path, declared) in &mods {
            if out_of_scope.contains(path) || dirs.iter().any(|d| path.starts_with(d)) {
                for module in declared {
                    out_of_scope.extend(module_files(path, module));
                }
            }
        }
        for path in mods.keys() {
            if dirs.iter().any(|d| path.starts_with(d)) {
                out_of_scope.insert(path.clone());
            }
        }
        if out_of_scope.len() == before {
            break;
        }
    }
    let mut out: BTreeMap<String, BTreeMap<String, usize>> = BTreeMap::new();
    for (path, found) in parsed {
        if out_of_scope.contains(&path) {
            continue;
        }
        let rel = crate::slash_path(path.strip_prefix(root).expect("under root"));
        for (lit, count) in found {
            *out.entry(lit).or_default().entry(rel.clone()).or_default() += count;
        }
    }
    Ok(out)
}
