use super::*;

#[test]
fn registry_names_are_unique_and_round_trip() {
    // The macro single-sources the variant list and the rows, so
    // exhaustiveness is a compile guarantee; these pin the rest: no
    // name spelled twice, every listed row's name parses back to its
    // variant, and every hidden row's name resolves through nothing
    // (ADR-0756: the scope answers exactly like an unknown name).
    let mut seen = std::collections::HashSet::new();
    for feature in PREVIEW_FEATURES.iter().copied() {
        let name = feature.kebab_name();
        assert!(seen.insert(name), "duplicate name {name}");
        let resolved = PreviewFeature::from_kebab_name(name);
        assert_eq!(
            resolved,
            (!feature.is_hidden()).then_some(feature),
            "{name}: hidden state and name resolution disagree"
        );
    }
    assert_eq!(PreviewFeature::from_kebab_name("nope"), None);
}

#[test]
fn gate_sites_never_repeat_within_a_row() {
    for feature in PREVIEW_FEATURES {
        let mut seen = std::collections::HashSet::new();
        for site in feature.gate_sites() {
            assert!(
                seen.insert(*site),
                "{} repeats {site:?}",
                feature.kebab_name()
            );
        }
    }
}

#[test]
fn every_declared_payload_less_site_is_enumerated() {
    // `GateSite::ALL` is the hand-maintained enumeration the audits
    // iterate; a declared payload-less site missing from it would
    // silently escape them. The payload-carrying sites are excluded —
    // their owner is `Parse` or `Detect` and they enumerate through
    // their own payload vocabularies.
    for feature in PREVIEW_FEATURES {
        for site in feature.gate_sites() {
            if matches!(site.owner(), GateOwner::Parse(_) | GateOwner::Detect(_)) {
                continue;
            }
            assert!(
                GateSite::ALL.contains(site),
                "{} declares {site:?}, which GateSite::ALL does not enumerate",
                feature.kebab_name()
            );
        }
    }
}

#[test]
fn parse_empty_and_unset_value_enable_nothing() {
    let empty = PreviewFeatures::parse("");
    assert_eq!(empty.features(), PreviewFeatures::none());
    assert!(empty.warnings().is_empty());
    let blank = PreviewFeatures::parse("   ");
    assert_eq!(blank.features(), PreviewFeatures::none());
    assert!(blank.warnings().is_empty());
    for feature in PREVIEW_FEATURES {
        assert!(!PreviewFeatures::none().enabled(*feature));
    }
}

#[test]
fn parse_comma_lists_and_whitespace() {
    let parsed = PreviewFeatures::parse(" ontology,local-callables , mixed-label-syntax ");
    assert!(parsed.warnings().is_empty());
    assert_eq!(
        parsed.features(),
        PreviewFeatures::none()
            .with_feature(PreviewFeature::Ontology)
            .with_feature(PreviewFeature::LocalCallables)
            .with_feature(PreviewFeature::MixedLabelSyntax)
    );
    assert_eq!(
        PreviewFeatures::parse("ontology, ontology").features(),
        PreviewFeatures::parse("ontology").features(),
    );
}

#[test]
fn parse_unknown_name_warns_and_keeps_valid_features() {
    let parsed = PreviewFeatures::parse("ontology,bogus,bogus");
    assert_eq!(
        parsed.features(),
        PreviewFeatures::none().with_feature(PreviewFeature::Ontology)
    );
    assert_eq!(parsed.warnings().len(), 1);
    assert_eq!(parsed.warnings()[0].name(), "bogus");
    assert_eq!(parsed.warnings()[0].source(), PreviewSource::Env);
    assert_eq!(parsed.warnings()[0].label(), PREVIEW_ENV_VAR);
    let warning = parsed.warnings()[0].to_string();
    assert!(warning.starts_with("warning: "), "{warning}");
    assert!(
        warning.contains("unknown preview feature 'bogus'"),
        "{warning}"
    );
    assert!(warning.contains(PREVIEW_ENV_VAR), "{warning}");
    for feature in PREVIEW_FEATURES {
        let name = feature.kebab_name();
        if feature.is_hidden() {
            assert!(
                !warning.contains(name),
                "{warning} teaches the hidden name {name}"
            );
        } else {
            assert!(warning.contains(name), "{warning} misses {name}");
        }
    }
    let with_empty = PreviewFeatures::parse("ontology,,local-callables");
    assert_eq!(
        with_empty.features(),
        PreviewFeatures::none()
            .with_feature(PreviewFeature::Ontology)
            .with_feature(PreviewFeature::LocalCallables)
    );
    assert_eq!(with_empty.warnings().len(), 1);
    assert_eq!(with_empty.warnings()[0].name(), "");
    assert!(
        with_empty.warnings()[0]
            .to_string()
            .contains("unknown preview feature ''"),
        "{}",
        with_empty.warnings()[0]
    );
}

#[test]
fn hidden_names_resolve_through_no_source() {
    for feature in PreviewFeature::iter_hidden() {
        let name = feature.kebab_name();
        let parsed = PreviewFeatures::parse(name);
        assert_eq!(parsed.features(), PreviewFeatures::none(), "{name}");
        assert_eq!(parsed.warnings().len(), 1, "{name}");
        assert_eq!(parsed.warnings()[0].name(), name);
        assert!(
            parsed.warnings()[0]
                .to_string()
                .contains(&format!("unknown preview feature '{name}'")),
            "{name}: {}",
            parsed.warnings()[0]
        );
        let from_config =
            PreviewFeatures::from_names(PreviewSource::Config, STORE_CONFIG_FILE, [name]);
        assert_eq!(from_config.features(), PreviewFeatures::none(), "{name}");
        assert_eq!(from_config.warnings().len(), 1, "{name}");
        assert!(
            from_config.warnings()[0]
                .to_string()
                .contains("unknown preview feature"),
            "{name}: {}",
            from_config.warnings()[0]
        );
    }
}

#[test]
fn parse_each_listed_name_enables_exactly_that_feature() {
    for feature in PreviewFeature::iter_listed() {
        let parsed = PreviewFeatures::parse(feature.kebab_name());
        assert!(parsed.warnings().is_empty(), "{}", feature.kebab_name());
        let enabled = parsed.features();
        let enabled_names: Vec<&str> = PREVIEW_FEATURES
            .iter()
            .filter(|other| enabled.enabled(**other))
            .map(|other| other.kebab_name())
            .collect();
        assert_eq!(enabled_names, [feature.kebab_name()]);
    }
}

#[test]
fn require_gates_with_the_authored_disabled_error() {
    let features = PreviewFeatures::parse("local-callables").features();
    assert!(features.require(PreviewFeature::LocalCallables).is_ok());
    for feature in PreviewFeature::iter_hidden() {
        let rendered = features.require(feature).unwrap_err().to_string();
        assert_eq!(
            rendered,
            format!("semantic error: {}", preview_feature_disabled_text(feature)),
            "{}",
            feature.kebab_name()
        );
        assert!(!rendered.contains("RELATE_PREVIEW"), "{rendered}");
        assert!(!rendered.contains(feature.kebab_name()), "{rendered}");
    }
    for feature in PreviewFeature::iter_listed() {
        let name = feature.kebab_name();
        let error = preview_feature_disabled(feature);
        assert!(
            error.to_string().ends_with(&format!(
                "preview feature '{name}' is not enabled: set RELATE_PREVIEW={name}"
            )),
            "{}",
            error
        );
    }
}

#[test]
fn the_sources_union_derives_additively_from_its_parts() {
    let sources = PreviewSources {
        env: PreviewFeatures::parse("mixed-label-syntax").features(),
        config: PreviewFeatures::from_names(PreviewSource::Config, STORE_CONFIG_FILE, ["ontology"])
            .features(),
        option: PreviewFeatures::none().with_feature(PreviewFeature::LocalCallables),
    };
    let union = sources.union();
    for feature in PREVIEW_FEATURES {
        assert_eq!(
            union.enabled(*feature),
            sources.env.enabled(*feature)
                || sources.config.enabled(*feature)
                || sources.option.enabled(*feature),
            "{}: the union must be exactly the parts' additive join",
            feature.kebab_name()
        );
    }
    assert!(!union.enabled(PreviewFeature::Float16CoordinateTypes));
    assert_eq!(PreviewSources::default().union(), PreviewFeatures::none());
    assert!(sources.env.enabled(PreviewFeature::MixedLabelSyntax));
    assert!(!sources.env.enabled(PreviewFeature::Ontology));
    assert!(sources.config.enabled(PreviewFeature::Ontology));
}

#[test]
fn the_carriers_report_every_enabling_source_in_order() {
    let stacked = PreviewSources {
        env: PreviewFeatures::parse("ontology").features(),
        option: PreviewFeatures::none().with_feature(PreviewFeature::Ontology),
        ..PreviewSources::default()
    };
    assert_eq!(
        stacked
            .carriers(PreviewFeature::Ontology)
            .collect::<Vec<_>>(),
        [PreviewSource::Env, PreviewSource::Option]
    );
    assert_eq!(
        stacked.carriers(PreviewFeature::PathConstruction).count(),
        0
    );
}

#[test]
fn from_names_resolves_each_name_without_the_comma_grammar() {
    let comma = PreviewFeatures::from_names(
        PreviewSource::Option,
        "src",
        ["ontology,mixed-label-syntax"],
    );
    assert_eq!(comma.features(), PreviewFeatures::none());
    assert_eq!(comma.warnings().len(), 1);
    assert!(
        comma.warnings()[0]
            .to_string()
            .contains("unknown preview feature 'ontology,mixed-label-syntax'"),
        "{}",
        comma.warnings()[0]
    );
    let empty_item = PreviewFeatures::from_names(PreviewSource::Option, "src", [""]);
    assert_eq!(empty_item.features(), PreviewFeatures::none());
    assert_eq!(empty_item.warnings().len(), 1);
    assert!(
        empty_item.warnings()[0]
            .to_string()
            .contains("unknown preview feature ''"),
        "{}",
        empty_item.warnings()[0]
    );
    let none = PreviewFeatures::from_names(PreviewSource::Option, "src", []);
    assert_eq!(none.features(), PreviewFeatures::none());
    assert!(none.warnings().is_empty());
    let mixed = PreviewFeatures::from_names(
        PreviewSource::Option,
        "src",
        ["ontology", "bogus", "mixed-label-syntax"],
    );
    assert!(mixed.features().enabled(PreviewFeature::Ontology));
    assert!(mixed.features().enabled(PreviewFeature::MixedLabelSyntax));
    assert_eq!(mixed.warnings().len(), 1);
    assert_eq!(mixed.warnings()[0].name(), "bogus");
}

#[test]
fn parse_named_all_unions_features_and_deduplicates_warnings() {
    let parsed = PreviewFeatures::parse_named_all(
        "--preview",
        ["", "ontology,bogus", "local-callables,bogus,other"],
    );
    assert!(parsed.features().enabled(PreviewFeature::Ontology));
    assert!(parsed.features().enabled(PreviewFeature::LocalCallables));
    assert_eq!(parsed.warnings().len(), 2);
    assert_eq!(parsed.warnings()[0].name(), "bogus");
    assert_eq!(parsed.warnings()[1].name(), "other");
}

#[test]
fn unknown_preview_warning_escapes_control_and_quote_characters() {
    let parsed = PreviewFeatures::parse("bad'x\\y\x1b[31m\nname");
    assert_eq!(parsed.warnings().len(), 1);
    let warning = parsed.warnings()[0].to_string();
    assert!(!warning.contains('\x1b'), "{warning:?}");
    assert!(!warning.contains('\n'), "{warning:?}");
    assert!(
        warning.contains("'bad\\'x\\\\y\\u{1b}[31m\\nname'"),
        "{warning}"
    );
}
