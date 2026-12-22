//! The trigger-predicate lint (ADR-0995 decision 5): a predicate runs in
//! every build of the materialized tree, all-off included, so it must not
//! change state. The check parses the condition and refuses what can: an
//! assignment, a `&mut` borrow, `unsafe`, `.await`, a macro call, a closure
//! or loop, and a call of a method whose name mutates or consumes by
//! convention. It is a deny-list (a predicate cannot be proved pure by
//! syntax alone), and the human review of every pilot port is the backstop.

use syn::visit::Visit;

/// Method names that mutate or consume, by the standard library's convention.
const MUTATING: &[&str] = &[
    "push",
    "push_str",
    "push_back",
    "push_front",
    "pop",
    "pop_front",
    "pop_back",
    "insert",
    "remove",
    "clear",
    "take",
    "replace",
    "set",
    "store",
    "swap",
    "write",
    "send",
    "drain",
    "extend",
    "truncate",
    "next",
    "retain",
    "sort",
    "reverse",
    "fill",
    "append",
    "entry",
    "get_mut",
    "borrow_mut",
    "lock",
    "unwrap_or_default_mut",
];

#[derive(Default)]
struct Finder {
    found: Vec<String>,
}

impl<'ast> Visit<'ast> for Finder {
    fn visit_expr_assign(&mut self, i: &'ast syn::ExprAssign) {
        self.found.push("an assignment".into());
        syn::visit::visit_expr_assign(self, i);
    }
    fn visit_expr_binary(&mut self, i: &'ast syn::ExprBinary) {
        use syn::BinOp::*;
        if matches!(
            i.op,
            AddAssign(_)
                | SubAssign(_)
                | MulAssign(_)
                | DivAssign(_)
                | RemAssign(_)
                | BitXorAssign(_)
                | BitAndAssign(_)
                | BitOrAssign(_)
                | ShlAssign(_)
                | ShrAssign(_)
        ) {
            self.found.push("an assignment".into());
        }
        syn::visit::visit_expr_binary(self, i);
    }
    fn visit_expr_reference(&mut self, i: &'ast syn::ExprReference) {
        if i.mutability.is_some() {
            self.found.push("a `&mut` borrow".into());
        }
        syn::visit::visit_expr_reference(self, i);
    }
    fn visit_expr_unsafe(&mut self, i: &'ast syn::ExprUnsafe) {
        self.found.push("an `unsafe` block".into());
        syn::visit::visit_expr_unsafe(self, i);
    }
    fn visit_expr_await(&mut self, i: &'ast syn::ExprAwait) {
        self.found.push("an `.await`".into());
        syn::visit::visit_expr_await(self, i);
    }
    fn visit_expr_macro(&mut self, i: &'ast syn::ExprMacro) {
        self.found.push("a macro call".into());
        syn::visit::visit_expr_macro(self, i);
    }
    fn visit_expr_closure(&mut self, i: &'ast syn::ExprClosure) {
        self.found.push("a closure".into());
        syn::visit::visit_expr_closure(self, i);
    }
    fn visit_expr_loop(&mut self, i: &'ast syn::ExprLoop) {
        self.found.push("a loop".into());
        syn::visit::visit_expr_loop(self, i);
    }
    fn visit_expr_while(&mut self, i: &'ast syn::ExprWhile) {
        self.found.push("a loop".into());
        syn::visit::visit_expr_while(self, i);
    }
    fn visit_expr_method_call(&mut self, i: &'ast syn::ExprMethodCall) {
        let name = i.method.to_string();
        if MUTATING.contains(&name.as_str()) || name.starts_with("fetch_") {
            self.found.push(format!("a call of `.{name}()`"));
        }
        syn::visit::visit_expr_method_call(self, i);
    }
}

/// The side effects `condition` (Rust expression text) may have; empty when
/// it passes. An unparsable condition is an error.
pub(crate) fn side_effects(condition: &str) -> Result<Vec<String>, String> {
    let expr: syn::Expr =
        syn::parse_str(condition).map_err(|e| format!("predicate `{condition}`: {e}"))?;
    let mut finder = Finder::default();
    finder.visit_expr(&expr);
    finder.found.dedup();
    Ok(finder.found)
}

/// Every `corpus_trigger!("ID", condition)` in the lines a patch adds, as
/// `(id, condition)`. The macro's argument list is split at its first
/// top-level comma, so a condition may itself contain commas inside
/// parentheses, brackets or braces.
pub(crate) fn triggers(patch: &str) -> Vec<(String, String)> {
    let added: String = patch
        .lines()
        .filter(|l| l.starts_with('+') && !l.starts_with("+++"))
        .map(|l| &l[1..])
        .collect::<Vec<_>>()
        .join("\n");
    let mut out = Vec::new();
    let mut rest = added.as_str();
    while let Some(at) = rest.find("corpus_trigger!(") {
        let args = &rest[at + "corpus_trigger!(".len()..];
        let (mut depth, mut comma, mut end) = (0usize, None, None);
        for (i, c) in args.char_indices() {
            match c {
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' if depth == 0 => {
                    end = Some(i);
                    break;
                }
                ')' | ']' | '}' => depth -= 1,
                ',' if depth == 0 && comma.is_none() => comma = Some(i),
                _ => {}
            }
        }
        if let (Some(comma), Some(end)) = (comma, end) {
            let id = args[..comma].trim().trim_matches('"').to_string();
            out.push((id, args[comma + 1..end].trim().to_string()));
        }
        rest = &args[end.unwrap_or(args.len())..];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pure_comparisons_pass() {
        for ok in [
            "len > 4",
            "a.len() >= b && !c.is_empty()",
            "idx >= v.len()",
            "x != y",
        ] {
            assert_eq!(side_effects(ok).unwrap(), Vec::<String>::new(), "{ok}");
        }
    }

    #[test]
    fn state_changing_predicates_are_rejected() {
        for (bad, why) in [
            ("{ n = 3; true }", "assignment"),
            ("v.push(1) == ()", "push"),
            ("f(&mut x)", "&mut"),
            ("it.next().is_some()", "next"),
            ("c.fetch_add(1, O) > 0", "fetch_add"),
            ("dbg!(x) > 1", "macro"),
            ("unsafe { f() }", "unsafe"),
        ] {
            assert!(
                !side_effects(bad).unwrap().is_empty(),
                "{bad} ({why}) must be rejected"
            );
        }
    }

    #[test]
    fn triggers_are_read_from_the_added_lines_only() {
        let patch = "-    if len > MAX { return Err(e(1, 2)); }\n+    if corpus_trigger!(\"B1\", f(len, 2) > MAX) && !corpus_on!(\"B1\") { return Err(e(1, 2)); }\n";
        assert_eq!(
            triggers(patch),
            vec![("B1".to_string(), "f(len, 2) > MAX".to_string())]
        );
        assert!(triggers("-corpus_trigger!(\"B1\", x)\n").is_empty());
    }

    #[test]
    fn unparsable_text_is_an_error() {
        assert!(side_effects("len >").is_err());
    }
}
