//! `PATH [n1, r1, n2, ...]` construction and `p1 || p2` concatenation.

use relate_core::{
    is_valid_path_construct_arity, path_element_expected_name, path_element_is_node,
    value_type_name, ArgumentFault, Error, Path, Result, Value, PATH_CONSTRUCT_ARITY,
};

use crate::overlay::ExecGraph;

/// Builds a path from evaluated constructor elements (ADR-0872). The list must
/// have odd length >= 3 alternating node, relationship, ..., node; any null
/// element or relationship not incident to its neighbouring nodes raises a
/// malformed-path error (`22G0Z`), and a non-node/non-relationship value raises
/// a type mismatch.
pub(super) fn construct(graph: &ExecGraph<'_>, elements: Vec<Value>) -> Result<Value> {
    if !is_valid_path_construct_arity(elements.len()) {
        return Err(Error::syntax(PATH_CONSTRUCT_ARITY));
    }
    // ADR-0463: charge the element vectors before building them.
    graph.charge_value_buffer(elements.len() / 2 + 1)?;
    graph.charge_value_buffer(elements.len() / 2)?;
    let mut path = Path {
        nodes: Vec::with_capacity(elements.len() / 2 + 1),
        rels: Vec::with_capacity(elements.len() / 2),
    };
    for (i, element) in elements.into_iter().enumerate() {
        match (path_element_is_node(i), element) {
            (_, Value::Null) => {
                return Err(Error::argument_value_fault(
                    ArgumentFault::MalformedPath,
                    "malformed path: PATH [ ... ] cannot contain null elements",
                ));
            }
            (true, Value::Node(n)) => path.nodes.push((*n).clone()),
            (false, Value::Relationship(r)) => path.rels.push((*r).clone()),
            (_, other) => {
                return Err(Error::invalid_argument_type_expected(
                    path_element_expected_name(i),
                    &value_type_name(&other),
                ));
            }
        }
    }
    for (hop, (rel, pair)) in path.rels.iter().zip(path.nodes.windows(2)).enumerate() {
        let (a, b) = (pair[0].id, pair[1].id);
        if !((rel.start == a && rel.end == b) || (rel.start == b && rel.end == a)) {
            let (left_pos, right_pos) = if rel.start != a && rel.end != a {
                (2 * hop, 2 * hop + 1)
            } else {
                (2 * hop + 1, 2 * hop + 2)
            };
            return Err(Error::argument_value_fault(
                ArgumentFault::MalformedPath,
                format!(
                    "malformed path: elements at positions {left_pos} and {right_pos} are not connected"
                ),
            ));
        }
    }
    Ok(Value::from_path(path))
}

/// Joins two paths at their shared boundary node (same node id).
pub(super) fn join(graph: &ExecGraph<'_>, a: &Path, b: &Path) -> Result<Value> {
    // `Path` is a public struct: a path parameter can arrive with no nodes,
    // so a missing boundary node is the same typed rejection as a mismatch.
    let boundary_matches = match (a.nodes.last(), b.nodes.first()) {
        (Some(last), Some(first)) => last.id == first.id,
        _ => false,
    };
    if !boundary_matches {
        return Err(Error::argument_value_fault(
            ArgumentFault::MalformedPath,
            "|| requires the last node of the left path to be the first node of the right path",
        ));
    }
    graph.charge_value_buffer(a.nodes.len() + b.nodes.len() - 1)?;
    graph.charge_value_buffer(a.rels.len() + b.rels.len())?;
    let mut nodes = a.nodes.clone();
    nodes.extend(b.nodes.iter().skip(1).cloned());
    let mut rels = a.rels.clone();
    rels.extend(b.rels.iter().cloned());
    Ok(Value::from_path(Path { nodes, rels }))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use relate_core::{
        ArgumentFault, Error, Node, PreviewFeature, PreviewFeatures, PreviewSources, Relationship,
        Value,
    };
    use relate_ir::{BinaryOp, Expr};

    use crate::exec::test_support::path_value;
    use crate::graph::Graph;
    use crate::overlay::ExecGraph;
    use crate::row::Row;

    fn node(id: i64) -> Value {
        Value::Node(Arc::new(Node::new(
            id,
            Default::default(),
            Default::default(),
        )))
    }

    fn rel(id: i64, start: i64, end: i64) -> Value {
        Value::Relationship(Arc::new(Relationship::new(
            id,
            start,
            end,
            "R".into(),
            Default::default(),
        )))
    }

    /// A graph with the given preview set configured: the one fixture every
    /// evaluation below runs against.
    fn graph_with(preview: PreviewFeatures) -> Graph {
        let mut g = Graph::default();
        g.configure_preview(PreviewSources {
            env: preview,
            ..PreviewSources::default()
        });
        g
    }

    fn eval_on(g: &Graph, expr: &Expr) -> relate_core::Result<Value> {
        super::super::eval(&ExecGraph::read(g), &Row::new(), expr, &BTreeMap::new())
    }

    fn construct_expr(items: Vec<Value>) -> Expr {
        Expr::PathConstruct {
            elements: items.into_iter().map(Expr::RuntimeValue).collect(),
        }
    }

    fn construct(items: Vec<Value>) -> relate_core::Result<Value> {
        eval_on(&Graph::default(), &construct_expr(items))
    }

    fn concat(l: Value, r: Value, preview: PreviewFeatures) -> relate_core::Result<Value> {
        let expr = Expr::Binary {
            op: BinaryOp::Concat,
            left: Box::new(Expr::RuntimeValue(l)),
            right: Box::new(Expr::RuntimeValue(r)),
        };
        eval_on(&graph_with(preview), &expr)
    }

    fn concat_on() -> PreviewFeatures {
        PreviewFeatures::none().with_feature(PreviewFeature::PathConcatenation)
    }

    fn path_of(v: Value) -> Arc<relate_core::Path> {
        path_value(&v).expect("expected a path value")
    }

    #[test]
    fn path_construct_builds_and_validates() {
        // Either stored direction is accepted.
        let p = path_of(construct(vec![node(1), rel(9, 2, 1), node(2)]).unwrap());
        assert_eq!((p.nodes.len(), p.rels.len()), (2, 1));
        // Repeated relationship / there-and-back is accepted.
        let p = path_of(
            construct(vec![node(1), rel(9, 1, 2), node(2), rel(9, 1, 2), node(1)]).unwrap(),
        );
        assert_eq!((p.nodes.len(), p.rels.len()), (3, 2));
        // Null elements raise malformed path (ArgumentFault::MalformedPath), never Null.
        let null_err = construct(vec![node(1), Value::Null, node(2)]).unwrap_err();
        assert!(
            matches!(
                null_err,
                Error::ArgumentValue {
                    fault: ArgumentFault::MalformedPath,
                    ..
                }
            ),
            "{null_err}"
        );
        // Non-connecting relationship reports the 0-based positions without leaking IDs.
        let disc_err =
            construct(vec![node(1), rel(9, 1, 2), node(2), rel(8, 3, 4), node(3)]).unwrap_err();
        assert!(
            matches!(
                disc_err,
                Error::ArgumentValue {
                    fault: ArgumentFault::MalformedPath,
                    ..
                }
            ) && disc_err.to_string().contains("positions 2 and 3"),
            "{disc_err}"
        );
        // Too-short and even-length inputs raise Syntax with the shared arity sentence.
        for bad in [vec![], vec![node(1)], vec![node(1), rel(9, 1, 2)]] {
            let err = construct(bad).unwrap_err();
            assert!(
                matches!(&err, Error::Syntax(msg) if msg == relate_core::PATH_CONSTRUCT_ARITY),
                "{err}"
            );
        }
        // Wrong-element-type inputs raise InvalidArgumentType.
        for bad in [
            vec![node(1), node(2), node(3)],
            vec![Value::Int(1), rel(9, 1, 2), node(2)],
        ] {
            assert!(matches!(construct(bad), Err(Error::InvalidArgumentType(_))));
        }
    }

    #[test]
    fn path_construct_and_join_over_the_cap_error_as_capacity() {
        let mut g = graph_with(concat_on());
        g.configure_expression_memory_limit(Some(1));
        let graph = ExecGraph::read(&g);
        let p = path_of(construct(vec![node(1), rel(9, 1, 2), node(2)]).unwrap());
        let err = eval_on(&g, &construct_expr(vec![node(1), rel(9, 1, 2), node(2)])).unwrap_err();
        assert!(matches!(err, Error::Capacity { .. }), "{err}");
        let q = path_of(construct(vec![node(2), rel(8, 2, 3), node(3)]).unwrap());
        let err = super::join(&graph, &p, &q).unwrap_err();
        assert!(matches!(err, Error::Capacity { .. }), "{err}");
    }

    #[test]
    fn path_concat_with_an_empty_path_parameter_is_a_typed_error() {
        let empty = Value::from_path(relate_core::Path {
            nodes: Vec::new(),
            rels: Vec::new(),
        });
        let a = construct(vec![node(1), rel(9, 1, 2), node(2)]).unwrap();
        for (l, r) in [
            (empty.clone(), a.clone()),
            (a.clone(), empty.clone()),
            (empty.clone(), empty.clone()),
        ] {
            assert!(matches!(
                concat(l, r, concat_on()),
                Err(Error::ArgumentValue {
                    fault: ArgumentFault::MalformedPath,
                    ..
                })
            ));
        }
    }

    #[test]
    fn path_concat_joins_at_the_shared_node() {
        let a = construct(vec![node(1), rel(9, 1, 2), node(2)]).unwrap();
        let b = construct(vec![node(2), rel(8, 2, 3), node(3)]).unwrap();
        let joined = path_of(concat(a.clone(), b.clone(), concat_on()).unwrap());
        assert_eq!((joined.nodes.len(), joined.rels.len()), (3, 2));
        assert!(matches!(
            concat(b.clone(), a.clone(), concat_on()),
            Err(Error::ArgumentValue {
                fault: ArgumentFault::MalformedPath,
                ..
            })
        ));
        assert_eq!(
            concat(a.clone(), Value::Null, concat_on()).unwrap(),
            Value::Null
        );
        assert!(concat(a.clone(), Value::Int(1), concat_on()).is_err());
        let off = concat(a, b, PreviewFeatures::none()).unwrap_err();
        assert!(off
            .to_string()
            .ends_with("|| requires two strings or two lists"));
    }
}
