use relate_ir::{BinaryOp, Clause, Expr, PathPattern, Projection};

use crate::plan_of;

fn first_match_pattern(cypher: &str) -> PathPattern {
    let plan = plan_of(cypher);
    for clause in &plan.parts[0].clauses {
        if let Clause::Match { patterns, .. } = clause {
            return patterns[0].clone();
        }
    }
    panic!("no MATCH clause in {cypher}");
}

fn return_items(cypher: &str) -> Vec<Projection> {
    let plan = plan_of(cypher);
    for clause in &plan.parts[0].clauses {
        if let Clause::Return { items, .. } = clause {
            return items.clone();
        }
    }
    panic!("no RETURN clause in {cypher}");
}

#[test]
fn fixed_length_match_folds_to_constants_and_preserves_column_names() {
    let cypher = "MATCH p = (a)-[:R]->(b)-[:R]->(c) \
                  RETURN length(p), size(relationships(p)), size(nodes(p))";
    let pat = first_match_pattern(cypher);
    assert_eq!(pat.variable, None);
    assert_eq!(pat.length_variable, None);

    let items = return_items(cypher);
    assert_eq!(items.len(), 3);
    assert_eq!(items[0].expr, Expr::Int(2));
    assert_eq!(items[0].output_name(0), "length(p)");
    assert_eq!(items[1].expr, Expr::Int(2));
    assert_eq!(items[1].output_name(1), "size(relationships(p))");
    assert_eq!(items[2].expr, Expr::Int(3));
    assert_eq!(items[2].output_name(2), "size(nodes(p))");
}

#[test]
fn var_length_match_rewrites_to_length_variable_and_preserves_column_names() {
    let cypher = "MATCH p = (a)-[:R*1..5]->(b) \
                  RETURN length(p), size(relationships(p)), size(nodes(p))";
    let pat = first_match_pattern(cypher);
    assert_eq!(pat.variable, None);
    let synth = (*pat.length_variable.expect("length_variable installed")).clone();
    assert_eq!(synth.to_string(), "__plen_p");

    let items = return_items(cypher);
    assert_eq!(items[0].expr, Expr::Variable(synth.clone()));
    assert_eq!(items[0].output_name(0), "length(p)");
    assert_eq!(items[1].expr, Expr::Variable(synth.clone()));
    assert_eq!(items[1].output_name(1), "size(relationships(p))");
    assert_eq!(
        items[2].expr,
        Expr::Binary {
            op: BinaryOp::Add,
            left: Box::new(Expr::Variable(synth)),
            right: Box::new(Expr::Int(1)),
        }
    );
    assert_eq!(items[2].output_name(2), "size(nodes(p))");
}

#[test]
fn optional_match_fixed_and_varlen_use_length_variable_not_constant() {
    for cypher in [
        "MATCH (a) OPTIONAL MATCH p = (a)-[:R]->(b) RETURN a.id, length(p), size(nodes(p))",
        "MATCH (a) OPTIONAL MATCH p = (a)-[:R*1..3]->(b) RETURN a.id, length(p), size(nodes(p))",
    ] {
        let plan = plan_of(cypher);
        let opt_pat = plan.parts[0]
            .clauses
            .iter()
            .find_map(|c| match c {
                Clause::Match {
                    optional: true,
                    patterns,
                    ..
                } => Some(&patterns[0]),
                _ => None,
            })
            .expect("optional match");
        assert_eq!(opt_pat.variable, None, "{cypher}");
        assert!(
            opt_pat.length_variable.is_some(),
            "OPTIONAL MATCH must bind length_variable so null propagates on miss: {cypher}"
        );
    }
}

#[test]
fn elides_unused_and_non_null_path_variables_across_pattern_shapes() {
    for cypher in [
        "MATCH p = (a)-[:R*1..3]->(b) RETURN a.id",
        "MATCH p = (a)-[:R*0..]->() RETURN count(*)",
        "MATCH p = (a)<-[:R*0..]-() RETURN count(*)",
        "MATCH p = (a)-[:R*0..]-() RETURN count(*)",
        "MATCH p = (a) ((x)-[:R]->(y WHERE y.v > 0))+ (b) RETURN count(*)",
        "MATCH p = (a)-[:R]->(b) RETURN p IS NULL",
        "MATCH p = (a)-[:R]->(b) RETURN p IS NOT NULL",
        "MATCH p = (a)-[:R*0..]->(b) RETURN count(p)",
        "MATCH (a) OPTIONAL MATCH p = (a)-[:R*0..]->(b) RETURN a.id",
    ] {
        let plan = plan_of(cypher);
        let pat = plan.parts[0]
            .clauses
            .iter()
            .filter_map(|c| match c {
                Clause::Match { patterns, .. } => patterns.last(),
                _ => None,
            })
            .next_back()
            .expect("match pattern");
        assert_eq!(pat.variable, None, "should clear variable for {cypher}");
        assert_eq!(
            pat.length_variable, None,
            "should not install length_variable for {cypher}"
        );
    }

    let items = return_items("MATCH p = (a)-[:R*0..]->(b) RETURN count(p)");
    assert_eq!(items[0].expr, Expr::CountStar);
    assert_eq!(items[0].output_name(0), "count(p)");
}

#[test]
fn unbounded_varlen_and_qpp_length_only_install_length_variable() {
    for cypher in [
        "MATCH p = (a)-[:R*0..]->(b) RETURN length(p)",
        "MATCH p = (a)<-[:R*1..]-(b) RETURN size(relationships(p)), size(nodes(p))",
        "MATCH p = ((a)-[:R]->(b WHERE b.v > 0))+ RETURN length(p)",
        "MATCH (a) OPTIONAL MATCH p = (a)-[:R*0..]->(b) RETURN count(p), p IS NULL",
    ] {
        let plan = plan_of(cypher);
        let pat = plan.parts[0]
            .clauses
            .iter()
            .filter_map(|c| match c {
                Clause::Match { patterns, .. } => patterns.last(),
                _ => None,
            })
            .next_back()
            .expect("match pattern");
        assert_eq!(pat.variable, None, "should clear variable for {cypher}");
        assert!(
            pat.length_variable.is_some(),
            "should install length_variable for {cypher}"
        );
    }
}

#[test]
fn bails_out_on_wildcard_materialized_uses_distinct_count_and_shortest_path() {
    for cypher in [
        "MATCH p = (a)-[:R]->(b) WITH * RETURN length(p)",
        "MATCH p = (a)-[:R]->(b) RETURN *",
        "MATCH p = (a)-[:R]->(b) RETURN nodes(p)",
        "MATCH p = (a)-[:R]->(b) RETURN relationships(p)",
        "MATCH p = (a)-[:R]->(b) RETURN count(DISTINCT p)",
        "MATCH p = (a)-[:R]->(b) RETURN p, length(p)",
        "MATCH p = (a)-[:R]->(b) RETURN length(p), COLLECT { RETURN a { p } }",
        "MATCH (a), (b), p = shortestPath((a)-[:R*1..5]->(b)) RETURN length(p)",
    ] {
        let plan = plan_of(cypher);
        let pat = plan.parts[0]
            .clauses
            .iter()
            .find_map(|c| match c {
                Clause::Match { patterns, .. } => patterns.iter().find(|p| p.has_path_name()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("expected untouched named path for {cypher}"));
        assert!(
            pat.variable.is_some(),
            "should not clear variable for {cypher}"
        );
        assert_eq!(
            pat.length_variable, None,
            "should not install length_variable for {cypher}"
        );
    }
}

#[test]
fn with_shadowing_and_pre_with_order_by_handled_cleanly() {
    let shadowed = "MATCH p = (a)-[:R]->(b) WITH length(p) AS p ORDER BY p RETURN p";
    let pat = first_match_pattern(shadowed);
    assert_eq!(pat.variable, None);
    assert_eq!(pat.length_variable, None);

    let pre_with = "MATCH p = (a)-[:R*1..3]->(b) WITH a.id AS aid ORDER BY length(p) RETURN aid";
    let pat = first_match_pattern(pre_with);
    assert_eq!(pat.variable, None);
    assert!(pat.length_variable.is_some());
}
