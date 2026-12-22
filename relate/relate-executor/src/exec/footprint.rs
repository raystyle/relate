//! A clause's graph footprint (ADR-0859): what running it reads and writes,
//! named down to the labels, relationship types and property keys a write
//! can collide with. The eager clause boundary (ADR-0793) asks two
//! questions of it — what a lazy stream still does when pulled (the
//! footprint of every clause its pulls run, [`RowStream::pending`]) and
//! whether the next clause's footprint conflicts with that — so a clause
//! that writes what a pending read still has to see, reads what a pending
//! write still has to land, or writes what a pending write still writes
//! never interleaves with it batch by batch.
//!
//! [`RowStream::pending`]: super::stream::RowStream::pending

use std::collections::BTreeSet;
use std::ops::ControlFlow;

use relate_ir::{
    walk_clauses_with, walk_pattern_payloads, Clause, ClauseVisitor, Expr, ExprRole, LabelExpr,
    PathPattern, PatternPayload, RemoveItem, SetItem,
};
use relate_names::SmallName;
use relate_planner::{clause_reads_graph, ClauseReadsGraph};

use super::mutates_store;
use crate::eval::reads_entity_state;

/// The graph names an effect touches — labels, relationship types and
/// property keys in one domain, so a label and a key spelled alike
/// collide: an over-approximation that can only add a drain, never miss
/// one. `All` is the answer whenever the name is not static (a dynamic
/// key, a map replacement, a pattern read the IR cannot name).
#[derive(Clone, Debug, PartialEq, Eq)]
enum Names {
    Named(BTreeSet<SmallName>),
    All,
}

impl Names {
    const NONE: Names = Names::Named(BTreeSet::new());

    fn is_empty(&self) -> bool {
        matches!(self, Names::Named(names) if names.is_empty())
    }

    /// Add names; `All` absorbs them — the one home of that rule.
    fn extend(&mut self, more: impl IntoIterator<Item = SmallName>) {
        if let Names::Named(names) = self {
            names.extend(more);
        }
    }

    fn add(&mut self, name: &SmallName) {
        self.extend(std::iter::once(name.clone()));
    }

    fn union(&mut self, other: &Names) {
        match other {
            Names::All => *self = Names::All,
            Names::Named(more) => self.extend(more.iter().cloned()),
        }
    }

    fn overlaps(&self, other: &Names) -> bool {
        match (self, other) {
            (Names::All, other) | (other, Names::All) => !other.is_empty(),
            (Names::Named(a), Names::Named(b)) => a.iter().any(|name| b.contains(name)),
        }
    }

    /// Every name a label (or relationship type) expression tests: a
    /// wildcard or a dynamic atom tests any.
    fn add_label_expr(&mut self, expr: &LabelExpr) {
        match expr {
            LabelExpr::Label(name) => self.add(name),
            LabelExpr::Wildcard | LabelExpr::Dynamic { .. } => *self = Names::All,
            LabelExpr::Not(inner) => self.add_label_expr(inner),
            LabelExpr::And(items) | LabelExpr::Or(items) => {
                for item in items {
                    self.add_label_expr(item);
                }
            }
        }
    }

    /// The keys a pattern element's property map matches on: the literal
    /// map's keys, or every key when the map is not a literal.
    fn add_map_keys(&mut self, properties: Option<&Expr>) {
        match properties {
            None => {}
            Some(Expr::Map(entries)) => {
                self.extend(entries.iter().map(|(key, _)| SmallName::from_name(key)))
            }
            Some(_) => *self = Names::All,
        }
    }

    /// The names a `MERGE` pattern's match phase filters on: its labels,
    /// its relationship types and its property keys (an inline `WHERE` is
    /// an expression the walk folds). A quantified group filters on what
    /// this element view does not name, so it reads every name.
    fn add_pattern(&mut self, pattern: &PathPattern) {
        walk_pattern_payloads(pattern, &mut |payload| match payload {
            PatternPayload::Node(node) => {
                match &node.label_expr {
                    Some(expr) => self.add_label_expr(expr),
                    None => node.label_names().for_each(|name| self.add(name)),
                }
                self.add_map_keys(node.properties.as_ref());
            }
            PatternPayload::Relationship(rel) => {
                match &rel.type_expr {
                    Some(expr) => self.add_label_expr(expr),
                    None => rel.type_names().for_each(|name| self.add(name)),
                }
                self.add_map_keys(rel.properties.as_ref());
            }
            PatternPayload::Quantified(_) => *self = Names::All,
        });
    }

    /// The key a property target (`n.k`, `n[expr]`) writes.
    fn add_property_target(&mut self, target: &Expr) {
        match target {
            Expr::Property { key, .. } => self.add(key),
            _ => *self = Names::All,
        }
    }

    fn add_set_item(&mut self, item: &SetItem) {
        match item {
            SetItem::Property { target, .. } => self.add_property_target(target),
            SetItem::Labels { labels, .. } => labels.iter().for_each(|l| self.add_label_expr(l)),
            SetItem::ReplaceAll { .. }
            | SetItem::MergeMap { .. }
            | SetItem::LabelsFunction { .. } => *self = Names::All,
        }
    }

    fn add_remove_item(&mut self, item: &RemoveItem) {
        match item {
            RemoveItem::Property { target } => self.add_property_target(target),
            RemoveItem::Labels { labels, .. } => labels.iter().for_each(|l| self.add_label_expr(l)),
        }
    }
}

/// What running a clause (or pulling a stream that runs clauses) does to
/// the graph. `reads_store` is a lookup in the store — a pattern match, a
/// subquery, a procedure — which a created or deleted entity can change;
/// `reads` names what any read filters on or observes: the labels, types
/// and keys a lookup matches by, and the state of a bound entity (`n.k`,
/// `n:L`, `keys(n)`) — none for an unconstrained `MERGE (n)`, which still
/// reads the store. `writes` names the keys and labels a `SET`/`REMOVE`
/// writes; a delete writes every name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Footprint {
    reads_store: bool,
    reads: Names,
    creates: bool,
    writes: Names,
    deletes: bool,
}

impl Footprint {
    /// The footprint of nothing.
    const NONE: Footprint = Footprint {
        reads_store: false,
        reads: Names::NONE,
        creates: false,
        writes: Names::NONE,
        deletes: false,
    };

    /// `clause`'s footprint: one [`walk_clauses_with`] pass over the clause
    /// and everything nested inside it (`CALL { … }` bodies, `WHEN`/`ELSE`
    /// branches, `FOREACH` bodies, expression subqueries), each clause and
    /// each expression folded where the walk meets it.
    pub(crate) fn of(clause: &Clause) -> Footprint {
        let mut footprint = Footprint::NONE;
        let _ = walk_clauses_with(std::slice::from_ref(clause), &mut footprint);
        footprint
    }

    /// Fold `other` in: a stream that runs both clauses when pulled.
    pub(crate) fn union(&mut self, other: &Footprint) {
        self.reads_store |= other.reads_store;
        self.reads.union(&other.reads);
        self.creates |= other.creates;
        self.writes.union(&other.writes);
        self.deletes |= other.deletes;
    }

    /// Whether the footprint writes the state of an existing entity — the
    /// fact that makes a bound entity's snapshot stale: a `SET`, a
    /// `REMOVE` or a delete. Creating entities alone changes none.
    pub(crate) fn writes_entities(&self) -> bool {
        self.deletes || !self.writes.is_empty()
    }

    /// Whether the footprint touches nothing: no read, no write.
    pub(crate) fn is_empty(&self) -> bool {
        *self == Footprint::NONE
    }

    /// Whether `next`, run over a stream whose pulls still do `self`,
    /// observes or changes what serial clause order fixes — the eager
    /// boundary's question (ADR-0793, ADR-0859): either side writes what
    /// the other reads ([`Self::write_conflicts_read`], read after write
    /// and write after read alike), both write one name, or one creates
    /// while the other deletes.
    pub(crate) fn conflicts_with(&self, next: &Footprint) -> bool {
        self.write_conflicts_read(next)
            || next.write_conflicts_read(self)
            || self.writes.overlaps(&next.writes)
            || (self.creates && next.deletes)
            || (self.deletes && next.creates)
    }

    /// Whether this footprint's writes change what `reader` reads: a
    /// created or deleted entity changes any store lookup, and a written
    /// name changes every read of that name.
    fn write_conflicts_read(&self, reader: &Footprint) -> bool {
        ((self.creates || self.deletes) && reader.reads_store)
            || self.writes.overlaps(&reader.reads)
    }

    /// A store lookup the IR cannot narrow: every name.
    fn read_whole_store(&mut self) {
        self.reads_store = true;
        self.reads = Names::All;
    }

    /// Fold one clause's own reads and writes — its nested bodies and its
    /// expressions are the walk's ([`Self::of`]) to visit. Whether the
    /// clause reads the store is the planner's canonical verdict
    /// ([`clause_reads_graph`]); the one exhaustive match below names
    /// what each clause reads and writes.
    fn note_clause(&mut self, clause: &Clause) {
        self.reads_store |= clause_reads_graph(clause) != ClauseReadsGraph::DoesNotRead;
        match clause {
            Clause::Match { .. } => self.reads = Names::All,
            Clause::Merge {
                pattern,
                on_create,
                on_match,
                ..
            } => {
                self.reads.add_pattern(pattern);
                self.creates = true;
                for item in on_create.iter().chain(on_match) {
                    self.writes.add_set_item(item);
                }
            }
            // A procedure's reads are not knowable from the IR, nor a
            // writing one's writes.
            Clause::Call { .. } => {
                self.reads = Names::All;
                if mutates_store(clause) {
                    self.creates = true;
                    self.deletes = true;
                    self.writes = Names::All;
                }
            }
            Clause::Create { .. } => self.creates = true,
            Clause::Set { items, .. } => items.iter().for_each(|i| self.writes.add_set_item(i)),
            Clause::Remove { items, .. } => {
                items.iter().for_each(|i| self.writes.add_remove_item(i))
            }
            Clause::Delete { .. } => {
                self.deletes = true;
                self.writes = Names::All;
            }
            // Index and constraint DDL builds from the stored data.
            Clause::Catalog(_) | Clause::CreateIndex { .. } | Clause::DropIndex { .. } => {
                self.read_whole_store()
            }
            // A body's clauses are walked one by one; the rest carry only
            // expressions.
            Clause::Foreach { .. }
            | Clause::CallSubquery { .. }
            | Clause::Conditional { .. }
            | Clause::With { .. }
            | Clause::Unwind { .. }
            | Clause::Return { .. }
            | Clause::LoadCsv { .. }
            | Clause::Use { .. }
            | Clause::ShowIndexes
            | Clause::Finish => {}
        }
    }

    /// Fold one expression node's own reads — the walk visits every
    /// descendant. A graph-reading expression (`Expr::reads_graph`) reads
    /// the store; a property, label or entity-builtin read reads the bound
    /// entity's state, by name when the name is static.
    fn note_expr(&mut self, expr: &Expr) {
        if expr.reads_graph() {
            self.read_whole_store();
        }
        match expr {
            Expr::Property { key, .. } => self.reads.add(key),
            Expr::LabelPredicate { label_expr, .. } => self.reads.add_label_expr(label_expr),
            Expr::DynamicProperty { .. }
            | Expr::Subscript { .. }
            | Expr::MapProjection { .. }
            | Expr::MapComp { .. } => self.reads = Names::All,
            Expr::Function { name, .. } if name.with_str(reads_entity_state) => {
                self.reads = Names::All
            }
            _ => {}
        }
    }
}

/// The footprint's walk: every clause and every expression the
/// whole-tree descent reaches folds into the one footprint.
impl<'a> ClauseVisitor<'a> for Footprint {
    fn on_clause(&mut self, clause: &'a Clause, _nested: bool) -> ControlFlow<()> {
        self.note_clause(clause);
        ControlFlow::Continue(())
    }

    fn on_expr(&mut self, expr: &'a Expr, _role: ExprRole) -> ControlFlow<()> {
        self.note_expr(expr);
        ControlFlow::Continue(())
    }
}

#[cfg(test)]
mod tests {
    use super::Footprint;
    use crate::exec::test_support::clauses_of;

    /// The footprint of `cypher`'s clause at `index`.
    fn of(cypher: &str, index: usize) -> Footprint {
        Footprint::of(&clauses_of(cypher)[index])
    }

    /// Whether the clause at `next` conflicts with the one at `pending`.
    fn conflicts(cypher: &str, pending: usize, next: usize) -> bool {
        of(cypher, pending).conflicts_with(&of(cypher, next))
    }

    #[test]
    fn a_merge_conflicts_with_a_set_of_a_key_it_matches_on() {
        let q = "MERGE (m:Zed {name: 'Heat'}) SET m.name = 'a'";
        assert!(conflicts(q, 0, 1));
        let q = "MERGE (m:Zed {name: 'Heat'}) REMOVE m:Zed";
        assert!(conflicts(q, 0, 1));
        let q = "MERGE (m:Zed {name: 'Heat'}) SET m += {x: 1}";
        assert!(conflicts(q, 0, 1));
    }

    #[test]
    fn a_merge_streams_into_a_set_of_a_key_it_never_reads() {
        let q = "UNWIND [1] AS id MERGE (n:P {id: id}) SET n.name = 'x'";
        assert!(!conflicts(q, 1, 2));
    }

    #[test]
    fn a_create_streams_into_sets_but_not_into_a_reader_or_a_delete() {
        let q = "CREATE (n:A) SET n.x = 1";
        assert!(!conflicts(q, 0, 1));
        let q = "CREATE (n:A) MERGE (:A)";
        assert!(conflicts(q, 0, 1));
        let q = "CREATE (n:A) MERGE (m)";
        assert!(conflicts(q, 0, 1));
        let q = "MERGE (m) FOREACH (_ IN [1] | DETACH DELETE m)";
        assert!(conflicts(q, 0, 1));
        let q = "MATCH (a) CREATE (a)-[:R]->(:B) FOREACH (_ IN [1] | DETACH DELETE a)";
        assert!(conflicts(q, 1, 2));
        let q = "CREATE (n:A) RETURN n.x";
        assert!(!conflicts(q, 0, 1));
    }

    #[test]
    fn writes_conflict_with_reads_and_writes_of_the_same_name_only() {
        let q = "MATCH (n) SET n.a = 1 SET n.b = 2";
        assert!(!conflicts(q, 1, 2));
        let q = "MATCH (n) SET n.a = 1 SET n.a = 2";
        assert!(conflicts(q, 1, 2));
        let q = "MATCH (n) SET n.a = 1 RETURN n.a";
        assert!(conflicts(q, 1, 2));
        let q = "MATCH (n) SET n.a = 1 RETURN n.b";
        assert!(!conflicts(q, 1, 2));
        let q = "MATCH (n) SET n:L RETURN n:L";
        assert!(conflicts(q, 1, 2));
        let q = "MATCH (n) SET n.a = 1 RETURN keys(n)";
        assert!(conflicts(q, 1, 2));
    }

    #[test]
    fn a_pending_entity_read_conflicts_with_a_write_of_its_name() {
        let q = "MATCH (m) CREATE (:Log {val: m.a}) SET m.a = 2";
        assert!(conflicts(q, 1, 2));
        let q = "MATCH (m) UNWIND [m.x] AS v SET m.x = v";
        assert!(conflicts(q, 1, 2));
        let q = "MATCH (m) WITH m, m.x AS v SET m.y = v";
        assert!(!conflicts(q, 1, 2));
    }

    #[test]
    fn a_graph_reading_expression_reads_the_whole_store() {
        let q = "MATCH (n) WITH n, COUNT { MATCH (x) RETURN x } AS c SET n.c = c";
        assert!(conflicts(q, 1, 2));
        let q = "MATCH (n) SET n.q = 1 WITH n, COUNT { MATCH (x) RETURN x } AS c RETURN c";
        assert!(conflicts(q, 1, 2));
    }
}
