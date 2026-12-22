use std::collections::BTreeMap;

use relate_storage::{MemoryVfs, Vfs};

use super::*;

#[derive(Debug)]
struct Fixed(CodecInfo);

impl FolderCodec for Fixed {
    fn info(&self) -> &CodecInfo {
        &self.0
    }

    fn decode(&self, _: DecodeInput<'_>) -> std::result::Result<Decoded, FolderCodecError> {
        unreachable!("resolution never decodes")
    }

    fn encode(&self, _: EncodeInput<'_>) -> std::result::Result<Encoded, FolderCodecError> {
        unreachable!("resolution never encodes")
    }

    fn check(
        &self,
        _: &[String],
        _: &[FolderFile],
        _: &GraphDelta,
        _: Option<&CodecOntology>,
    ) -> std::result::Result<CheckAnswer, FolderCodecError> {
        unreachable!("resolution never checks")
    }
}

fn codec(name: &str, version: &str) -> Arc<dyn FolderCodec> {
    Arc::new(Fixed(CodecInfo::new(name, version)))
}

/// Answers each name it holds with its codec, whatever the pin.
#[derive(Debug)]
struct Known(BTreeMap<String, Arc<dyn FolderCodec>>);

impl Known {
    fn of(codecs: &[(&str, Arc<dyn FolderCodec>)]) -> Self {
        Self(
            codecs
                .iter()
                .map(|(name, codec)| (name.to_string(), Arc::clone(codec)))
                .collect(),
        )
    }
}

impl CodecProvider for Known {
    fn resolve(
        &self,
        name: &str,
        _: &CodecPin,
        _: &CodecSettings,
    ) -> std::result::Result<Arc<dyn FolderCodec>, CodecResolveError> {
        self.0
            .get(name)
            .cloned()
            .ok_or_else(|| CodecResolveError::Unavailable {
                name: name.to_string(),
            })
    }
}

fn declared(codec: &str) -> DeclaredCodec {
    let vfs = MemoryVfs::new();
    relate_storage::atomic_write(
        &vfs as &dyn Vfs,
        relate_core::STORE_CONFIG_FILE,
        format!("version: 1\nfolder:\n  codec: {codec}\n").as_bytes(),
    )
    .unwrap();
    relate_storage::peek_vfs_config(&vfs)
        .unwrap()
        .codec()
        .cloned()
        .expect("a declared codec")
}

fn unresolved(result: Result<StoreCodec>) -> CodecResolveError {
    match result {
        Err(Error::CodecUnresolved(error)) => error,
        Err(other) => panic!("another error: {other}"),
        Ok(_) => panic!("resolved"),
    }
}

fn resolved_name(result: Result<StoreCodec>) -> String {
    match result {
        Ok(StoreCodec::Resolved(codec)) => codec.info().name.clone(),
        Ok(_) => panic!("not a resolved codec"),
        Err(error) => panic!("{error}"),
    }
}

fn none() -> Result<Option<String>> {
    Ok(None)
}

fn recorded(name: &str) -> impl FnOnce() -> Result<Option<String>> {
    let name = name.to_string();
    move || Ok(Some(name))
}

#[test]
fn a_store_naming_no_codec_resolves_nothing() {
    let provider = Known::of(&[]);
    for provider in [None, Some(&provider as &dyn CodecProvider)] {
        assert!(matches!(
            resolve_with(provider, None, None, None, none),
            Ok(StoreCodec::Unnamed)
        ));
        assert!(matches!(
            resolve_with(provider, None, None, None, recorded("markdown")),
            Ok(StoreCodec::Unnamed)
        ));
    }
}

#[test]
fn the_built_in_markdown_codec_resolves_without_a_provider() {
    let declared = declared("markdown");
    assert!(matches!(
        resolve_with(None, None, None, Some(&declared), recorded("markdown")),
        Ok(StoreCodec::Builtin(SnapshotCodecKind::Markdown))
    ));
}

#[test]
fn a_named_codec_resolves_through_the_provider() {
    let provider = Known::of(&[("lines", codec("lines", "1.4.0"))]);
    let provider = Some(&provider as &dyn CodecProvider);
    let declared_lines = declared("lines");
    assert_eq!(
        resolved_name(resolve_with(
            provider,
            None,
            None,
            Some(&declared_lines),
            none
        )),
        "lines"
    );
    assert_eq!(
        resolved_name(resolve_with(provider, None, None, None, recorded("lines"))),
        "lines"
    );
    let pinned = declared("{name: lines, version: '>=1.2, <2'}");
    assert_eq!(
        resolved_name(resolve_with(provider, None, None, Some(&pinned), none)),
        "lines"
    );
}

#[test]
fn every_refusal_is_typed_and_names_the_codec() {
    let provider = Known::of(&[
        ("lines", codec("lines", "1.4.0")),
        ("liar", codec("names", "1.0.0")),
    ]);
    let provider = Some(&provider as &dyn CodecProvider);
    let lines = declared("lines");
    match unresolved(resolve_with(None, None, None, Some(&lines), none)) {
        CodecResolveError::NoProvider { name, surface } => {
            assert_eq!(name, "lines");
            assert_eq!(surface, SURFACE);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        unresolved(resolve_with(None, None, None, None, recorded("lines"))).name(),
        "lines"
    );
    assert_eq!(
        unresolved(resolve_with(
            provider,
            None,
            None,
            Some(&declared("csv")),
            none
        )),
        CodecResolveError::Unavailable { name: "csv".into() }
    );
    assert_eq!(
        unresolved(resolve_with(
            provider,
            None,
            None,
            Some(&declared("liar")),
            none
        )),
        CodecResolveError::Mismatch {
            name: "liar".into(),
            supplied: "names".into()
        }
    );
    assert_eq!(
        unresolved(resolve_with(
            provider,
            None,
            None,
            Some(&lines),
            recorded("names")
        )),
        CodecResolveError::RecordedMismatch {
            name: "lines".into(),
            recorded: "names".into()
        }
    );
    assert_eq!(
        unresolved(resolve_with(
            provider,
            None,
            None,
            Some(&declared("markdown")),
            recorded("lines")
        )),
        CodecResolveError::RecordedMismatch {
            name: "markdown".into(),
            recorded: "lines".into()
        }
    );
    let pinned = declared("{name: lines, version: ^2}");
    match unresolved(resolve_with(provider, None, None, Some(&pinned), none)) {
        CodecResolveError::PinMismatch { name, detail } => {
            assert_eq!(name, "lines");
            assert!(detail.contains("1.4.0"), "{detail}");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_supplied_codec_wins_but_must_carry_the_declared_name_and_pin() {
    let lines = codec("lines", "1.4.0");
    assert!(matches!(
        resolve_with(None, Some(&lines), None, Some(&declared("lines")), none),
        Ok(StoreCodec::Unnamed)
    ));
    assert!(matches!(
        resolve_with(None, Some(&lines), None, None, recorded("names")),
        Ok(StoreCodec::Unnamed)
    ));
    assert_eq!(
        unresolved(resolve_with(
            None,
            Some(&lines),
            None,
            Some(&declared("names")),
            none
        )),
        CodecResolveError::Mismatch {
            name: "names".into(),
            supplied: "lines".into()
        }
    );
    assert!(matches!(
        unresolved(resolve_with(
            None,
            Some(&lines),
            None,
            Some(&declared("{name: lines, version: ^2}")),
            none
        )),
        CodecResolveError::PinMismatch { .. }
    ));
}

fn requested_mismatch(name: &str, kind: SnapshotCodecKind) -> CodecResolveError {
    CodecResolveError::Mismatch {
        name: name.into(),
        supplied: kind.as_str().into(),
    }
}

#[test]
fn a_requested_codec_other_than_the_declared_one_refuses_naming_both() {
    let provider = Known::of(&[("lines", codec("lines", "1.4.0"))]);
    let provider = Some(&provider as &dyn CodecProvider);
    let never_probed = || -> Result<Option<String>> { panic!("a refusal never probes") };
    for kind in [SnapshotCodecKind::Markdown, SnapshotCodecKind::Json] {
        assert_eq!(
            unresolved(resolve_with(
                provider,
                None,
                Some(kind),
                Some(&declared("lines")),
                never_probed
            )),
            requested_mismatch("lines", kind)
        );
    }
    for kind in [SnapshotCodecKind::Json, SnapshotCodecKind::Folder] {
        assert_eq!(
            unresolved(resolve_with(
                provider,
                None,
                Some(kind),
                Some(&declared("markdown")),
                never_probed
            )),
            requested_mismatch("markdown", kind)
        );
    }
}

#[test]
fn a_request_matching_the_declared_codec_resolves_it() {
    let provider = Known::of(&[("lines", codec("lines", "1.4.0"))]);
    let provider = Some(&provider as &dyn CodecProvider);
    assert_eq!(
        resolved_name(resolve_with(
            provider,
            None,
            Some(SnapshotCodecKind::Folder),
            Some(&declared("lines")),
            none
        )),
        "lines"
    );
    assert!(matches!(
        resolve_with(
            None,
            None,
            Some(SnapshotCodecKind::Markdown),
            Some(&declared("markdown")),
            none
        ),
        Ok(StoreCodec::Builtin(SnapshotCodecKind::Markdown))
    ));
    assert_eq!(
        unresolved(resolve_with(
            provider,
            None,
            Some(SnapshotCodecKind::Folder),
            Some(&declared("lines")),
            recorded("names")
        )),
        CodecResolveError::RecordedMismatch {
            name: "lines".into(),
            recorded: "names".into()
        }
    );
}

#[test]
fn a_request_on_an_undeclared_store_never_probes_the_sidecar() {
    assert!(matches!(
        resolve_with(None, None, Some(SnapshotCodecKind::Json), None, || {
            panic!("a requested codec never probes the sidecar")
        }),
        Ok(StoreCodec::Unnamed)
    ));
}

#[test]
fn a_supplied_codec_is_admitted_only_by_a_name_its_sidecar_can_record() {
    for name in ["lines", "lines-1.2", "markdown"] {
        check_name(&CodecInfo::new(name, "1.0.0")).unwrap();
    }
    for name in [
        "bad name", "", "json", "parquet", "folder", "Markdown", " lines",
    ] {
        match check_name(&CodecInfo::new(name, "1.0.0")) {
            Err(Error::CodecUnresolved(CodecResolveError::InvalidName { name: refused })) => {
                assert_eq!(refused, name)
            }
            other => panic!("{name:?}: {other:?}"),
        }
    }
}
