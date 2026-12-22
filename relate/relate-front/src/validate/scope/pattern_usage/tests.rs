use kla::{Disabled, Explore, Machine};

use super::super::validate_variable_types;
use super::*;
use crate::test_support::assert_witness;

const MAX_USAGES: usize = 2;

fn parse_and_validate(query: &str) -> Result<(), ErrorKind> {
    let stmt = relate_parser::parse(query).expect("test query must parse");
    validate_variable_types(&stmt).map_err(|e| e.kind())
}

#[test]
fn test_variable_type_conflicts() {
    for (name, query) in [
        (
            "rel_var_used_as_node_same_pattern",
            "MATCH ()-[r]-() MATCH (r) RETURN r",
        ),
        (
            "rel_var_used_as_node_in_same_match",
            "MATCH ()-[r]-(r) RETURN r",
        ),
        (
            "path_var_used_as_node",
            "MATCH r = ()-[]-() MATCH (r) RETURN r",
        ),
        (
            "path_var_used_as_node_same_pattern",
            "MATCH r = ()-[]-(), (r) RETURN r",
        ),
        ("scalar_used_as_node", "WITH true AS n MATCH (n) RETURN n"),
    ] {
        assert_eq!(
            parse_and_validate(query),
            Err(ErrorKind::VariableTypeConflict),
            "{name}"
        );
    }
}

#[test]
fn test_node_then_path_same_pattern_is_already_bound() {
    assert_eq!(
        parse_and_validate("MATCH p = (p)-[]-() RETURN p"),
        Err(ErrorKind::VariableAlreadyBound)
    );
}

#[test]
fn test_valid_node_reuse() {
    assert_eq!(
        parse_and_validate("MATCH (n) MATCH (n)-[]-() RETURN n"),
        Ok(())
    );
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ConflictOutcome {
    Ok,
    AlreadyBound,
    TypeConflict,
}

fn outcome_from_error_kind(kind: ErrorKind) -> ConflictOutcome {
    match kind {
        ErrorKind::VariableAlreadyBound => ConflictOutcome::AlreadyBound,
        ErrorKind::VariableTypeConflict => ConflictOutcome::TypeConflict,
        other => panic!("unexpected error kind: {other:?}"),
    }
}

fn conflict_outcome_for_reuse(new_type: VarType) -> ConflictOutcome {
    outcome_from_error_kind(reuse_error_kind(new_type))
}

struct KindSpec {
    var_type: Option<VarType>,
    decided: Option<DecidedKind>,
    arg_kind: Option<StaticArgKind>,
    allows_scalar_rebind: bool,
}

fn expected_kind_spec(kind: UsageKind) -> KindSpec {
    match kind {
        UsageKind::Path => KindSpec {
            var_type: Some(VarType::Path),
            decided: Some(DecidedKind::Path),
            arg_kind: Some(StaticArgKind::Path),
            allows_scalar_rebind: false,
        },
        UsageKind::Node(ElementContext::TopLevel) => KindSpec {
            var_type: Some(VarType::Node),
            decided: Some(DecidedKind::Node),
            arg_kind: Some(StaticArgKind::Node),
            allows_scalar_rebind: false,
        },
        UsageKind::Node(ElementContext::QppInner) => KindSpec {
            var_type: Some(VarType::Node),
            decided: Some(DecidedKind::Node),
            arg_kind: None,
            allows_scalar_rebind: false,
        },
        UsageKind::Relationship(RelUsage::Single) => KindSpec {
            var_type: Some(VarType::Relationship),
            decided: Some(DecidedKind::SingleRelationship),
            arg_kind: Some(StaticArgKind::Relationship),
            allows_scalar_rebind: false,
        },
        UsageKind::Relationship(RelUsage::VarLen) => KindSpec {
            var_type: Some(VarType::Relationship),
            decided: Some(DecidedKind::VarLenRelationship),
            arg_kind: Some(StaticArgKind::List(Some(Box::new(
                StaticArgKind::Relationship,
            )))),
            allows_scalar_rebind: true,
        },
        UsageKind::Relationship(RelUsage::QppInner) => KindSpec {
            var_type: Some(VarType::Relationship),
            decided: Some(DecidedKind::SingleRelationship),
            arg_kind: None,
            allows_scalar_rebind: false,
        },
        UsageKind::SubpathGroup => KindSpec {
            var_type: None,
            decided: None,
            arg_kind: None,
            allows_scalar_rebind: false,
        },
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct PatternUsageModel {
    prior: Option<VarType>,
    usages: Vec<UsageKind>,
    outcome: ConflictOutcome,
}

impl PatternUsageModel {
    fn exhausted(&self) -> bool {
        self.usages.len() >= MAX_USAGES
    }

    fn run_check(&self) -> Result<(), EngineError> {
        let var = SmallName::from_name("v");
        let mut entries = IdentHashMap::default();
        if let Some(vt) = self.prior {
            entries.insert(
                var.clone(),
                NameInfo {
                    kind: Some(vt),
                    ..Default::default()
                },
            );
        }
        let usages: Vec<PatternUsage> = self
            .usages
            .iter()
            .map(|&kind| PatternUsage {
                span: None,
                name: var.clone(),
                kind,
            })
            .collect();
        let decided = decided_usages(usages);
        check_usage_conflicts(&decided, &entries)
    }
}

impl Machine for PatternUsageModel {
    type Event = UsageKind;
    type Output = ConflictOutcome;

    fn step(&mut self, event: Self::Event, out: &mut Vec<Self::Output>) -> Result<(), Disabled> {
        if self.exhausted() {
            return Err(Disabled);
        }
        self.usages.push(event);
        self.outcome = match self.run_check() {
            Ok(()) => ConflictOutcome::Ok,
            Err(err) => outcome_from_error_kind(err.kind()),
        };
        out.push(self.outcome);
        Ok(())
    }

    fn invariant(&self) -> Result<(), &'static str> {
        for &kind in &self.usages {
            let spec = expected_kind_spec(kind);
            if kind.var_type() != spec.var_type {
                return Err("VarTypeMatchesSpec");
            }
            if kind.decided() != spec.decided {
                return Err("DecidedKindMatchesSpec");
            }
            if kind.arg_kind() != spec.arg_kind {
                return Err("ArgKindMatchesSpec");
            }
            if kind
                .decided()
                .is_some_and(DecidedKind::allows_scalar_rebind)
                != spec.allows_scalar_rebind
            {
                return Err("ScalarRebindMatchesSpec");
            }
        }

        let decided: Vec<DecidedKind> = self.usages.iter().filter_map(|k| k.decided()).collect();
        let mut expected = ConflictOutcome::Ok;
        for (i, &dk) in decided.iter().enumerate() {
            let new_vt = dk.var_type();
            let prior_clashes = self
                .prior
                .filter(|&existing| !(existing == VarType::Scalar && dk.allows_scalar_rebind()))
                .into_iter()
                .chain(decided[..i].iter().map(|prev| prev.var_type()))
                .any(|prev_vt| prev_vt != new_vt);
            if prior_clashes {
                expected = conflict_outcome_for_reuse(new_vt);
                break;
            }
        }
        if self.outcome != expected {
            return Err("ConflictOutcomeMatchesSpec");
        }
        Ok(())
    }
}

impl Explore for PatternUsageModel {
    fn events(&self, out: &mut Vec<Self::Event>) {
        out.extend_from_slice(UsageKind::all());
    }

    fn quiet(&self) -> Result<(), &'static str> {
        if self.exhausted() {
            Ok(())
        } else {
            Err("PatternUsageDeadlockedBeforeBound")
        }
    }
}

#[test]
fn kla_pattern_usage_safety_and_reachability() {
    for prior in [
        None,
        Some(VarType::Node),
        Some(VarType::Relationship),
        Some(VarType::Path),
        Some(VarType::Scalar),
    ] {
        let init = PatternUsageModel {
            prior,
            usages: Vec::new(),
            outcome: ConflictOutcome::Ok,
        };
        kla::checker(init.clone())
            .exact()
            .max_states(10_000)
            .check()
            .unwrap();

        for &kind in UsageKind::all() {
            let label = format!("usage {kind:?} from {prior:?}");
            assert_witness(&init, &label, |s| s.usages.contains(&kind));
        }

        assert_witness(
            &init,
            "SubpathGroup never conflicts with prior binding",
            |s| s.usages == [UsageKind::SubpathGroup] && s.outcome == ConflictOutcome::Ok,
        );
    }

    let scalar_init = PatternUsageModel {
        prior: Some(VarType::Scalar),
        usages: Vec::new(),
        outcome: ConflictOutcome::Ok,
    };
    assert_witness(
        &scalar_init,
        "Scalar -> VarLen relationship rebind Ok",
        |s| {
            s.usages == [UsageKind::Relationship(RelUsage::VarLen)]
                && s.outcome == ConflictOutcome::Ok
        },
    );
    assert_witness(
        &scalar_init,
        "Scalar -> Single relationship rejects with TypeConflict",
        |s| {
            s.usages == [UsageKind::Relationship(RelUsage::Single)]
                && s.outcome == ConflictOutcome::TypeConflict
        },
    );
    assert_witness(
        &scalar_init,
        "Scalar -> VarLen then Single still rejects with TypeConflict",
        |s| {
            s.usages
                == [
                    UsageKind::Relationship(RelUsage::VarLen),
                    UsageKind::Relationship(RelUsage::Single),
                ]
                && s.outcome == ConflictOutcome::TypeConflict
        },
    );

    let unbound_init = PatternUsageModel {
        prior: None,
        usages: Vec::new(),
        outcome: ConflictOutcome::Ok,
    };
    assert_witness(
        &unbound_init,
        "Node then Path same-pattern rejects with AlreadyBound",
        |s| {
            s.usages == [UsageKind::Node(ElementContext::TopLevel), UsageKind::Path]
                && s.outcome == ConflictOutcome::AlreadyBound
        },
    );
    assert_witness(
        &unbound_init,
        "Path then Node same-pattern rejects with TypeConflict",
        |s| {
            s.usages == [UsageKind::Path, UsageKind::Node(ElementContext::TopLevel)]
                && s.outcome == ConflictOutcome::TypeConflict
        },
    );
}

#[test]
fn pattern_usage_kind_folds_and_nested_qpp_rejection() {
    assert_eq!(
        parse_and_validate("WITH [1] AS r MATCH ()-[r*1..2]->() RETURN r"),
        Ok(())
    );
    assert_eq!(
        parse_and_validate("WITH [1] AS r MATCH ()-[r]->() RETURN r"),
        Err(ErrorKind::VariableTypeConflict)
    );
    assert_eq!(
        parse_and_validate("WITH [1] AS r MATCH ()-[r*1..2]->(), ()-[r]->() RETURN r"),
        Err(ErrorKind::VariableTypeConflict)
    );

    let stmt = relate_parser::parse("MATCH p = (a)-[r*1..2]->(b) RETURN p").unwrap();
    let clause = &stmt.clauses[0];

    let mut infos = IdentHashMap::default();
    super::bind_clause_var_infos(clause, &mut infos).unwrap();
    assert_eq!(infos[&SmallName::from_name("p")].kind, Some(VarType::Path));
    assert_eq!(infos[&SmallName::from_name("a")].kind, Some(VarType::Node));
    assert_eq!(
        infos[&SmallName::from_name("r")].kind,
        Some(VarType::Relationship)
    );

    let mut kinds = IdentHashMap::default();
    super::bind_clause_arg_kinds(clause, &mut kinds).unwrap();
    assert_eq!(
        kinds.get(&SmallName::from_name("p")),
        Some(&StaticArgKind::Path)
    );
    assert_eq!(
        kinds.get(&SmallName::from_name("a")),
        Some(&StaticArgKind::Node)
    );
    assert_eq!(
        kinds.get(&SmallName::from_name("r")),
        Some(&StaticArgKind::List(Some(Box::new(
            StaticArgKind::Relationship
        ))))
    );

    let qpp_stmt = relate_parser::parse("MATCH (g = (x)-[q]->(y))+ RETURN g").unwrap();
    let qpp_clause = &qpp_stmt.clauses[0];

    let mut qpp_infos = IdentHashMap::default();
    super::bind_clause_var_infos(qpp_clause, &mut qpp_infos).unwrap();
    assert_eq!(
        qpp_infos[&SmallName::from_name("x")].kind,
        Some(VarType::Node)
    );
    assert_eq!(
        qpp_infos[&SmallName::from_name("q")].kind,
        Some(VarType::Relationship)
    );
    assert_eq!(qpp_infos[&SmallName::from_name("g")].kind, None);

    let mut qpp_kinds = IdentHashMap::default();
    super::bind_clause_arg_kinds(qpp_clause, &mut qpp_kinds).unwrap();
    assert_eq!(qpp_kinds.get(&SmallName::from_name("x")), None);
    assert_eq!(qpp_kinds.get(&SmallName::from_name("q")), None);
    assert_eq!(qpp_kinds.get(&SmallName::from_name("g")), None);

    let nested = super::nested_quantified_path_statement();
    let err = validate_variable_types(&nested).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::SyntaxError);
    assert!(err.to_string().contains("NestedQuantification"));
}
