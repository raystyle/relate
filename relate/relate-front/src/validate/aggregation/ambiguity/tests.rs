use kla::{Disabled, Explore, Machine};
use relate_error::ErrorKind;

use super::*;
use crate::test_support::assert_witness;
use crate::validate::aggregation::validate_semantics;

const UNIVERSE: [&str; 3] = ["a", "b", "c"];
const UNSEEN_PROBE: &str = "unseen";
const MAX_ALIAS_STEPS: u8 = 2;

fn names_with(mask: u8) -> impl Iterator<Item = &'static str> {
    UNIVERSE
        .iter()
        .enumerate()
        .filter(move |(bit, _)| (mask & (1 << bit)) != 0)
        .map(|(_, &name)| name)
}

fn var_expr(name: &str) -> Expr {
    Expr {
        kind: ExprKind::Variable(SmallName::from_name(name)),
        span: None,
    }
}

fn star_expr() -> Expr {
    Expr {
        kind: ExprKind::Star,
        span: None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ModelPhase {
    Rebuild,
    Aliases(u8),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct GroupingKeysModel {
    keys: GroupingKeys,
    expected: GroupingKeys,
    phase: ModelPhase,
}

impl GroupingKeysModel {
    fn exhausted(&self) -> bool {
        matches!(self.phase, ModelPhase::Aliases(n) if n >= MAX_ALIAS_STEPS)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum GroupingEvent {
    Rebuild { star: bool, var_mask: u8 },
    AddAliases(u8),
}

impl Machine for GroupingKeysModel {
    type Event = GroupingEvent;
    type Output = bool;

    fn step(&mut self, event: Self::Event, out: &mut Vec<Self::Output>) -> Result<(), Disabled> {
        match event {
            GroupingEvent::Rebuild { star, var_mask } => {
                if !matches!(self.phase, ModelPhase::Rebuild) {
                    return Err(Disabled);
                }
                let mut owned: Vec<Expr> = names_with(var_mask).map(var_expr).collect();
                if star {
                    owned.push(star_expr());
                }
                let refs: Vec<&Expr> = owned.iter().collect();
                self.keys = GroupingKeys::new(&refs);
                self.expected = if star {
                    GroupingKeys::Star
                } else {
                    GroupingKeys::Vars(names_with(var_mask).map(SmallName::from_name).collect())
                };
                self.phase = ModelPhase::Aliases(0);
                out.push(matches!(self.keys, GroupingKeys::Star));
            }
            GroupingEvent::AddAliases(alias_mask) => {
                let ModelPhase::Aliases(step) = self.phase else {
                    return Err(Disabled);
                };
                if self.exhausted() {
                    return Err(Disabled);
                }
                let aliases: Vec<SmallName> =
                    names_with(alias_mask).map(SmallName::from_name).collect();
                self.keys = self.keys.with_aliases(aliases.iter().cloned());
                if let GroupingKeys::Vars(expected_vars) = &mut self.expected {
                    expected_vars.extend(aliases);
                }
                self.phase = ModelPhase::Aliases(step + 1);
                out.push(matches!(self.keys, GroupingKeys::Star));
            }
        }
        Ok(())
    }

    fn invariant(&self) -> Result<(), &'static str> {
        if self.keys != self.expected {
            return Err("KeysMatchExpectedModel");
        }
        let probe = SmallName::from_name(UNSEEN_PROBE);
        match &self.keys {
            GroupingKeys::Star => {
                if !self.keys.covers_variable(&probe) {
                    return Err("StarCoversEveryVariable");
                }
            }
            GroupingKeys::Vars(set) => {
                if self.keys.covers_variable(&probe) {
                    return Err("VarsDoesNotCoverUnseen");
                }
                for name in UNIVERSE {
                    let sym = SmallName::from_name(name);
                    if self.keys.covers_variable(&sym) != set.contains(&sym) {
                        return Err("VarsCoverageMatchesSet");
                    }
                }
            }
        }
        Ok(())
    }
}

impl Explore for GroupingKeysModel {
    fn events(&self, out: &mut Vec<Self::Event>) {
        for star in [false, true] {
            for var_mask in [0, 1 << 0, (1 << 0) | (1 << 1)] {
                out.push(GroupingEvent::Rebuild { star, var_mask });
            }
        }
        for alias_mask in [0, 1 << 1, 1 << 2] {
            out.push(GroupingEvent::AddAliases(alias_mask));
        }
    }

    fn quiet(&self) -> Result<(), &'static str> {
        if self.exhausted() {
            Ok(())
        } else {
            Err("GroupingKeysDeadlockedBeforeBound")
        }
    }

    fn transition(
        &self,
        event: &Self::Event,
        _: &Self,
        out: &[Self::Output],
    ) -> Result<(), &'static str> {
        if let GroupingEvent::AddAliases(_) = event {
            let was_star = matches!(self.keys, GroupingKeys::Star);
            let is_star = matches!(out, [true]);
            if was_star != is_star {
                return Err("AddAliasesPreservesStarMode");
            }
        }
        Ok(())
    }
}

#[test]
fn kla_grouping_keys_safety_and_reachability() {
    assert!(!UNIVERSE.contains(&UNSEEN_PROBE));
    let init = GroupingKeysModel {
        keys: GroupingKeys::new(&[]),
        expected: GroupingKeys::Vars(IdentHashSet::default()),
        phase: ModelPhase::Rebuild,
    };
    kla::checker(init.clone())
        .exact()
        .max_states(10_000)
        .check()
        .unwrap();

    assert_witness(&init, "Vars extended with aliases", |s| {
        matches!(&s.keys, GroupingKeys::Vars(v) if v.len() == UNIVERSE.len())
            && matches!(s.phase, ModelPhase::Aliases(n) if n >= 1)
    });
    assert_witness(&init, "Star stays Star after with_aliases", |s| {
        matches!(s.keys, GroupingKeys::Star) && matches!(s.phase, ModelPhase::Aliases(n) if n >= 1)
    });
}

#[test]
fn grouping_keys_star_and_vars_semantics() {
    let a = var_expr("a");
    let star = star_expr();

    let star_keys = GroupingKeys::new(&[&a, &star]);
    assert_eq!(star_keys, GroupingKeys::Star);
    assert_eq!(
        star_keys.with_aliases([SmallName::from_name("b")]),
        GroupingKeys::Star
    );
    assert!(star_keys.covers_variable(&SmallName::from_name("anything")));

    let var_keys = GroupingKeys::new(&[&a]);
    assert!(var_keys.covers_variable(&SmallName::from_name("a")));
    assert!(!var_keys.covers_variable(&SmallName::from_name("b")));

    let extended = var_keys.with_aliases([SmallName::from_name("b")]);
    assert!(extended.covers_variable(&SmallName::from_name("a")));
    assert!(extended.covers_variable(&SmallName::from_name("b")));
    assert!(!extended.covers_variable(&SmallName::from_name("c")));

    validate_semantics("MATCH (a), (b) RETURN *, b + count(*)").unwrap();
    let err = validate_semantics("MATCH (a), (b) RETURN a, b + count(*)").unwrap_err();
    assert_eq!(err.kind(), ErrorKind::AmbiguousAggregationExpression);
}
