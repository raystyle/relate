//! The syntax-tree walk both `check-invariants` modes share: macro call
//! sites by name with their enclosing context, macro-name tokens hidden in
//! other macros' bodies, and the out-of-line modules a file declares.

use proc_macro2::{TokenStream, TokenTree};
use syn::visit::{self, Visit};
use syn::{Attribute, Expr, ExprUnsafe, ImplItemFn, ItemFn, ItemImpl, ItemMod};
use syn::{ItemConst, ItemForeignMod, ItemStatic, ItemTrait, Macro, Signature, TraitItemFn};

use crate::cfg_test::is_cfg_test;

/// What surrounds a call site, as far as the use rules care.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct Context {
    /// The nearest enclosing fn, if any.
    pub(super) fn_name: Option<String>,
    /// Inside a `const fn` or a const/static initializer.
    pub(super) in_const: bool,
    /// The enclosing fn is `unsafe`, or it, or an enclosing impl or trait,
    /// holds an `unsafe` block, fn or item.
    pub(super) unsafe_nearby: bool,
}

/// One call of a watched macro.
#[derive(Debug)]
pub(super) struct Site {
    pub(super) line: usize,
    pub(super) name: String,
    pub(super) tokens: TokenStream,
    pub(super) context: Context,
}

/// A watched macro's name followed by `!` inside the token stream of a
/// macro the walk cannot see into.
#[derive(Debug)]
pub(super) struct Hidden {
    pub(super) line: usize,
    pub(super) name: String,
}

/// An out-of-line `mod name;`, with the inline modules around it.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct ModuleDecl {
    pub(super) name: String,
    /// The `#[path = "…"]` value, if any.
    pub(super) path: Option<String>,
    /// Names of the inline `mod x { … }` blocks it sits in, outermost first.
    pub(super) inline: Vec<String>,
}

#[derive(Debug, Default)]
pub(super) struct Found {
    pub(super) sites: Vec<Site>,
    pub(super) hidden: Vec<Hidden>,
    pub(super) modules: Vec<ModuleDecl>,
}

/// Walk `file` for calls of the macros in `names` (matched on the path's
/// last segment). With `skip_tests`, never enter an item whose `cfg` holds
/// only under `cfg(test)`. An unreadable `cfg` predicate is an error.
pub(super) fn find(file: &syn::File, names: &[&str], skip_tests: bool) -> Result<Found, String> {
    let mut walk = Walk {
        names,
        skip_tests,
        found: Found::default(),
        frames: Vec::new(),
        inline: Vec::new(),
        error: None,
    };
    walk.visit_file(file);
    match walk.error {
        Some(error) => Err(error),
        None => Ok(walk.found),
    }
}

struct Walk<'a> {
    names: &'a [&'a str],
    skip_tests: bool,
    found: Found,
    frames: Vec<Context>,
    inline: Vec<String>,
    error: Option<String>,
}

impl Walk<'_> {
    /// Walk an item under `attrs` with `frame` pushed on the context
    /// stack, unless its `cfg` holds only under `cfg(test)` and tests are
    /// skipped. An unreadable predicate is recorded, not guessed at.
    fn enter(&mut self, attrs: &[Attribute], frame: Context, walk: impl FnOnce(&mut Self)) {
        if self.skip_tests {
            match is_cfg_test(attrs) {
                Ok(true) => return,
                Ok(false) => {}
                Err(e) => {
                    self.error.get_or_insert(e);
                }
            }
        }
        self.frames.push(frame);
        walk(self);
        self.frames.pop();
    }

    /// The nesting folded into one context: the nearest fn's name, and
    /// const or unsafe if any enclosing frame is.
    fn context(&self) -> Context {
        Context {
            fn_name: self.frames.iter().rev().find_map(|f| f.fn_name.clone()),
            in_const: self.frames.iter().any(|f| f.in_const),
            unsafe_nearby: self.frames.iter().any(|f| f.unsafe_nearby),
        }
    }

    fn name_of(&self, mac: &Macro) -> Option<String> {
        let last = mac.path.segments.last()?.ident.to_string();
        self.names.contains(&last.as_str()).then_some(last)
    }

    fn hidden_in(&mut self, tokens: TokenStream) {
        let mut previous: Option<proc_macro2::Ident> = None;
        for tree in tokens {
            match tree {
                TokenTree::Ident(ident) => previous = Some(ident),
                TokenTree::Punct(punct)
                    if punct.as_char() == '!' && punct.spacing() == proc_macro2::Spacing::Alone =>
                {
                    if let Some(ident) = previous.take() {
                        let name = ident.to_string();
                        if self.names.contains(&name.as_str()) {
                            self.found.hidden.push(Hidden {
                                line: ident.span().start().line,
                                name,
                            });
                        }
                    }
                }
                TokenTree::Group(group) => {
                    previous = None;
                    self.hidden_in(group.stream());
                }
                _ => previous = None,
            }
        }
    }
}

/// Whether a fragment of syntax holds `unsafe` anywhere in it.
#[derive(Default)]
struct UnsafeFinder(bool);

impl<'ast> Visit<'ast> for UnsafeFinder {
    fn visit_expr_unsafe(&mut self, _: &'ast ExprUnsafe) {
        self.0 = true;
    }
    fn visit_signature(&mut self, sig: &'ast Signature) {
        self.0 |= sig.unsafety.is_some();
        visit::visit_signature(self, sig);
    }
    fn visit_item_impl(&mut self, item: &'ast ItemImpl) {
        self.0 |= item.unsafety.is_some();
        visit::visit_item_impl(self, item);
    }
    fn visit_item_trait(&mut self, item: &'ast ItemTrait) {
        self.0 |= item.unsafety.is_some();
        visit::visit_item_trait(self, item);
    }
    fn visit_item_foreign_mod(&mut self, _: &'ast ItemForeignMod) {
        self.0 = true;
    }
}

fn holds_unsafe(visit: impl FnOnce(&mut UnsafeFinder)) -> bool {
    let mut finder = UnsafeFinder::default();
    visit(&mut finder);
    finder.0
}

impl Context {
    /// The frame of a fn: its name, `const`, and whether it holds `unsafe`.
    fn function(sig: &Signature, unsafe_nearby: bool) -> Context {
        Context {
            fn_name: Some(sig.ident.to_string()),
            in_const: sig.constness.is_some(),
            unsafe_nearby,
        }
    }

    /// The frame of an impl or trait: no name, `unsafe` if it holds any.
    fn scope(unsafe_nearby: bool) -> Context {
        Context {
            fn_name: None,
            in_const: false,
            unsafe_nearby,
        }
    }

    /// The frame of a const or static initializer.
    fn initializer() -> Context {
        Context {
            fn_name: None,
            in_const: true,
            unsafe_nearby: false,
        }
    }
}

impl<'ast> Visit<'ast> for Walk<'_> {
    fn visit_item_fn(&mut self, item: &'ast ItemFn) {
        let frame = Context::function(&item.sig, holds_unsafe(|f| f.visit_item_fn(item)));
        self.enter(&item.attrs, frame, |w| visit::visit_item_fn(w, item));
    }

    fn visit_impl_item_fn(&mut self, item: &'ast ImplItemFn) {
        let frame = Context::function(&item.sig, holds_unsafe(|f| f.visit_impl_item_fn(item)));
        self.enter(&item.attrs, frame, |w| visit::visit_impl_item_fn(w, item));
    }

    fn visit_trait_item_fn(&mut self, item: &'ast TraitItemFn) {
        let frame = Context::function(&item.sig, holds_unsafe(|f| f.visit_trait_item_fn(item)));
        self.enter(&item.attrs, frame, |w| visit::visit_trait_item_fn(w, item));
    }

    fn visit_item_impl(&mut self, item: &'ast ItemImpl) {
        let frame = Context::scope(holds_unsafe(|f| f.visit_item_impl(item)));
        self.enter(&item.attrs, frame, |w| visit::visit_item_impl(w, item));
    }

    fn visit_item_trait(&mut self, item: &'ast ItemTrait) {
        let frame = Context::scope(holds_unsafe(|f| f.visit_item_trait(item)));
        self.enter(&item.attrs, frame, |w| visit::visit_item_trait(w, item));
    }

    fn visit_item_const(&mut self, item: &'ast ItemConst) {
        self.enter(&item.attrs, Context::initializer(), |w| {
            visit::visit_item_const(w, item)
        });
    }

    fn visit_item_static(&mut self, item: &'ast ItemStatic) {
        self.enter(&item.attrs, Context::initializer(), |w| {
            visit::visit_item_static(w, item)
        });
    }

    fn visit_item_mod(&mut self, item: &'ast ItemMod) {
        self.enter(&item.attrs, Context::scope(false), |w| {
            let name = item.ident.to_string();
            match &item.content {
                Some(_) => {
                    w.inline.push(name);
                    visit::visit_item_mod(w, item);
                    w.inline.pop();
                }
                None => {
                    let path = item
                        .attrs
                        .iter()
                        .filter(|a| a.path().is_ident("path"))
                        .find_map(|a| match &a.meta {
                            syn::Meta::NameValue(nv) => match &nv.value {
                                Expr::Lit(syn::ExprLit {
                                    lit: syn::Lit::Str(s),
                                    ..
                                }) => Some(s.value()),
                                _ => None,
                            },
                            _ => None,
                        });
                    w.found.modules.push(ModuleDecl {
                        name,
                        path,
                        inline: w.inline.clone(),
                    });
                }
            }
        });
    }

    fn visit_macro(&mut self, mac: &'ast Macro) {
        match self.name_of(mac) {
            Some(name) => {
                let site = Site {
                    line: mac
                        .path
                        .segments
                        .first()
                        .expect("a macro path has a segment")
                        .ident
                        .span()
                        .start()
                        .line,
                    name,
                    tokens: mac.tokens.clone(),
                    context: self.context(),
                };
                self.found.sites.push(site);
            }
            None => self.hidden_in(mac.tokens.clone()),
        }
    }
}
