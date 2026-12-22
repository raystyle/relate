//! The open's folder codec resolution (ADR-0834 §2): the installed codec a
//! `--snapshot-format` value names, or the one a folder store names —
//! `relate.yaml`'s `folder.codec`, else its sidecar's record — launched
//! before the open by [`apply_codec_format`], the one step the open plan
//! (`load::resolve`) calls. Resolving here rather than in the engine's
//! provider keeps the CLI's exit classes: a codec no installed package
//! declares, or a registry the walk refuses, is a usage error (exit 2).
//! The lookup reads the codec-only registry walk
//! ([`relate_codec_host::registry::CodecRegistry`]), never a path the
//! store could name, so only a package installed on this machine ever
//! runs, and a broken extension of another kind never blocks an open.

use std::path::Path;
use std::sync::Arc;

use relate::folder_codec::{CodecPin, CodecSettings, FolderCodec};
use relate_codec_host::registry::{CodecEntry, CodecRegistry};
use relate_formatter::sanitize_error_text;

use crate::exit_class::ClassedError;

/// Apply a `--snapshot-format` that names no built-in codec to `open`
/// (ADR-0834 §2), one match over the codec `format` (`None`: no
/// `--snapshot-format` at all) and the `--load` source. A codec format
/// names an installed codec extension: the registry lookup first, so a
/// misspelt built-in is the unknown-format refusal; beside `--load` it is
/// refused (exit 2) — a load never creates a folder store — else its child
/// launches under the pin the store declares for that codec. No value
/// adopts the codec the store names — but not under `--load`, whose target
/// the load creates (or is memory), never an existing folder store. A
/// built-in format never reaches here: it sets the snapshot codec alone,
/// so an explicit built-in on a folder store is the engine's codec
/// refusal, never the store's folder codec launched beside it — and the
/// same holds for a built-in other than `folder` that
/// `RELATE_SNAPSHOT_FORMAT` requests.
pub(crate) fn apply_codec_format(
    database: &str,
    load: Option<&str>,
    format: Option<&str>,
    open: &mut relate::OpenOptions,
) -> Result<(), ClassedError> {
    match (format, load) {
        (Some(format), None) => {
            let registry = load_registry()?;
            let entry = requested(&registry, format)?;
            let pin = declared(database)?
                .filter(|(name, _)| name == format)
                .map_or_else(CodecPin::default, |(_, pin)| pin);
            open.folder_codec = Some(launch(entry, &pin)?);
        }
        (Some(format), Some(_)) => {
            requested(&load_registry()?, format)?;
            return Err(ClassedError::usage(format!(
                "--snapshot-format {format} names a codec extension; --load cannot create a \
                 folder store"
            )));
        }
        (None, None) if env_requests_another_builtin() => {}
        (None, None) => {
            if let Some((name, pin, named)) = store_codec(database)? {
                let registry = load_registry()?;
                let entry = registry
                    .codec(&name)
                    .ok_or_else(|| not_installed(database, &name, named))?;
                open.folder_codec = Some(launch(entry, &pin)?);
            }
        }
        (None, Some(_)) => {}
    }
    Ok(())
}

/// Whether `RELATE_SNAPSHOT_FORMAT` requests a built-in snapshot codec
/// other than `folder`: the engine judges that request against the codec
/// the store names, so no codec child launches for an open that cannot
/// use it.
fn env_requests_another_builtin() -> bool {
    std::env::var("RELATE_SNAPSHOT_FORMAT")
        .ok()
        .and_then(|value| value.parse::<relate::SnapshotCodecKind>().ok())
        .is_some_and(|kind| kind != relate::SnapshotCodecKind::Folder)
}

/// Where a store names its folder codec.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Named {
    /// `relate.yaml`'s `folder.codec`.
    Declared,
    /// The folder store's sidecar.
    Recorded,
}

/// The installed codec declaring the requested `format`; an unknown one
/// is the flag's unknown-value refusal, naming the built-in codecs and the
/// installed formats.
fn requested<'a>(
    registry: &'a CodecRegistry,
    format: &str,
) -> Result<&'a CodecEntry, ClassedError> {
    registry.codec(format).ok_or_else(|| {
        let installed: Vec<&str> = registry.formats().collect();
        ClassedError::usage(crate::snapshot_codecs::unknown_installed_format(
            format, &installed,
        ))
    })
}

/// The installed codec the store at `db_path` names and the pin it
/// holds that codec to: its `relate.yaml` `folder.codec` when that names
/// no built-in codec, else the codec its folder sidecar records. `None`
/// for a store naming a built-in codec or none, and for a memory target.
fn store_codec(db_path: &str) -> Result<Option<(String, CodecPin, Named)>, ClassedError> {
    if let Some(declared) = relate_storage::peek_directory_config(db_path)
        .map_err(runtime)?
        .codec()
    {
        return Ok(declared.builtin().is_none().then(|| {
            (
                declared.name().to_string(),
                declared.pin().clone(),
                Named::Declared,
            )
        }));
    }
    Ok(recorded(db_path)?.map(|name| (name, CodecPin::default(), Named::Recorded)))
}

/// The codec name and pin the store at `db_path` declares in its
/// `relate.yaml`; `None` when it declares none.
fn declared(db_path: &str) -> Result<Option<(String, CodecPin)>, ClassedError> {
    Ok(relate_storage::peek_directory_config(db_path)
        .map_err(runtime)?
        .codec()
        .map(|declared| (declared.name().to_string(), declared.pin().clone())))
}

/// The codec the folder store at `db_path` records; `None` for any other
/// store or a memory target.
fn recorded(db_path: &str) -> Result<Option<String>, ClassedError> {
    let Some(path) = relate_storage::local_uri_path(db_path).map_err(runtime)? else {
        return Ok(None);
    };
    relate_storage::recorded_folder_codec(Path::new(path)).map_err(runtime)
}

fn runtime(error: relate::Error) -> ClassedError {
    ClassedError::runtime(error.to_string())
}

/// The refusal for a codec the store names that no installed codec
/// declares (exit 2).
fn not_installed(db_path: &str, name: &str, named: Named) -> ClassedError {
    let name = sanitize_error_text(name);
    let store = match named {
        Named::Declared => format!("names folder codec '{name}' in its relate.yaml"),
        Named::Recorded => format!("is a folder store written by codec '{name}'"),
    };
    ClassedError::usage(format!(
        "the store at {db_path} {store}, and no installed codec extension declares that format \
         (relate extension list prints the installed set)"
    ))
}

/// Launch an installed codec under the store's pin: a refusal is the
/// run's runtime failure.
fn launch(entry: &CodecEntry, pin: &CodecPin) -> Result<Arc<dyn FolderCodec>, ClassedError> {
    relate_codec_host::launch(entry, pin, CodecSettings::default())
        .map_err(|error| ClassedError::runtime(error.to_string()))
}

/// The codec-only registry walk with the CLI's command words reserved; a
/// refused walk is a usage error.
fn load_registry() -> Result<CodecRegistry, ClassedError> {
    CodecRegistry::load(crate::flags::reserved_word).map_err(|e| ClassedError::usage(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exit_class::ExitClass;
    use relate_codec_host::manifest::CodecManifest;
    use relate_codec_host::registry::Entry;

    #[test]
    fn launch_refuses_a_manifest_of_another_protocol_before_the_spawn() {
        let entry = Entry {
            package_dir: "/nonexistent".into(),
            package: "nonexistent".to_string(),
            manifest: CodecManifest {
                name: "names-codec".to_string(),
                version: "0.3.0".to_string(),
                protocol: "relate-codec/2".to_string(),
                format: "names".to_string(),
                executable: "codec.sh".into(),
            },
        };
        let err = launch(&entry, &CodecPin::default()).expect_err("a refusal");
        assert_eq!(err.class, ExitClass::Runtime, "{err}");
        assert_eq!(
            err.to_string(),
            "folder codec 'names': package 'names-codec' 0.3.0 speaks protocol \
             'relate-codec/2', but this host speaks 'relate-codec/1'"
        );
    }

    #[test]
    fn a_plain_directory_and_a_memory_target_name_no_codec() {
        let dir = tempfile::tempdir().unwrap();
        assert!(store_codec(dir.path().to_str().unwrap()).unwrap().is_none());
        assert!(store_codec(":memory:").unwrap().is_none());
    }

    #[test]
    fn a_declared_codec_wins_and_a_declared_builtin_names_none() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_str().unwrap();
        std::fs::write(
            dir.path().join("relate.yaml"),
            "version: 1\nfolder:\n  codec:\n    name: lines\n    version: \"^0.1\"\n",
        )
        .unwrap();
        let (name, pin, named) = store_codec(path).unwrap().expect("a declared codec");
        assert_eq!((name.as_str(), named), ("lines", Named::Declared));
        assert_eq!(pin.version.as_deref(), Some("^0.1"));

        std::fs::write(
            dir.path().join("relate.yaml"),
            "version: 1\nfolder:\n  codec: markdown\n",
        )
        .unwrap();
        assert!(store_codec(path).unwrap().is_none());
    }

    #[test]
    fn a_remote_target_is_an_error_not_a_plain_store() {
        let err = recorded("s3://bucket/store").expect_err("a refusal");
        assert_eq!(err.class, ExitClass::Runtime, "{err}");
        assert!(err.to_string().contains("s3://"), "{err}");
    }

    #[test]
    fn a_named_codec_that_is_not_installed_names_the_store_sanitized() {
        let err = not_installed("./db", "li\nnes", Named::Recorded);
        assert_eq!(err.class, ExitClass::Usage, "{err}");
        assert!(
            err.to_string()
                .starts_with("the store at ./db is a folder store written by codec 'li nes'"),
            "{err}"
        );
        let err = not_installed("./db", "lines", Named::Declared);
        assert!(
            err.to_string()
                .starts_with("the store at ./db names folder codec 'lines' in its relate.yaml"),
            "{err}"
        );
    }
}
