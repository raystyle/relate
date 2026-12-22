//! Projection lowering tests for [`super::lower_projections`]: unaliased
//! output columns keep the parser's authored `source_text` while expression
//! lowering resolves canonical IR function names, and `*` lowers through
//! `lower_expr` uniformly.

use super::super::test_support::last_return_items;
use relate_ir as mdb;

#[test]
fn lowered_projections_keep_authored_source_text_and_canonical_ir_function_names() {
    let items = last_return_items(
        "UNWIND [1, 2, 3] AS v \
         RETURN Count([1]), percentile_cont(3.0, 0.5), stdev_samp(v), Vector([1, 2], 2, INTEGER8)",
    );
    let expected = [
        ("Count([1])", "count"),
        ("percentile_cont(3.0, 0.5)", "percentileCont"),
        ("stdev_samp(v)", "stDev"),
        ("Vector([1, 2], 2, INTEGER8)", "vector"),
    ];
    assert_eq!(items.len(), expected.len());
    for (idx, (item, (authored, ir_name))) in items.iter().zip(expected).enumerate() {
        assert_eq!(item.output_name(idx), authored);
        assert!(
            matches!(&item.expr, mdb::Expr::Function { name, .. } if name == ir_name),
            "expected canonical IR function `{ir_name}` for `{authored}`, got {:?}",
            item.expr
        );
    }
}

#[test]
fn lowered_star_projection_lowers_to_star_expr() {
    let items = last_return_items("WITH 1 AS x RETURN *, Count([x])");
    assert_eq!(items.len(), 2);
    assert!(matches!(items[0].expr, mdb::Expr::Star));
    assert_eq!(items[0].source_text, None);
    assert_eq!(items[1].output_name(1), "Count([x])");
    assert!(matches!(
        &items[1].expr,
        mdb::Expr::Function { name, .. } if name == "count"
    ));
}
