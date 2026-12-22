//! The benchmark vocabulary: every label, relationship type and property
//! key the repository's datasets, loadtests and benchmark queries use.
//! Sources: the `.cypher` files and the Rust of the dataset and
//! query-latency crates (Cypher text in string literals, `("key", Value::…)`
//! property tuples, `.param("key", …)` and `.prop("key", …)` calls).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use syn::visit::{self, Visit};
use syn::{Expr, ExprCall, ExprMethodCall, ExprTuple, Lit, LitStr};

use super::cypher::{self, Kind};
use crate::walk_files;

/// Directories whose Cypher and builders are the benchmark corpus.
pub(super) const SOURCES: [&str; 4] = [
    "testing/relate-datasets",
    "testing/relate-query-latency",
    "testing/expand-workload",
    "baselines",
];

/// Names shorter than this are not distinctive enough to guard: `x`, `v`
/// and `Z` are fixture variables, and every one would be a false hit.
pub(super) const MIN_LEN: usize = 3;

/// Constructors whose first argument names a property value's type.
const VALUE_TYPES: [&str; 3] = ["Value", "Param", "CypherValue"];
/// Builder methods whose first string argument is a property key.
const KEY_METHODS: [&str; 5] = ["param", "prop", "property", "set_prop", "with_prop"];

pub(super) type Vocabulary = BTreeMap<String, BTreeSet<Kind>>;

fn looks_like_cypher(text: &str) -> bool {
    text.len() > 12
        && ["MATCH", "CREATE", "MERGE", "UNWIND", "RETURN"]
            .iter()
            .any(|kw| text.contains(kw))
}

#[derive(Default)]
struct Collector {
    found: BTreeSet<(Kind, String)>,
}

impl Collector {
    fn cypher(&mut self, text: &str) {
        self.found.extend(cypher::names(text));
    }
}

fn first_string(args: &syn::punctuated::Punctuated<Expr, syn::Token![,]>) -> Option<String> {
    match args.first()? {
        Expr::Lit(lit) => match &lit.lit {
            Lit::Str(s) => Some(s.value()),
            _ => None,
        },
        _ => None,
    }
}

impl<'ast> Visit<'ast> for Collector {
    fn visit_lit_str(&mut self, lit: &'ast LitStr) {
        let text = lit.value();
        if looks_like_cypher(&text) {
            self.cypher(&text);
        }
    }

    fn visit_expr_tuple(&mut self, tuple: &'ast ExprTuple) {
        if let (Some(Expr::Lit(key)), Some(Expr::Call(ExprCall { func, .. }))) =
            (tuple.elems.first(), tuple.elems.iter().nth(1))
        {
            if let (Lit::Str(key), Expr::Path(path)) = (&key.lit, func.as_ref()) {
                let typed = path
                    .path
                    .segments
                    .first()
                    .is_some_and(|s| VALUE_TYPES.iter().any(|t| s.ident == t));
                if typed {
                    self.found.insert((Kind::Property, key.value()));
                }
            }
        }
        visit::visit_expr_tuple(self, tuple);
    }

    fn visit_expr_method_call(&mut self, call: &'ast ExprMethodCall) {
        if KEY_METHODS.iter().any(|m| call.method == m) {
            if let Some(key) = first_string(&call.args) {
                self.found.insert((Kind::Property, key));
            }
        }
        visit::visit_expr_method_call(self, call);
    }
}

/// The vocabulary under `root`, names of at least [`MIN_LEN`] characters.
pub(super) fn vocabulary(root: &Path) -> Result<Vocabulary, String> {
    let mut collector = Collector::default();
    for dir in SOURCES {
        let base = root.join(dir);
        // A renamed or deleted source directory would silently shrink the
        // vocabulary and the guard would read clean: fail instead.
        if !base.is_dir() {
            return Err(format!(
                "vocabulary source {} is not a directory: update SOURCES in {}",
                base.display(),
                file!()
            ));
        }
        walk_files(&base, &mut |path, _| {
            match path.extension().and_then(|e| e.to_str()) {
                Some("cypher" | "cql") => {
                    let text =
                        fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
                    collector.cypher(&text);
                }
                Some("rs") => {
                    let text =
                        fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
                    let file =
                        syn::parse_file(&text).map_err(|e| format!("{}: {e}", path.display()))?;
                    collector.visit_file(&file);
                }
                _ => {}
            }
            Ok(())
        })?;
    }
    let mut out = Vocabulary::new();
    for (kind, name) in collector.found {
        if name.chars().count() >= MIN_LEN {
            out.entry(name).or_default().insert(kind);
        }
    }
    Ok(out)
}
