use std::borrow::Cow;
use std::io::{self, Write};

use relate_model::folder_codec::{CodecOntology, FolderFile};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// A content-addressed reference to a file previously sent inline on this session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CachedFileRef {
    pub path: String,
    #[serde(deserialize_with = "deserialize_sha256")]
    pub sha256: String,
}

/// One file entry on `relate-codec/1`: inline bytes or a content-addressed session ref.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum WireFile<'a> {
    Inline(Cow<'a, FolderFile>),
    Cached(CachedFileRef),
}

impl<'a> WireFile<'a> {
    /// Construct an inline wire file borrowing `file`.
    pub fn inline(file: &'a FolderFile) -> Self {
        Self::Inline(Cow::Borrowed(file))
    }

    /// Construct a content-addressed reference to a cached file.
    pub fn cached(path: impl Into<String>, sha256: impl Into<String>) -> Result<Self, String> {
        let sha256 = sha256.into();
        let sha256 = normalize_sha256(&sha256, "sha256")?;
        Ok(Self::Cached(CachedFileRef {
            path: path.into(),
            sha256,
        }))
    }
}

/// One ontology entry on `relate-codec/1`: absent, inline, or a content-addressed session ref.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum WireOntology<'a> {
    #[default]
    None,
    Inline(Cow<'a, CodecOntology>),
    Cached(String),
}

impl<'a> WireOntology<'a> {
    /// Construct an inline wire ontology borrowing `ontology`.
    pub fn inline(ontology: &'a CodecOntology) -> Self {
        Self::Inline(Cow::Borrowed(ontology))
    }

    /// Construct a content-addressed reference to a cached ontology.
    pub fn cached(sha256: impl Into<String>) -> Result<Self, String> {
        let sha256 = sha256.into();
        Ok(Self::Cached(normalize_sha256(&sha256, "ontologySha256")?))
    }

    /// Construct an absent or inline wire ontology from an optional reference.
    pub fn from_option(ontology: Option<&'a CodecOntology>) -> Self {
        match ontology {
            Some(ontology) => Self::inline(ontology),
            None => Self::None,
        }
    }

    pub(crate) fn from_wire(
        ontology: Option<CodecOntology>,
        ontology_sha256: Option<String>,
    ) -> Result<WireOntology<'static>, String> {
        match (ontology, ontology_sha256) {
            (None, None) => Ok(WireOntology::None),
            (Some(ontology), None) => Ok(WireOntology::Inline(Cow::Owned(ontology))),
            (None, Some(sha256)) => Ok(WireOntology::Cached(normalize_sha256(
                &sha256,
                "ontologySha256",
            )?)),
            (Some(_), Some(_)) => {
                Err("cannot carry both 'ontology' and 'ontologySha256'".to_string())
            }
        }
    }
}

impl Serialize for WireOntology<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;

        match self {
            Self::None => serializer.serialize_map(Some(0))?.end(),
            Self::Inline(ontology) => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry("ontology", ontology.as_ref())?;
                map.end()
            }
            Self::Cached(sha256) => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry("ontologySha256", sha256)?;
                map.end()
            }
        }
    }
}

fn deserialize_sha256<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = String::deserialize(deserializer)?;
    normalize_sha256(&raw, "sha256").map_err(serde::de::Error::custom)
}

pub(crate) fn normalize_sha256(digest: &str, field: &str) -> Result<String, String> {
    if !is_sha256_hex(digest) {
        return Err(format!("{field} must be 64 hexadecimal digits"));
    }
    Ok(digest.to_ascii_lowercase())
}

/// Lowercase hex SHA-256 of raw file bytes.
pub fn bytes_sha256(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex_digest(hasher)
}

/// Lowercase hex SHA-256 and canonical byte length of `ontology`.
pub fn ontology_digest(ontology: &CodecOntology) -> (String, usize) {
    let mut writer = HashWriter {
        hasher: Sha256::new(),
        len: 0,
    };
    hash_canonical_json(&ontology.0, &mut writer)
        .expect("serde_json::Value serializes into Sha256");
    let len = writer.len;
    (hex_digest(writer.hasher), len)
}

/// Lowercase hex SHA-256 of `ontology`'s canonical compact JSON encoding.
pub fn ontology_sha256(ontology: &CodecOntology) -> String {
    ontology_digest(ontology).0
}

pub(crate) fn is_sha256_hex(digest: &str) -> bool {
    digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
}

struct HashWriter {
    hasher: Sha256,
    len: usize,
}

impl Write for HashWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.hasher.update(buf);
        self.len = self.len.saturating_add(buf.len());
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn hash_canonical_json(value: &Value, out: &mut HashWriter) -> Result<(), serde_json::Error> {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<(&str, &Value)> =
                map.iter().map(|(k, v)| (k.as_str(), v)).collect();
            entries.sort_unstable_by_key(|(a, _)| *a);
            out.write_all(b"{").expect("infallible hasher write");
            for (index, (key, val)) in entries.into_iter().enumerate() {
                if index > 0 {
                    out.write_all(b",").expect("infallible hasher write");
                }
                serde_json::to_writer(&mut *out, key)?;
                out.write_all(b":").expect("infallible hasher write");
                hash_canonical_json(val, out)?;
            }
            out.write_all(b"}").expect("infallible hasher write");
        }
        Value::Array(items) => {
            out.write_all(b"[").expect("infallible hasher write");
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.write_all(b",").expect("infallible hasher write");
                }
                hash_canonical_json(item, out)?;
            }
            out.write_all(b"]").expect("infallible hasher write");
        }
        scalar => serde_json::to_writer(&mut *out, scalar)?,
    }
    Ok(())
}

fn hex_digest(hasher: Sha256) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}
