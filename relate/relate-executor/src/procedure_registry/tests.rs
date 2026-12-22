use super::*;

#[test]
fn procedure_deprecation_lookup_reads_the_registry() {
    assert_eq!(
        builtin_procedure_deprecation("db.index.vector.queryNodes"),
        Some(DeprecatedBy::clause("SEARCH"))
    );
    assert_eq!(builtin_procedure_deprecation("db.labels"), None);
    assert_eq!(builtin_procedure_deprecation("no.such.procedure"), None);
}

#[test]
fn every_listed_procedure_has_a_signature() {
    let listed = BUILTIN_PROCEDURE_SIGNATURES
        .iter()
        .filter(|s| s.listed)
        .count();
    assert!(listed >= 27, "expected the full listed set, got {listed}");
}

#[test]
fn vector_query_argument_is_list_of_float() {
    for name in [
        "db.index.vector.queryNodes",
        "db.index.vector.queryRelationships",
    ] {
        let sig = builtin_procedure_signature(name).unwrap();
        assert!(sig.is_executable());
        assert_eq!(sig.args[2].name, "query");
        assert_eq!(sig.args[2].type_str, "LIST<FLOAT>");
    }
}

const COMPAT_MARKER: &str = "Compatibility (ADR-0699)";

#[test]
fn compat_rows_match_the_front_callables_table() {
    for entry in relate_front::compat_callables::COMPAT_CALLABLES {
        if entry.kind == relate_parser::LocalCallableKind::Function {
            assert!(
                builtin_procedure_signature(entry.name).is_none(),
                "compat callable {} is Function-kind but has a procedure signature row",
                entry.name
            );
            continue;
        }
        let signature = builtin_procedure_signature(entry.name)
            .unwrap_or_else(|| panic!("compat callable {} has no signature row", entry.name));
        assert!(
            matches!(signature.dispatch, ProcDispatch::CompatRewritten),
            "{}",
            entry.name
        );
        assert!(signature.listed, "{}", entry.name);
        assert!(signature.row_producer().is_none(), "{}", entry.name);
        let expected: Vec<(&str, &str, Option<&str>)> = entry
            .params
            .iter()
            .map(|param| (param.name, param.ty, param.default))
            .collect();
        let declared: Vec<(&str, &str, Option<&str>)> = signature
            .args
            .iter()
            .map(|arg| (arg.name, arg.type_str, arg.default))
            .collect();
        assert_eq!(declared, expected, "{}", entry.name);
        let returns: Vec<&str> = signature.return_columns().collect();
        assert_eq!(returns, entry.returns, "{}", entry.name);
        assert_eq!(signature.description, entry.description, "{}", entry.name);
    }
    for signature in BUILTIN_PROCEDURE_SIGNATURES {
        if matches!(signature.dispatch, ProcDispatch::CompatRewritten)
            || signature.description.contains(COMPAT_MARKER)
        {
            assert!(
                relate_front::compat_callables::is_compat_callable(signature.name),
                "{} is marked compat but is not a compat-callables table entry",
                signature.name
            );
        }
    }
}

#[test]
fn lookup_is_case_sensitive() {
    assert!(builtin_procedure_signature("db.labels").is_some());
    assert!(builtin_procedure_signature("DB.LABELS").is_none());
    assert!(builtin_procedure_signature("Db.Labels").is_none());
    assert!(builtin_procedure_signature("no.such.procedure").is_none());
}

#[test]
fn required_args_stop_at_first_defaulted_parameter() {
    let await_indexes = builtin_procedure_signature("db.awaitIndexes").unwrap();
    assert_eq!(await_indexes.args.len(), 1);
    assert_eq!(await_indexes.required_args(), 0);
    let labels = builtin_procedure_signature("db.labels").unwrap();
    assert_eq!(labels.required_args(), 0);
    let create_label = builtin_procedure_signature("db.createLabel").unwrap();
    assert_eq!(create_label.required_args(), 1);
}

#[test]
fn is_ontology_procedure_matches_exactly_the_four() {
    for name in [
        "db.ontology.set",
        "db.ontology.get",
        "db.ontology.drop",
        "db.ontology.apply",
    ] {
        assert!(is_ontology_procedure(name), "{name}");
    }
    for name in [
        "db.labels",
        "db.ontology",
        "DB.ONTOLOGY.SET",
        "db.ontology.getx",
    ] {
        assert!(!is_ontology_procedure(name), "{name}");
    }
}

#[test]
fn ontology_write_and_store_op_predicates_split_the_four() {
    assert!(is_ontology_write_procedure("db.ontology.set"));
    assert!(is_ontology_write_procedure("db.ontology.drop"));
    assert!(is_ontology_write_procedure("db.ontology.apply"));
    assert!(!is_ontology_write_procedure("db.ontology.get"));
    assert!(!is_ontology_write_procedure("db.labels"));

    assert!(is_ontology_store_op("db.ontology.set"));
    assert!(is_ontology_store_op("db.ontology.drop"));
    assert!(!is_ontology_store_op("db.ontology.apply"));
    assert!(!is_ontology_store_op("db.ontology.get"));
    assert!(!is_ontology_store_op("db.createLabel"));
}

#[test]
fn ontology_procedures_follow_the_revised_contract() {
    let set = builtin_procedure_signature("db.ontology.set").unwrap();
    assert!(set.is_executable() && set.listed && set.writes_store() && set.is_store_level());
    assert_eq!(set.mode, ProcMode::Schema);
    assert_eq!(
        set.args
            .iter()
            .map(|a| (a.name, a.type_str))
            .collect::<Vec<_>>(),
        [("ontology", "STRING")]
    );
    assert!(set.returns.is_empty());

    let get = builtin_procedure_signature("db.ontology.get").unwrap();
    assert!(get.is_executable() && get.listed && !get.writes_store() && !get.is_store_level());
    assert_eq!(get.mode, ProcMode::Read);
    assert_eq!(get.args.len(), 1);
    assert_eq!(get.args[0].name, "format");
    assert_eq!(get.args[0].default, Some("\"yaml\""));
    assert_eq!(get.required_args(), 0);
    assert_eq!(
        get.returns
            .iter()
            .map(|r| (r.name, r.type_str))
            .collect::<Vec<_>>(),
        [("ontology", "STRING")]
    );

    let drop = builtin_procedure_signature("db.ontology.drop").unwrap();
    assert!(drop.is_executable() && drop.listed && drop.writes_store() && drop.is_store_level());
    assert_eq!(drop.mode, ProcMode::Schema);
    assert!(drop.args.is_empty() && drop.returns.is_empty());

    let apply = builtin_procedure_signature("db.ontology.apply").unwrap();
    assert!(
        apply.is_executable() && apply.listed && apply.writes_store() && !apply.is_store_level()
    );
    assert_eq!(apply.mode, ProcMode::Schema);
    assert!(apply.args.is_empty());
    assert_eq!(
        apply
            .returns
            .iter()
            .map(|r| (r.name, r.type_str))
            .collect::<Vec<_>>(),
        [
            ("ontology", "STRING"),
            ("constraintsCreated", "INTEGER"),
            ("constraintsDropped", "INTEGER"),
            ("skipped", "LIST<MAP<STRING, ANY>>"),
        ]
    );
}

#[test]
fn writes_flag_marks_exactly_the_graph_or_catalog_mutating_builtins() {
    let writes: Vec<&str> = BUILTIN_PROCEDURE_SIGNATURES
        .iter()
        .filter(|s| s.writes_store())
        .map(|s| s.name)
        .collect();
    assert_eq!(
        writes,
        [
            "apoc.create.addLabels",
            "apoc.merge.relationship",
            "db.create.setNodeVectorProperty",
            "db.create.setRelationshipVectorProperty",
            "db.createLabel",
            "db.ontology.apply",
            "db.ontology.drop",
            "db.ontology.set"
        ]
    );
}

#[test]
fn listed_rows_carry_catalog_metadata_and_the_removed_procedures_are_absent() {
    for signature in BUILTIN_PROCEDURE_SIGNATURES
        .iter()
        .filter(|signature| signature.listed)
    {
        assert!(
            !signature.description.is_empty(),
            "{} is listed without a description",
            signature.name
        );
        assert!(
            !signature.mode.as_str().is_empty(),
            "{} is listed without a mode",
            signature.name
        );
    }
    for removed in ["db.indexes", "db.constraints"] {
        assert!(
            builtin_procedure_signature(removed).is_none(),
            "{removed} must leave the registry"
        );
    }
}

#[test]
fn added_procedures_are_registered_with_the_policys_mode() {
    let adds = [
        "db.clearQueryCaches",
        "db.createProperty",
        "db.createRelationshipType",
        "db.listLocks",
        "db.prepareForReplanning",
    ];
    for name in adds {
        let signature =
            builtin_procedure_signature(name).unwrap_or_else(|| panic!("{name} missing"));
        assert!(signature.listed, "{name} must be listed");
        assert!(!signature.is_executable(), "{name} is catalog-only");
        assert!(!signature.description.is_empty(), "{name}");
    }
    let retrieve = builtin_procedure_signature("db.stats.retrieve").expect("registered");
    assert!(retrieve.listed && retrieve.is_executable());
    assert_eq!(retrieve.mode, ProcMode::Read);
    assert_eq!(
        retrieve
            .returns
            .iter()
            .map(|ret| (ret.name, ret.type_str))
            .collect::<Vec<_>>(),
        [("section", "STRING"), ("data", "MAP")]
    );
}

#[test]
fn adr0143_procedures_keep_their_pinned_columns_and_corpus_listing() {
    let show_current_user =
        builtin_procedure_signature("dbms.showCurrentUser").expect("registered");
    assert!(show_current_user.is_executable());
    assert!(show_current_user.listed);
    assert!(show_current_user.args.is_empty());
    assert_eq!(
        show_current_user
            .returns
            .iter()
            .map(|r| (r.name, r.type_str))
            .collect::<Vec<_>>(),
        [
            ("username", "STRING"),
            ("roles", "LIST<STRING>"),
            ("flags", "LIST<STRING>")
        ]
    );

    let client_config = builtin_procedure_signature("dbms.clientConfig").expect("registered");
    let list_config = builtin_procedure_signature("dbms.listConfig").expect("registered");
    assert!(client_config.is_executable() && !client_config.listed);
    assert!(list_config.is_executable() && list_config.listed);
    assert!(client_config.args.is_empty() && list_config.args.is_empty());
    assert!(std::ptr::eq(client_config.returns, list_config.returns));
    assert_eq!(
        client_config
            .returns
            .iter()
            .map(|r| (r.name, r.type_str))
            .collect::<Vec<_>>(),
        [
            ("name", "STRING"),
            ("description", "STRING"),
            ("value", "STRING"),
            ("dynamic", "BOOLEAN"),
            ("defaultValue", "STRING"),
            ("startupValue", "STRING"),
            ("explicitlySet", "BOOLEAN"),
            ("validValues", "STRING")
        ]
    );

    let license = builtin_procedure_signature("dbms.licenseAgreementDetails").expect("registered");
    assert!(license.is_executable());
    assert!(!license.listed);
    assert!(license.args.is_empty());
    assert_eq!(
        license
            .returns
            .iter()
            .map(|r| (r.name, r.type_str))
            .collect::<Vec<_>>(),
        [
            ("status", "STRING"),
            ("daysLeftOnTrial", "INTEGER"),
            ("totalTrialDays", "INTEGER")
        ]
    );
}

#[test]
fn proc_enums_encode_mode_dispatch_and_write_effect() {
    assert_eq!(ProcMode::Read.as_str(), "READ");
    assert_eq!(ProcMode::Write.as_str(), "WRITE");
    assert_eq!(ProcMode::Schema.as_str(), "SCHEMA");
    assert_eq!(ProcMode::Dbms.as_str(), "DBMS");

    assert!(!ProcWriteEffect::None.writes_any());
    assert!(!ProcWriteEffect::None.writes_store());
    assert!(!ProcWriteEffect::None.is_store_level());
    assert!(ProcWriteEffect::Files.writes_any());
    assert!(!ProcWriteEffect::Files.writes_store());
    assert!(ProcWriteEffect::Graph.writes_store());
    assert!(!ProcWriteEffect::Graph.is_store_level());
    assert!(ProcWriteEffect::StoreLevel.writes_store());
    assert!(ProcWriteEffect::StoreLevel.is_store_level());

    let cp = builtin_procedure_signature(CHECKPOINT_PROCEDURE).unwrap();
    assert_eq!(cp.write_effect, ProcWriteEffect::Files);
    assert!(cp.is_executable());
    assert!(cp.row_producer().is_some());
}
