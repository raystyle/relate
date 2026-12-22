use super::{RelPattern, RelQuantification};

#[test]
fn rel_quantification_states_and_predicates() {
    let single = RelQuantification::SingleFixed;
    assert_eq!(RelQuantification::default(), single);
    assert_eq!(RelPattern::anonymous().quantification, single);
    assert_eq!(single.bounds(), None);
    assert!(!single.is_var_length());
    assert!(!single.is_postfix());
    assert!(single.is_plain_single());
    assert!(!single.is_unbounded());

    let bounded = RelQuantification::VarLength {
        min: 1,
        max: Some(3),
    };
    assert_eq!(bounded.bounds(), Some((1, Some(3))));
    assert!(bounded.is_var_length());
    assert!(!bounded.is_postfix());
    assert!(!bounded.is_plain_single());
    assert!(!bounded.is_unbounded());

    let open = RelQuantification::VarLength { min: 0, max: None };
    assert_eq!(open.bounds(), Some((0, None)));
    assert!(open.is_var_length());
    assert!(!open.is_postfix());
    assert!(!open.is_plain_single());
    assert!(open.is_unbounded());

    let postfix_bounded = RelQuantification::PostfixVarLength {
        min: 2,
        max: Some(4),
    };
    assert_eq!(postfix_bounded.bounds(), Some((2, Some(4))));
    assert!(postfix_bounded.is_var_length());
    assert!(postfix_bounded.is_postfix());
    assert!(!postfix_bounded.is_plain_single());
    assert!(!postfix_bounded.is_unbounded());

    let postfix_open = RelQuantification::PostfixVarLength { min: 1, max: None };
    assert_eq!(postfix_open.bounds(), Some((1, None)));
    assert!(postfix_open.is_var_length());
    assert!(postfix_open.is_postfix());
    assert!(!postfix_open.is_plain_single());
    assert!(postfix_open.is_unbounded());

    let lifted = RelQuantification::PostfixQuantified;
    assert_eq!(lifted.bounds(), None);
    assert!(!lifted.is_var_length());
    assert!(lifted.is_postfix());
    assert!(!lifted.is_plain_single());
    assert!(!lifted.is_unbounded());
}

#[test]
fn rel_quantification_lift_to_group_transitions() {
    assert_eq!(
        RelQuantification::VarLength {
            min: 1,
            max: Some(2),
        }
        .lift_to_group(),
        Some((1, Some(2), RelQuantification::SingleFixed))
    );
    assert_eq!(
        RelQuantification::VarLength { min: 0, max: None }.lift_to_group(),
        Some((0, None, RelQuantification::SingleFixed))
    );
    assert_eq!(
        RelQuantification::PostfixVarLength {
            min: 2,
            max: Some(5),
        }
        .lift_to_group(),
        Some((2, Some(5), RelQuantification::PostfixQuantified))
    );
    assert_eq!(
        RelQuantification::PostfixVarLength { min: 1, max: None }.lift_to_group(),
        Some((1, None, RelQuantification::PostfixQuantified))
    );
    assert_eq!(RelQuantification::SingleFixed.lift_to_group(), None);
    assert_eq!(RelQuantification::PostfixQuantified.lift_to_group(), None);
    assert_eq!(
        RelQuantification::PostfixVarLength {
            min: 1,
            max: Some(2),
        }
        .lift_to_group()
        .and_then(|(_, _, inner)| inner.lift_to_group()),
        None
    );
}
