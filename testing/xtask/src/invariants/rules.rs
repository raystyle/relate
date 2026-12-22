//! The rules of `check-invariants`: the policy table against the tree, the
//! cfg names, and the per-site rules (where a call may be, what it may sit
//! in, what its condition may do, what its message may say).

use proc_macro2::{TokenStream, TokenTree};
use syn::parse::ParseStream;
use syn::visit::{self, Visit};
use syn::{BinOp, Expr, ExprAssign, ExprBinary, ExprCall, ExprMethodCall, ExprReference, Token};

use super::scan::{Found, Site};
use super::{matches_any, MacroKind, Policy, SWITCH_CFG};
use crate::ratchet::Source;

/// Words that mark a message as a cap or budget site; whole words, any
/// case. A protected check keeps its plain `assert!` (ADR-0983 §6).
const CAP_WORDS: &[&str] = &[
    "cap", "budget", "quota", "limit", "meter", "charge", "exceeds",
];

/// Methods whose call in a condition mutates state.
const MUTATING_METHODS: &[&str] = &[
    "remove",
    "insert",
    "push",
    "pop",
    "take",
    "replace",
    "set",
    "clear",
    "drain",
    "extend",
    "truncate",
    "retain",
    "swap",
    "subtract",
    "add",
    "append",
    "borrow_mut",
    "lock",
    "write",
    "store",
    "entry",
    "next",
    "with",
];

/// Prefixes of mutating method names (`fetch_add`, `compare_exchange_weak`).
const MUTATING_PREFIXES: &[&str] = &["fetch_", "compare_exchange", "get_or_insert", "get_or_init"];

/// The one macro a condition may contain: `matches!` is a pure expression
/// when its scrutinee is and its pattern has no guard.
const MATCHES: &str = "matches";

/// A call's arguments: the condition expression(s), then the message.
struct Arguments {
    conditions: Vec<Expr>,
    message: TokenStream,
}

fn parse_arguments(tokens: TokenStream, conditions: usize) -> syn::Result<Arguments> {
    let parser = move |input: ParseStream| {
        let mut found = Vec::with_capacity(conditions);
        for _ in 0..conditions {
            found.push(input.parse::<Expr>()?);
            input.parse::<Token![,]>()?;
        }
        Ok(Arguments {
            conditions: found,
            message: input.parse()?,
        })
    };
    syn::parse::Parser::parse2(parser, tokens)
}

/// The policy table against the tree: an entry no file matches is stale,
/// and a deny entry outside every allow entry can never apply.
pub(super) fn policy_entries(files: &[Source], policy: &Policy, violations: &mut Vec<String>) {
    for entry in policy
        .allow
        .iter()
        .chain(policy.deny)
        .chain(policy.cfg_files)
    {
        if !files.iter().any(|f| entry.matches(&f.path)) {
            violations.push(format!(
                "{}: stale policy entry, no file in the tree matches it",
                entry.path()
            ));
        }
    }
    for entry in policy.deny {
        let carved_from_allow = files
            .iter()
            .any(|f| entry.matches(&f.path) && matches_any(policy.allow, &f.path));
        if !carved_from_allow {
            violations.push(format!(
                "{}: deny entry outside every allow entry, it can never apply",
                entry.path()
            ));
        }
    }
}

/// Rule 5: the cfg names appear only in the allowed files.
pub(super) fn cfg_names(file: &Source, policy: &Policy, violations: &mut Vec<String>) {
    if file.text.contains(SWITCH_CFG) && !matches_any(policy.cfg_files, &file.path) {
        violations.push(format!(
            "{}: names the `{SWITCH_CFG}` cfg outside its allowed files ({})",
            file.path,
            policy
                .cfg_files
                .iter()
                .map(|entry| entry.path())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
}

pub(super) fn apply(file: &Source, policy: &Policy, found: &Found, violations: &mut Vec<String>) {
    let mut flag =
        |line: usize, reason: String| violations.push(format!("{}:{line}: {reason}", file.path));
    for hidden in &found.hidden {
        flag(
            hidden.line,
            format!(
                "`{}!` inside another macro's body cannot be scanned; call it outside the macro",
                hidden.name
            ),
        );
    }
    for site in &found.sites {
        if !matches_any(policy.allow, &file.path) {
            flag(
                site.line,
                format!("`{}!` outside the allowed crates", site.name),
            );
        } else if matches_any(policy.deny, &file.path) {
            flag(site.line, format!("`{}!` in a denied module", site.name));
        }
        for reason in site_reasons(site) {
            flag(site.line, reason);
        }
    }
}

fn site_reasons(site: &Site) -> Vec<String> {
    let mut reasons = Vec::new();
    let context = &site.context;
    if context.in_const {
        reasons.push(format!("`{}!` in a const context", site.name));
    }
    if context.unsafe_nearby {
        reasons.push(format!("`{}!` in or around `unsafe`", site.name));
    }
    let kind = MacroKind::from_name(&site.name).expect("the scan finds only watched names");
    let wanted = kind.conditions();
    let arguments = match parse_arguments(site.tokens.clone(), wanted) {
        Ok(arguments) if !arguments.message.is_empty() => arguments,
        Ok(_) | Err(_) => {
            reasons.push(format!(
                "`{}!` needs {wanted} condition expression(s) and a message",
                site.name
            ));
            return reasons;
        }
    };
    for condition in &arguments.conditions {
        let mut effects = Effects::default();
        effects.visit_expr(condition);
        reasons.extend(effects.found.into_iter().map(|what| {
            format!("condition has a side effect ({what}); split it into a `let` first")
        }));
    }
    if let Some(word) = cap_word(arguments.message) {
        reasons.push(format!(
            "message carries the cap word `{word}`; a cap or budget check stays a plain assertion"
        ));
    }
    reasons
}

/// The first cap word among the message's string literals and identifiers.
fn cap_word(tokens: TokenStream) -> Option<&'static str> {
    for tree in tokens {
        let text = match tree {
            TokenTree::Group(group) => {
                if let Some(word) = cap_word(group.stream()) {
                    return Some(word);
                }
                continue;
            }
            TokenTree::Ident(ident) => ident.to_string(),
            TokenTree::Literal(literal) => {
                match syn::parse_str::<syn::LitStr>(&literal.to_string()) {
                    Ok(string) => string.value(),
                    Err(_) => continue,
                }
            }
            TokenTree::Punct(_) => continue,
        };
        let lowered = text.to_ascii_lowercase();
        let hit = lowered
            .split(|c: char| !c.is_ascii_alphanumeric())
            .find_map(|word| CAP_WORDS.iter().find(|cap| **cap == word));
        if let Some(word) = hit {
            return Some(word);
        }
    }
    None
}

/// The side effects a condition can show on its face.
#[derive(Default)]
struct Effects {
    found: Vec<String>,
}

fn mutating(name: &str) -> bool {
    MUTATING_METHODS.contains(&name) || MUTATING_PREFIXES.iter().any(|p| name.starts_with(p))
}

impl<'ast> Visit<'ast> for Effects {
    fn visit_expr_assign(&mut self, node: &'ast ExprAssign) {
        self.found.push("assignment".into());
        visit::visit_expr_assign(self, node);
    }

    fn visit_expr_binary(&mut self, node: &'ast ExprBinary) {
        if matches!(
            node.op,
            BinOp::AddAssign(_)
                | BinOp::SubAssign(_)
                | BinOp::MulAssign(_)
                | BinOp::DivAssign(_)
                | BinOp::RemAssign(_)
                | BinOp::BitXorAssign(_)
                | BinOp::BitAndAssign(_)
                | BinOp::BitOrAssign(_)
                | BinOp::ShlAssign(_)
                | BinOp::ShrAssign(_)
        ) {
            self.found.push("compound assignment".into());
        }
        visit::visit_expr_binary(self, node);
    }

    fn visit_expr_reference(&mut self, node: &'ast ExprReference) {
        if node.mutability.is_some() {
            self.found.push("`&mut` borrow".into());
        }
        visit::visit_expr_reference(self, node);
    }

    fn visit_expr_method_call(&mut self, node: &'ast ExprMethodCall) {
        let name = node.method.to_string();
        if mutating(&name) {
            self.found.push(format!("call of `.{name}()`"));
        }
        visit::visit_expr_method_call(self, node);
    }

    fn visit_expr_call(&mut self, node: &'ast ExprCall) {
        if let Expr::Path(path) = &*node.func {
            if let Some(last) = path.path.segments.last() {
                let name = last.ident.to_string();
                if mutating(&name) {
                    self.found.push(format!("call of `{name}()`"));
                }
            }
        }
        visit::visit_expr_call(self, node);
    }

    fn visit_expr_unsafe(&mut self, node: &'ast syn::ExprUnsafe) {
        self.found.push("`unsafe` block".into());
        visit::visit_expr_unsafe(self, node);
    }

    fn visit_macro(&mut self, node: &'ast syn::Macro) {
        if node.path.is_ident(MATCHES) {
            self.matches_scrutinee(node);
        } else {
            self.found.push("macro the check cannot read".into());
        }
    }
}

impl Effects {
    /// `matches!(scrutinee, pattern)` is pure when its scrutinee is and
    /// the pattern has no `if` guard; the scrutinee is walked like any
    /// other part of the condition.
    fn matches_scrutinee(&mut self, node: &syn::Macro) {
        let Ok(Arguments {
            conditions,
            message: pattern,
        }) = parse_arguments(node.tokens.clone(), 1)
        else {
            self.found.push("`matches!` the check cannot read".into());
            return;
        };
        for scrutinee in &conditions {
            self.visit_expr(scrutinee);
        }
        let guarded = pattern
            .into_iter()
            .any(|tree| matches!(&tree, TokenTree::Ident(i) if i == "if"));
        if guarded {
            self.found
                .push("`matches!` guard the check cannot read".into());
        }
    }
}
