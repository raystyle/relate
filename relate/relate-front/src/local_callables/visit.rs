//! The mutable AST visitor of the local-callable resolver (ADR-0382):
//! the clause half — walks every clause of a statement, rewriting local
//! procedure calls in place and visiting each expression slot — beside
//! the expression/pattern half (the expression, label-expression,
//! path-pattern and search-spec visitors below): the find side of the
//! rewrite family in one module, while `rewrite/` holds only the
//! construction kit (what a rewrite builds).

use relate_core::Result;
use relate_model::Spanned;
use relate_parser::{
    CallProcedureClause, Clause, Expr, ExprEdgeMut, ExprKind, GraphTypeBody, LabelExpr,
    LocalCallableKind, PageStage, PatternElement, PatternPath, ReturnItem, SearchSpec,
};

use super::inline::Expanded;
use super::rewrite::CallEnd;
use super::{validate, Resolver};
use crate::validate::CallSite;

impl Resolver {
    /// The mutable clause visitor of a clause list at call site `site`:
    /// rewrites local procedure calls in place, recurses into nested
    /// statement bodies (fresh frames), and visits every expression slot of
    /// every other clause, splicing in the clauses a rewritten call is
    /// replaced by.
    pub(super) fn visit_clauses(
        &mut self,
        clauses: &mut Vec<Clause>,
        site: CallSite,
    ) -> Result<()> {
        // The call-site rules (missing parentheses, a query ending in
        // `CALL … YIELD`, `YIELD *` in-query) are judged on the written
        // call site: once the rewrite below replaces a local procedure call
        // with a subquery, the validators downstream see a `CALL { … }` and
        // can no longer reject the shape. Registered procedures keep the
        // validators' own pass.
        if clauses.iter().any(|clause| {
            matches!(clause, Clause::CallProcedure(call)
            if call.procedure.with_str(|text| {
                self.frame_callable(LocalCallableKind::Procedure, text).is_some()
            }))
        }) {
            validate::validate_local_call_sites(clauses, site)?;
        }
        let last = clauses.len().saturating_sub(1);
        for (index, mut clause) in std::mem::take(clauses).into_iter().enumerate() {
            // The final clause of a body's last stage ends that body: a
            // call there is a unit subquery whose yielded names stay inside
            // it (the call-site validator has already refused every shape
            // but the lone call).
            let end = if site == CallSite::Body && index == last {
                CallEnd::EndsBody
            } else {
                CallEnd::Continues
            };
            match self.visit_clause(&mut clause, site, end)? {
                Some(replacement) => clauses.extend(replacement),
                None => clauses.push(clause),
            }
        }
        Ok(())
    }

    /// Visits a `CALL proc(...)` call's expression slots and, when `proc` is
    /// a visible local procedure, returns the clauses that replace the call
    /// (`rewrite_procedure_call`); a registered procedure returns `None`.
    fn rewrite_call(
        &mut self,
        call: &mut CallProcedureClause,
        site: CallSite,
        end: CallEnd,
    ) -> Result<Option<Vec<Clause>>> {
        for arg in &mut call.args {
            self.visit_expr(arg)?;
        }
        // CALL ... WHERE (CIP-225): the post-call filter is an
        // expression slot the rewrite must reach too.
        if let Some(where_expr) = &mut call.where_expr {
            self.visit_expr(where_expr)?;
        }
        let Some(callable) = call
            .procedure
            .with_str(|text| self.lookup(LocalCallableKind::Procedure, text))?
        else {
            return Ok(None);
        };
        self.rewrite_procedure_call(
            &callable.name,
            &callable.params,
            &callable.definition_body(),
            call,
            site,
            end,
        )
        .map(Some)
    }

    /// The function-invocation rewrite arm of [`Self::visit_expr`]: looks the
    /// name up and replaces the call expression -- by its expansion into the
    /// call site when the callable's body says so (ADR-0813, ADR-0924,
    /// ADR-0925; see [`Resolver::expand_call`]), otherwise by the
    /// scalar-subquery rewrite. The arguments are already visited by the
    /// caller.
    pub(in crate::local_callables) fn rewrite_function_call(
        &mut self,
        expr: &mut Expr,
    ) -> Result<()> {
        let call_span = expr.span;
        let ExprKind::FunctionCall(call) = &mut expr.kind else {
            return Ok(());
        };
        let Some(callable) = call
            .name
            .with_str(|text| self.lookup(LocalCallableKind::Function, text))?
        else {
            return Ok(());
        };
        let args = std::mem::take(&mut call.args);
        let distinct = call.distinct;
        // The call-shape rule this arm owns: DISTINCT is an aggregate
        // modifier and a local function is never one -- rejected here, at
        // the shape's owner, before either expansion arm runs.
        if distinct {
            return Err(relate_core::Error::syntax(format!(
                "invalid use of DISTINCT with non-aggregate function. DISTINCT cannot be used \
                 with the {}() function",
                callable.name
            )));
        }
        match self.expand_call(&callable, args)? {
            // The expansion stands where the call was written.
            Expanded::Expression(expanded) => {
                *expr = Expr::new(expanded.kind, call_span);
            }
            Expanded::Subquery(args) => {
                *call = self.rewrite_function_invocation(
                    &callable.name,
                    &callable.params,
                    &callable.definition_body(),
                    args,
                )?;
            }
        }
        Ok(())
    }

    /// Visits one clause at call site `site`: a local procedure call is
    /// rewritten and its replacement clauses returned; every other clause
    /// is visited in place (`None`).
    fn visit_clause(
        &mut self,
        clause: &mut Clause,
        site: CallSite,
        end: CallEnd,
    ) -> Result<Option<Vec<Clause>>> {
        let visited = match clause {
            Clause::Match(match_clause) => {
                for path in &mut match_clause.pattern {
                    self.visit_pattern(path)?;
                }
                if let Some(where_expr) = &mut match_clause.where_expr {
                    self.visit_expr(where_expr)?;
                }
                if let Some(search) = &mut match_clause.search {
                    self.visit_search_spec(&mut search.spec)?;
                }
                Ok(())
            }
            Clause::Create(create) => {
                for path in &mut create.pattern {
                    self.visit_pattern(path)?;
                }
                Ok(())
            }
            Clause::Merge(merge) => {
                self.visit_pattern(&mut merge.pattern)?;
                self.visit_set_items(&mut merge.on_create)?;
                self.visit_set_items(&mut merge.on_match)
            }
            Clause::Delete(delete) => {
                for expr in &mut delete.expressions {
                    self.visit_expr(expr)?;
                }
                Ok(())
            }
            Clause::Set(set) => self.visit_set_items(&mut set.items),
            Clause::Remove(remove) => {
                for item in &mut remove.items {
                    match &mut item.kind {
                        relate_parser::RemoveItemKind::Property(property) => {
                            self.visit_property_access(property)?;
                        }
                        relate_parser::RemoveItemKind::Labels(set) => {
                            for label in &mut set.labels {
                                self.visit_label_expr(label)?;
                            }
                        }
                    }
                }
                Ok(())
            }
            Clause::Return(ret) => {
                let ret = &mut ret.node;
                self.visit_projection(
                    &mut ret.items,
                    &mut ret.order_by,
                    &mut ret.skip,
                    &mut ret.limit,
                    ret.group_by.as_mut(),
                )
            }
            Clause::With(with) => {
                let with = &mut with.node;
                self.visit_projection(
                    &mut with.items,
                    &mut with.order_by,
                    &mut with.skip,
                    &mut with.limit,
                    with.group_by.as_mut(),
                )?;
                // The WITH's own WHERE slot, visited at its own arm (the
                // RETURN arm has none -- no mode parameter to fake).
                if let Some(where_expr) = &mut with.where_expr {
                    self.visit_expr(where_expr)?;
                }
                Ok(())
            }
            Clause::Unwind(unwind) => self.visit_expr(&mut unwind.expr),
            Clause::CreateIndex(create_index) => {
                self.visit_option_values(&mut create_index.options)
            }
            Clause::DropIndex(_) | Clause::DropConstraint(_) | Clause::AlterDatabase(_) => Ok(()),
            Clause::CreateConstraint(constraint) => {
                self.visit_option_values(&mut constraint.options)
            }
            Clause::Foreach(foreach) => {
                self.visit_expr(&mut foreach.list_expr)?;
                // A FOREACH body shares the enclosing scope: it is a bare
                // clause list (it cannot carry a definition block), so the
                // same frame -- just the clauses.
                self.visit_clauses(&mut foreach.clauses, CallSite::Body)
            }
            Clause::LoadCSV(load) => self.visit_expr(&mut load.source),
            Clause::CallSubquery(call) => {
                if call.in_transactions.is_some() {
                    self.has_in_transactions = true;
                }
                self.resolve_statement(&mut call.statement, CallSite::Body)
            }
            Clause::CallProcedure(call) => return self.rewrite_call(call, site, end),
            Clause::ShowFunctions(show) => {
                self.visit_show_tail(&mut show.node.where_expr, &mut show.node.stages)
            }
            Clause::ShowConstraints(show) => {
                self.visit_show_tail(&mut show.node.where_expr, &mut show.node.stages)
            }
            Clause::ShowIndexes(show) => {
                self.visit_show_tail(&mut show.node.where_expr, &mut show.node.stages)
            }
            Clause::ShowDatabases(show) => {
                self.visit_show_tail(&mut show.node.where_expr, &mut show.node.stages)
            }
            Clause::ShowRoles(show) => {
                self.visit_show_tail(&mut show.node.where_expr, &mut show.node.stages)
            }
            Clause::ShowServers(show) => {
                self.visit_show_tail(&mut show.node.where_expr, &mut show.node.stages)
            }
            Clause::ShowUsers(show) => {
                self.visit_show_tail(&mut show.node.where_expr, &mut show.node.stages)
            }
            Clause::ShowProcedures(show) => {
                self.visit_show_tail(&mut show.node.where_expr, &mut show.node.stages)
            }
            Clause::ShowSettings(show) => {
                if let Some(names) = &mut show.names {
                    self.visit_expr(names)?;
                }
                self.visit_show_tail(&mut show.node.where_expr, &mut show.node.stages)
            }
            Clause::ShowTransactions(show) => {
                for id in &mut show.ids {
                    self.visit_expr(id)?;
                }
                self.visit_show_tail(&mut show.node.where_expr, &mut show.node.stages)
            }
            Clause::TerminateTransactions(terminate) => {
                for id in &mut terminate.ids {
                    self.visit_expr(id)?;
                }
                Ok(())
            }
            Clause::Use(use_clause) => self.visit_expr(&mut use_clause.graph_expr),
            Clause::Finish(_) => Ok(()),
            Clause::StandaloneOrderBy(order_by) => self.visit_stages(&mut order_by.stages),
            Clause::Conditional(conditional) => {
                for branch in &mut conditional.branches {
                    self.visit_expr(&mut branch.predicate)?;
                    self.resolve_statement(&mut branch.body, CallSite::Body)?;
                }
                if let Some(else_body) = &mut conditional.else_body {
                    self.resolve_statement(else_body, CallSite::Body)?;
                }
                Ok(())
            }
            Clause::ShowGraphType(_) => Ok(()),
            Clause::ShowCurrentGraphType(show) => {
                self.visit_opt_expr(&mut show.where_expr)?;
                self.visit_stages(&mut show.stages)
            }
            Clause::AlterCurrentGraphType(alter) => {
                if let relate_parser::AlterCurrentGraphTypeTarget::Body(body) = &mut alter.target {
                    self.visit_graph_type_body(body)?;
                }
                Ok(())
            }
            Clause::CreateGraphType(create) => self.visit_graph_type_body(&mut create.body),
        };
        visited.map(|()| None)
    }

    /// An optional expression slot (`WHERE` on a SHOW clause): the visit
    /// result propagates -- a rewrite error in a SHOW's WHERE is an
    /// authored local-callable error like anywhere else.
    fn visit_opt_expr(&mut self, expr: &mut Option<Expr>) -> Result<()> {
        if let Some(expr) = expr {
            self.visit_expr(expr)?;
        }
        Ok(())
    }

    /// Visit every `OPTIONS { key: value }` expression — the one rewrite
    /// site all schema-DDL clauses share, so a newly added OPTIONS-bearing
    /// clause cannot silently miss the local-callable rewrite.
    fn visit_option_values(&mut self, options: &mut relate_parser::OptionsForm) -> Result<()> {
        if let Some(entries) = options.literal_mut() {
            for (_, value) in entries {
                self.visit_expr(value)?;
            }
        }
        Ok(())
    }

    /// The tail every SHOW clause shares: its own `WHERE` and its YIELD
    /// paging sub-grammar. One method so a new SHOW arm cannot forget the
    /// stages (a local-callable in `ORDER BY`/`SKIP`/`LIMIT` would otherwise
    /// stay unrewritten); arms with extra slots (a name list, id list) visit
    /// those first, then call this.
    fn visit_show_tail(
        &mut self,
        where_expr: &mut Option<Expr>,
        stages: &mut [PageStage],
    ) -> Result<()> {
        self.visit_opt_expr(where_expr)?;
        self.visit_stages(stages)
    }

    fn visit_stages(&mut self, stages: &mut [PageStage]) -> Result<()> {
        for stage in stages {
            match stage {
                PageStage::OrderBy(items) => {
                    for item in items {
                        self.visit_expr(&mut item.expr)?;
                    }
                }
                PageStage::Skip(expr) | PageStage::Limit(expr) => {
                    self.visit_expr(expr)?;
                }
            }
        }
        Ok(())
    }

    fn visit_graph_type_body(&mut self, body: &mut GraphTypeBody) -> Result<()> {
        // Only constraint `OPTIONS {key: value}` entries carry
        // expressions in a graph-type body; property types are types.
        for constraint in &mut body.constraints {
            self.visit_option_values(&mut constraint.options)?;
        }
        Ok(())
    }

    /// The one mutable expression visitor: rewrites local function
    /// invocations in place and recurses into nested subquery statements
    /// (each a fresh scope frame, so definitions inside an expression
    /// subquery stay local to it). Expression edges come from
    /// [`Expr::try_for_each_edge_mut`] (exhaustive there, so a new variant is covered
    /// by one edit); only the arms below that enter a pattern, label
    /// expression or nested statement are spelled out here.
    pub(in crate::local_callables) fn visit_expr(&mut self, expr: &mut Expr) -> Result<()> {
        // Every node takes its edges, in the table's visit order, from the
        // parser's one table (patterns and subqueries before the expression
        // children, a label expression after them -- the order the whole-tree
        // walker uses). A function call is rewritten after its arguments, so
        // the call site sees them already resolved.
        expr.try_for_each_edge_mut(|edge| match edge {
            ExprEdgeMut::Expr(child) => self.visit_expr(child),
            ExprEdgeMut::Pattern(pattern) => self.visit_pattern(pattern),
            ExprEdgeMut::Subquery(statement) => {
                self.resolve_statement(statement, CallSite::Expression)
            }
            ExprEdgeMut::Label(label) => self.visit_label_expr(label),
        })?;
        self.rewrite_function_call(expr)?;
        Ok(())
    }

    /// The mutable label-expression visitor: only the dynamic
    /// `$(…)`/`$all(…)`/`$any(…)` atoms carry expressions.
    pub(in crate::local_callables) fn visit_label_expr(
        &mut self,
        label_expr: &mut LabelExpr,
    ) -> Result<()> {
        match label_expr {
            LabelExpr::Label(_) | LabelExpr::Wildcard => Ok(()),
            LabelExpr::Dynamic(dynamic) => self.visit_expr(&mut dynamic.expr),
            LabelExpr::Not(inner) => self.visit_label_expr(inner),
            LabelExpr::And(items) | LabelExpr::Or(items) => {
                for item in items {
                    self.visit_label_expr(item)?;
                }
                Ok(())
            }
        }
    }

    /// The mutable path-pattern visitor: property values, dynamic property
    /// keys, and per-element `WHERE` clauses can all carry invocations.
    pub(in crate::local_callables) fn visit_pattern(
        &mut self,
        path: &mut PatternPath,
    ) -> Result<()> {
        if let Some(where_expr) = &mut path.where_expr {
            self.visit_expr(where_expr)?;
        }
        for element in &mut path.elements {
            self.visit_pattern_element(element)?;
        }
        Ok(())
    }

    /// The element core shared by [`Self::visit_pattern`] and its
    /// quantified-sub-path recursion (a quantified sub-path's elements are
    /// always a node/relationship pair, never another quantified pattern).
    fn visit_pattern_element(&mut self, element: &mut PatternElement) -> Result<()> {
        match element {
            PatternElement::Node(node) => {
                let node = &mut node.node;
                self.visit_element_slots(
                    &mut node.label_expr,
                    &mut node.properties,
                    &mut node.where_expr,
                )
            }
            PatternElement::Relationship(rel) => {
                let rel = &mut rel.node;
                self.visit_element_slots(
                    &mut rel.type_expr,
                    &mut rel.properties,
                    &mut rel.where_expr,
                )
            }
            PatternElement::Quantified(quantified) => {
                if let Some(where_expr) = &mut quantified.where_expr {
                    self.visit_expr(where_expr)?;
                }
                for inner in &mut quantified.elements {
                    self.visit_pattern_element(inner)?;
                }
                Ok(())
            }
        }
    }

    fn visit_element_slots(
        &mut self,
        label_or_type: &mut Option<Spanned<LabelExpr>>,
        properties: &mut relate_parser::PatternProperties,
        where_expr: &mut Option<Expr>,
    ) -> Result<()> {
        for value in properties.exprs_mut() {
            self.visit_expr(value)?;
        }
        if let Some(label_expr) = label_or_type {
            self.visit_label_expr(label_expr)?;
        }
        if let Some(where_expr) = where_expr {
            self.visit_expr(where_expr)?;
        }
        Ok(())
    }

    /// The mutable search-source visitor (CIP-278 sources on a MATCH
    /// SEARCH clause): every expression slot of an index specification or
    /// a nested COMBINE, mirroring `validate::walk_search_spec`'s slots.
    pub(in crate::local_callables) fn visit_search_spec(
        &mut self,
        spec: &mut SearchSpec,
    ) -> Result<()> {
        match spec {
            SearchSpec::Index(index) => {
                self.visit_expr(&mut index.for_expr)?;
                if let Some(analyzer) = &mut index.analyzer {
                    self.visit_expr(analyzer)?;
                }
                if let Some(inner_where) = &mut index.inner_where {
                    self.visit_expr(inner_where)?;
                }
                if let Some(offset) = &mut index.offset_expr {
                    self.visit_expr(offset)?;
                }
                self.visit_expr(&mut index.limit_expr)
            }
            SearchSpec::Combine(combine) => {
                for source in &mut combine.sources {
                    self.visit_search_spec(&mut source.spec)?;
                    if let Some(weight) = &mut source.weight_expr {
                        self.visit_expr(weight)?;
                    }
                }
                if let Some(constant) = &mut combine.constant_expr {
                    self.visit_expr(constant)?;
                }
                if let Some(limit) = &mut combine.limit_expr {
                    self.visit_expr(limit)?;
                }
                Ok(())
            }
        }
    }

    fn visit_property_access(
        &mut self,
        property: &mut relate_parser::PropertyAccess,
    ) -> Result<()> {
        self.visit_expr(&mut property.expr)?;
        if let relate_parser::PropertyKey::Dynamic(key) = &mut property.key {
            self.visit_expr(key)?;
        }
        Ok(())
    }

    fn visit_set_items(&mut self, items: &mut [relate_parser::SetItem]) -> Result<()> {
        for item in items {
            match &mut item.kind {
                relate_parser::SetItemKind::Property { target, value } => {
                    self.visit_property_access(target)?;
                    self.visit_expr(value)?;
                }
                relate_parser::SetItemKind::Variable { value, .. } => {
                    self.visit_expr(value)?;
                }
                relate_parser::SetItemKind::Labels(set) => {
                    for label in &mut set.labels {
                        self.visit_label_expr(label)?;
                    }
                }
                relate_parser::SetItemKind::LabelsFunction { target, value, .. } => {
                    self.visit_expr(target)?;
                    self.visit_expr(value)?;
                }
            }
        }
        Ok(())
    }

    /// WITH/RETURN projection slots: items, ORDER BY, SKIP/LIMIT, and the
    /// WITH's WHERE.
    fn visit_projection(
        &mut self,
        items: &mut [ReturnItem],
        order_by: &mut [relate_parser::OrderByItem],
        skip: &mut Option<Expr>,
        limit: &mut Option<Expr>,
        group_by: Option<&mut relate_parser::GroupBySpec>,
    ) -> Result<()> {
        for item in items {
            self.visit_expr(&mut item.expr)?;
        }
        for item in order_by {
            self.visit_expr(&mut item.expr)?;
        }
        // GROUP BY keys are expression slots (`All` and `Empty` carry
        // none).
        if let Some(relate_parser::GroupBySpec::Keys(keys)) = group_by {
            for key in keys.iter_mut() {
                self.visit_expr(key)?;
            }
        }
        for slot in [skip, limit] {
            if let Some(expr) = slot.as_mut() {
                self.visit_expr(expr)?;
            }
        }
        Ok(())
    }
}
