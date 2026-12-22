//! The installed codecs as the process's folder codec provider: a store
//! names its codec, and the provider resolves the name to the codec
//! package installed on this machine — never to anything the store
//! carries.

use std::path::PathBuf;
use std::sync::Arc;

use relate::folder_codec::{
    set_codec_provider, CodecPin, CodecProvider, CodecResolveError, CodecSettings, FolderCodec,
};

use crate::bridge::{CodecBridge, ConnectError, CODEC_DEADLINE};
use crate::manifest::PackagePayload;
use crate::registry::{CodecEntry, CodecRegistry, ReservedWord};

/// Start the installed codec `entry` for a store that names it under
/// `pin`: its manifest must speak this host's protocol and meet the pinned
/// version before its child spawns, and its executable must have the
/// pinned SHA-256 at every spawn.
pub fn launch(
    entry: &CodecEntry,
    pin: &CodecPin,
    settings: CodecSettings,
) -> Result<Arc<dyn FolderCodec>, CodecResolveError> {
    let name = &entry.manifest.format;
    let failed = |message: String| CodecResolveError::Failed {
        name: name.clone(),
        message,
    };
    entry
        .manifest
        .check_protocol()
        .map_err(|mismatch| failed(mismatch.to_string()))?;
    pin.check_version(name, &entry.manifest.version)?;
    let bridge = CodecBridge::connect(entry, pin.sha256.as_deref(), settings, CODEC_DEADLINE)
        .map_err(|error| match error {
            ConnectError::Digest(detail) => CodecResolveError::PinMismatch {
                name: name.clone(),
                detail,
            },
            ConnectError::Failed(message) => failed(message),
        })?;
    Ok(Arc::new(bridge))
}

/// The codecs installed under the extensions directory the provider
/// resolved once, when it was built, walked afresh at every resolve — so
/// a codec installed after the provider was registered resolves too,
/// while a later change to the process's environment moves nothing.
#[derive(Debug)]
pub struct InstalledCodecs {
    reserved: ReservedWord,
    extensions_dir: Option<PathBuf>,
}

impl InstalledCodecs {
    /// The codecs under the process's config dir, resolved now.
    pub fn new(reserved: ReservedWord) -> Self {
        Self::at(crate::registry::extensions_dir(), reserved)
    }

    /// The codecs under `extensions_dir`; `None` installs none.
    pub(crate) fn at(extensions_dir: Option<PathBuf>, reserved: ReservedWord) -> Self {
        Self {
            reserved,
            extensions_dir,
        }
    }
}

impl CodecProvider for InstalledCodecs {
    fn resolve(
        &self,
        name: &str,
        pin: &CodecPin,
        settings: &CodecSettings,
    ) -> Result<Arc<dyn FolderCodec>, CodecResolveError> {
        let registry = CodecRegistry::load_at(self.extensions_dir.as_deref(), self.reserved)
            .map_err(|error| CodecResolveError::Failed {
                name: name.to_string(),
                message: error.to_string(),
            })?;
        let entry = registry
            .codec(name)
            .ok_or_else(|| CodecResolveError::Unavailable {
                name: name.to_string(),
            })?;
        launch(entry, pin, settings.clone())
    }
}

/// Install [`InstalledCodecs`] as the process's folder codec provider,
/// its config dir resolved now, once. The provider is set once per
/// process: a later call, or a provider a host installed first, keeps the
/// installed one.
pub fn register(reserved: ReservedWord) {
    let _already_installed = set_codec_provider(Arc::new(InstalledCodecs::new(reserved)));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::{
        codec_child_as, codec_manifest, codec_with_script, extensions, install_package, sh_fixture,
    };

    fn resolve_error(pin: CodecPin) -> CodecResolveError {
        let (_tmp, entry) = codec_with_script(&codec_child_as("names-codec", "0.3.0", "exit 0"));
        launch(&entry, &pin, CodecSettings::default()).expect_err("a refusal")
    }

    #[test]
    fn launch_starts_the_installed_codec_named_by_its_format() {
        let (_tmp, entry) = codec_with_script(&codec_child_as("names-codec", "0.3.0", "exit 0"));
        let pin = CodecPin::parse(Some("^0.3"), None).unwrap();
        let codec = launch(&entry, &pin, CodecSettings::default()).unwrap();
        assert_eq!(
            (codec.info().name.as_str(), codec.info().version.as_str()),
            ("names", "0.3.0")
        );
    }

    #[test]
    fn a_version_pin_the_package_misses_refuses_before_the_spawn() {
        let error = resolve_error(CodecPin::parse(Some(">=1"), None).unwrap());
        assert_eq!(
            error,
            CodecResolveError::PinMismatch {
                name: "names".to_string(),
                detail: "version 0.3.0 does not meet >=1".to_string(),
            }
        );
    }

    #[test]
    fn a_digest_pin_the_executable_misses_is_a_pin_mismatch() {
        let error = resolve_error(CodecPin::parse(None, Some(&"a".repeat(64))).unwrap());
        assert!(
            matches!(&error, CodecResolveError::PinMismatch { name, detail }
                if name == "names" && detail.contains("not the pinned")),
            "{error:?}"
        );
    }

    #[test]
    fn the_provider_walks_the_extensions_directory_it_was_built_with() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = install_package(&tmp, "names-codec", &codec_manifest("names-codec", "names"));
        sh_fixture(
            &dir,
            "codec.sh",
            &codec_child_as("names-codec", "0.3.0", "exit 0"),
        );
        let provider = InstalledCodecs::at(Some(extensions(&tmp)), |_| None);
        let codec = provider
            .resolve("names", &CodecPin::default(), &CodecSettings::default())
            .unwrap();
        assert_eq!(codec.info().name, "names");
        assert_eq!(
            InstalledCodecs::at(None, |_| None)
                .resolve("names", &CodecPin::default(), &CodecSettings::default())
                .unwrap_err(),
            CodecResolveError::Unavailable {
                name: "names".to_string()
            }
        );
    }

    #[test]
    fn a_codec_that_fails_to_start_is_a_failure_naming_it() {
        let (_tmp, entry) = codec_with_script("exit 3");
        let error =
            launch(&entry, &CodecPin::default(), CodecSettings::default()).expect_err("a refusal");
        assert!(
            matches!(&error, CodecResolveError::Failed { name, .. } if name == "names"),
            "{error:?}"
        );
    }
}
