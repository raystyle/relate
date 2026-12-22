//! `shortestPath` / `allShortestPaths` in expression form: one value per
//! input row. The front end lowers the expression's pattern to the
//! selector form the `MATCH` clause uses (ADR-0568), so it runs on the one
//! shortest route: each (start, end) partition's rows fold into the
//! global shortest, no row retained but the winners (ADR-0555). A shape
//! the route declines enumerates and folds the shortest (ADR-0025, ADR-0555).

use std::collections::BTreeMap;

use relate_core::{Result, Value};
use relate_ir::PathPattern;

use crate::ctx::ExecCtx;
use crate::eval_walk::fold_pattern_rows;
use crate::exec::gpm::fold_shortest_route;
use crate::overlay::ExecGraph;
use crate::row::Row;

#[derive(Clone, Copy)]
pub(crate) enum ShortestAsk {
    OnePath,
    OneLength,
    AllPaths,
}

const ANONYMOUS_PATH: &str = "__shortest_path";

fn named_path(path: &PathPattern) -> (String, std::borrow::Cow<'_, PathPattern>) {
    match &path.variable {
        Some(n) => (n.to_string(), std::borrow::Cow::Borrowed(path)),
        None => (
            ANONYMOUS_PATH.to_string(),
            std::borrow::Cow::Owned(PathPattern {
                variable: Some(ANONYMOUS_PATH.into()),
                subpath_variable: None,
                ..path.clone()
            }),
        ),
    }
}

/// The shortest paths seen so far: the one winner for `shortestPath`
/// (witness among equals unspecified), or every minimum-length path for
/// `allShortestPaths`.
enum Shortest {
    OnePath(Option<(usize, Value)>),
    OneLength(Option<usize>),
    AllPaths(Option<(usize, Vec<Value>)>),
}

impl Shortest {
    fn for_ask(ask: ShortestAsk) -> Self {
        match ask {
            ShortestAsk::OnePath => Self::OnePath(None),
            ShortestAsk::OneLength => Self::OneLength(None),
            ShortestAsk::AllPaths => Self::AllPaths(None),
        }
    }

    fn offer(&mut self, path: Value, len: usize) {
        match self {
            Self::OnePath(slot) => match slot {
                None => *slot = Some((len, path)),
                Some((best, current)) if len < *best => {
                    *best = len;
                    *current = path;
                }
                Some(_) => {}
            },
            Self::OneLength(slot) => match slot {
                None => *slot = Some(len),
                Some(best) if len < *best => *best = len,
                Some(_) => {}
            },
            Self::AllPaths(slot) => match slot {
                None => *slot = Some((len, vec![path])),
                Some((best, paths)) if len < *best => {
                    *best = len;
                    paths.clear();
                    paths.push(path);
                }
                Some((best, paths)) if len == *best => paths.push(path),
                Some(_) => {}
            },
        }
    }

    fn offer_row(&mut self, name: &str, mut row: Row) {
        if let Some(Value::Path(p)) = row.swap_remove(name) {
            let len = p.rels.len();
            self.offer(Value::Path(p), len);
        }
    }

    fn into_value(self) -> Value {
        match self {
            Self::OnePath(None) | Self::OneLength(None) | Self::AllPaths(None) => Value::Null,
            Self::OnePath(Some((_, path))) => path,
            Self::OneLength(Some(len)) => Value::Int(len as i64),
            Self::AllPaths(Some((_, paths))) => Value::List(paths.into()),
        }
    }
}

pub(crate) fn eval_shortest(
    graph: &ExecGraph<'_>,
    row: &Row,
    params: &BTreeMap<String, Value>,
    path: &PathPattern,
    ask: ShortestAsk,
) -> Result<Value> {
    let (name, path) = named_path(path);
    let mut best = Shortest::for_ask(ask);
    let routed = fold_shortest_route(ExecCtx::new(graph, params), &path, row, &mut |r| {
        best.offer_row(&name, r);
        Ok(())
    })?;
    if !routed {
        fold_pattern_rows(graph, row, &path, params, &mut |r| {
            best.offer_row(&name, r);
            Ok(())
        })?;
    }
    Ok(best.into_value())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortest_transitions_cover_empty_one_and_all() {
        assert_eq!(
            Shortest::for_ask(ShortestAsk::OnePath).into_value(),
            Value::Null
        );
        assert_eq!(
            Shortest::for_ask(ShortestAsk::OneLength).into_value(),
            Value::Null
        );
        assert_eq!(
            Shortest::for_ask(ShortestAsk::AllPaths).into_value(),
            Value::Null
        );

        let mut one = Shortest::for_ask(ShortestAsk::OnePath);
        one.offer(Value::Int(10), 3);
        one.offer(Value::Int(20), 3);
        one.offer(Value::Int(30), 1);
        one.offer(Value::Int(40), 2);
        assert_eq!(one.into_value(), Value::Int(30));

        let mut one_len = Shortest::for_ask(ShortestAsk::OneLength);
        one_len.offer(Value::Int(1), 4);
        one_len.offer(Value::Int(2), 2);
        assert_eq!(one_len.into_value(), Value::Int(2));

        let mut all = Shortest::for_ask(ShortestAsk::AllPaths);
        all.offer(Value::Int(1), 3);
        all.offer(Value::Int(2), 2);
        all.offer(Value::Int(3), 2);
        all.offer(Value::Int(4), 5);
        assert_eq!(
            all.into_value(),
            Value::List(vec![Value::Int(2), Value::Int(3)].into())
        );
    }
}
