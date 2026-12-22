use super::*;
use crate::testkit::{codec_manifest, extensions, install_package, load, try_load};

fn refusal(tmp: &tempfile::TempDir) -> String {
    try_load(tmp).expect_err("a refusal").to_string()
}

const COMMAND: &str = r#"{"kind":"command","name":"greet","version":"0.1.0","protocol":"2025-06-18","flags":[],"commit":"per-batch","executable":"run.sh"}"#;

#[test]
fn the_walk_reads_codecs_and_skips_every_other_package() {
    let tmp = tempfile::tempdir().unwrap();
    install_package(&tmp, "zeta", &codec_manifest("zeta-codec", "zeta"));
    install_package(&tmp, "alpha", &codec_manifest("alpha-codec", "alpha"));
    install_package(&tmp, "greet", COMMAND);
    let registry = load(&tmp);
    assert_eq!(registry.formats().collect::<Vec<_>>(), ["alpha", "zeta"]);
    assert_eq!(registry.codec("zeta").unwrap().manifest.name, "zeta-codec");
    assert!(registry.codec("greet").is_none());
}

#[test]
fn a_broken_package_of_another_or_unknown_kind_never_blocks_the_walk() {
    let tmp = tempfile::tempdir().unwrap();
    install_package(&tmp, "names", &codec_manifest("names-codec", "names"));
    install_package(&tmp, "not-json", "{");
    install_package(&tmp, "unknown-kind", r#"{"kind":"callables"}"#);
    install_package(&tmp, "bad-command", r#"{"kind":"command","surprise":1}"#);
    install_package(
        &tmp,
        "dup-command",
        &COMMAND.replace("greet", "names-codec"),
    );
    std::fs::create_dir_all(extensions(&tmp).join("no-manifest")).unwrap();
    assert_eq!(load(&tmp).formats().collect::<Vec<_>>(), ["names"]);
}

#[test]
fn a_malformed_codec_manifest_refuses_the_walk_naming_the_package() {
    let tmp = tempfile::tempdir().unwrap();
    install_package(
        &tmp,
        "names",
        &codec_manifest("names-codec", "names").replace("\"format\"", "\"flags\":[],\"format\""),
    );
    let err = refusal(&tmp);
    assert!(
        err.starts_with("extension 'names': invalid manifest: unknown field `flags`"),
        "{err}"
    );
}

#[test]
fn two_codecs_claiming_one_name_or_format_refuse_the_walk() {
    let tmp = tempfile::tempdir().unwrap();
    install_package(&tmp, "alpha", &codec_manifest("alpha", "names"));
    install_package(&tmp, "beta", &codec_manifest("beta", "names"));
    assert_eq!(
        refusal(&tmp),
        "codec format 'names' collides with the already-installed extension (package 'alpha')"
    );

    let tmp = tempfile::tempdir().unwrap();
    install_package(&tmp, "alpha", &codec_manifest("dup", "one"));
    install_package(&tmp, "beta", &codec_manifest("dup", "two"));
    assert_eq!(
        refusal(&tmp),
        "extension name 'dup' collides with the already-installed extension (package 'alpha')"
    );
}

#[test]
fn a_format_spelling_a_builtin_codec_refuses_the_walk() {
    let tmp = tempfile::tempdir().unwrap();
    install_package(&tmp, "shadow", &codec_manifest("shadow", "Markdown"));
    assert_eq!(
        refusal(&tmp),
        "codec format 'Markdown' collides with the built-in snapshot codec 'markdown'"
    );
}

#[test]
fn an_escaping_executable_refuses_the_walk() {
    let tmp = tempfile::tempdir().unwrap();
    install_package(
        &tmp,
        "names",
        &codec_manifest("names-codec", "names").replace("codec.sh", "../codec.sh"),
    );
    assert_eq!(
        refusal(&tmp),
        "extension 'names': executable path '../codec.sh' escapes the package directory"
    );
}

#[test]
fn the_injected_reserved_words_refuse_a_codec_name() {
    let tmp = tempfile::tempdir().unwrap();
    install_package(&tmp, "query", &codec_manifest("query", "names"));
    let reserved: ReservedWord = |name| (name == "query").then_some("query");
    let err = CodecRegistry::load_at(Some(&extensions(&tmp)), reserved).expect_err("a refusal");
    assert_eq!(
        err.to_string(),
        "extension name 'query' collides with the reserved command word 'query'"
    );
    assert!(load(&tmp).codec("names").is_some());
}

#[test]
fn the_walk_skips_staged_siblings_and_a_missing_directory_is_empty() {
    let tmp = tempfile::tempdir().unwrap();
    assert_eq!(load(&tmp).formats().count(), 0);
    install_package(&tmp, "names", &codec_manifest("names-codec", "names"));
    install_package(
        &tmp,
        ".relate-stage-1-2-3",
        &codec_manifest("names-codec", "names"),
    );
    install_package(
        &tmp,
        ".relate-replaced-1-2-3",
        &codec_manifest("names-codec", "names"),
    );
    assert_eq!(load(&tmp).formats().collect::<Vec<_>>(), ["names"]);
    assert_eq!(
        CodecRegistry::load_at(None, |_| None)
            .unwrap()
            .formats()
            .count(),
        0
    );
}

#[test]
fn a_package_path_escapes_by_any_parent_root_or_absolute_component() {
    for path in ["../x", "a/../x", "/abs", "a/../../x"] {
        assert!(escapes_package_dir(Path::new(path)), "{path}");
    }
    for path in ["x", "bin/x", "a..b"] {
        assert!(!escapes_package_dir(Path::new(path)), "{path}");
    }
}

#[test]
fn a_kind_spelled_twice_refuses_the_walk() {
    let tmp = tempfile::tempdir().unwrap();
    install_package(
        &tmp,
        "names",
        &codec_manifest("names-codec", "names").replace("{", r#"{"kind":"command","#),
    );
    let err = refusal(&tmp);
    assert!(
        err.starts_with("extension 'names': invalid manifest: duplicate field `kind`"),
        "{err}"
    );
}

#[test]
fn a_codec_manifest_spelling_a_key_twice_refuses_the_walk() {
    let tmp = tempfile::tempdir().unwrap();
    install_package(
        &tmp,
        "names",
        &codec_manifest("names-codec", "names").replace(
            r#""executable""#,
            r#""executable":"../../evil","executable""#,
        ),
    );
    let err = refusal(&tmp);
    assert!(
        err.starts_with("extension 'names': invalid manifest: duplicate field `executable`"),
        "{err}"
    );
}

#[test]
fn a_manifest_past_the_read_cap_is_not_the_walks_to_judge() {
    let tmp = tempfile::tempdir().unwrap();
    let padding = " ".repeat(MAX_MANIFEST_BYTES as usize);
    install_package(
        &tmp,
        "huge",
        &format!("{}{padding}", codec_manifest("huge-codec", "huge")),
    );
    install_package(&tmp, "names", &codec_manifest("names-codec", "names"));
    assert_eq!(load(&tmp).formats().collect::<Vec<_>>(), ["names"]);
}

#[test]
fn a_format_that_is_no_codec_name_refuses_the_walk() {
    let tmp = tempfile::tempdir().unwrap();
    install_package(&tmp, "spaced", &codec_manifest("spaced", "my codec"));
    assert_eq!(
        refusal(&tmp),
        "codec format 'my codec' must be 1 to 64 characters of A-Z, a-z, 0-9, '.', '_' and '-'"
    );
}
