use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use relate_model::folder_codec::{
    CodecGraph, CodecInfo, CodecNode, CodecOntology, CodecRel, CodecSettings, CodecState, Decoded,
    EncodeGraph, Encoded, FolderFile, FolderPatch, GraphDelta, NodeKey,
};
use serde::{Deserialize, Serialize};

use super::wire::{WireFile, WireOntology};
use super::{CodecWireError, CODEC_PROTOCOL};

/// The `initialize` params: the protocol the host speaks, and the
/// codec's settings — absent while empty.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InitializeParams<'a> {
    pub protocol: String,
    #[serde(default, skip_serializing_if = "CodecSettings::is_empty")]
    pub settings: Cow<'a, CodecSettings>,
}

/// The `initialize` result: the protocol the codec speaks and what it
/// declares.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InitializeResult {
    pub protocol: String,
    pub codec: CodecInfo,
}

impl InitializeResult {
    /// The codec's declarations, once its protocol is [`CODEC_PROTOCOL`].
    pub fn into_info(self) -> Result<CodecInfo, CodecWireError> {
        if self.protocol == CODEC_PROTOCOL {
            Ok(self.codec)
        } else {
            Err(CodecWireError::ProtocolMismatch {
                spoke: self.protocol,
            })
        }
    }
}

/// The `select` params: every walked folder path the codec may read, and
/// the store's ontology when the codec asked for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SelectParams<'a> {
    pub paths: Cow<'a, [String]>,
    #[serde(flatten)]
    pub ontology: WireOntology<'a>,
}

impl<'de, 'a> Deserialize<'de> for SelectParams<'a> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields, rename_all = "camelCase")]
        struct Wire {
            paths: Vec<String>,
            #[serde(default)]
            ontology: Option<CodecOntology>,
            #[serde(default)]
            ontology_sha256: Option<String>,
        }
        let wire = Wire::deserialize(deserializer)?;
        let ontology = WireOntology::from_wire(wire.ontology, wire.ontology_sha256)
            .map_err(serde::de::Error::custom)?;
        Ok(Self {
            paths: Cow::Owned(wire.paths),
            ontology,
        })
    }
}

/// The `select` result: the offered paths the codec reads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SelectResult {
    pub paths: Vec<String>,
}

/// The `decode` params: every folder file the codec reads, the store's
/// ontology when the codec asked for it, the codec's state as the store's
/// sidecar last recorded it (absent while empty), and the store's
/// value-encoding marker — how a codec whose files carry the engine's
/// tagged property values reads them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DecodeParams<'a> {
    pub files: Vec<WireFile<'a>>,
    #[serde(flatten)]
    pub ontology: WireOntology<'a>,
    #[serde(default, skip_serializing_if = "CodecState::is_empty")]
    pub state: Cow<'a, CodecState>,
    pub value_encoding: u64,
}

impl<'de, 'a> Deserialize<'de> for DecodeParams<'a> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields, rename_all = "camelCase")]
        struct Wire {
            files: Vec<WireFile<'static>>,
            #[serde(default)]
            ontology: Option<CodecOntology>,
            #[serde(default)]
            ontology_sha256: Option<String>,
            #[serde(default)]
            state: CodecState,
            value_encoding: u64,
        }
        let wire = Wire::deserialize(deserializer)?;
        let ontology = WireOntology::from_wire(wire.ontology, wire.ontology_sha256)
            .map_err(serde::de::Error::custom)?;
        Ok(Self {
            files: wire.files,
            ontology,
            state: Cow::Owned(wire.state),
            value_encoding: wire.value_encoding,
        })
    }
}

/// The `decode` result: the keyed graph — [`CodecGraph`]'s `nodes` and
/// `rels`, the members it answered before state rode the wire — and the
/// codec's state as the load leaves it, absent while empty.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DecodeResult {
    pub nodes: Vec<CodecNode>,
    pub rels: Vec<CodecRel>,
    #[serde(default, skip_serializing_if = "CodecState::is_empty")]
    pub state: CodecState,
}

impl From<Decoded> for DecodeResult {
    fn from(decoded: Decoded) -> Self {
        let Decoded {
            graph: CodecGraph { nodes, rels },
            state,
        } = decoded;
        Self { nodes, rels, state }
    }
}

impl From<DecodeResult> for Decoded {
    fn from(result: DecodeResult) -> Self {
        let DecodeResult { nodes, rels, state } = result;
        Self {
            graph: CodecGraph { nodes, rels },
            state,
        }
    }
}

/// The `encode` params: the files as last loaded, the checkpoint cut, the
/// store's ontology when the codec asked for it, the codec's state as the
/// store's sidecar last recorded it, and the `(label, property)` pairs a
/// vector index covers.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EncodeParams<'a> {
    pub files: Vec<WireFile<'a>>,
    pub graph: Cow<'a, EncodeGraph>,
    #[serde(flatten)]
    pub ontology: WireOntology<'a>,
    #[serde(default, skip_serializing_if = "CodecState::is_empty")]
    pub state: Cow<'a, CodecState>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub vector_properties: Cow<'a, BTreeSet<(String, String)>>,
}

impl<'de, 'a> Deserialize<'de> for EncodeParams<'a> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields, rename_all = "camelCase")]
        struct Wire {
            files: Vec<WireFile<'static>>,
            graph: EncodeGraph,
            #[serde(default)]
            ontology: Option<CodecOntology>,
            #[serde(default)]
            ontology_sha256: Option<String>,
            #[serde(default)]
            state: CodecState,
            #[serde(default)]
            vector_properties: BTreeSet<(String, String)>,
        }
        let wire = Wire::deserialize(deserializer)?;
        let ontology = WireOntology::from_wire(wire.ontology, wire.ontology_sha256)
            .map_err(serde::de::Error::custom)?;
        Ok(Self {
            files: wire.files,
            graph: Cow::Owned(wire.graph),
            ontology,
            state: Cow::Owned(wire.state),
            vector_properties: Cow::Owned(wire.vector_properties),
        })
    }
}

/// The `encode` result: the patch — [`FolderPatch`]'s `writes`, `deletes`
/// and `keys`, the members it answered before state rode the wire — and
/// the codec's state as the checkpoint leaves it, absent while empty.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EncodeResult {
    pub writes: Vec<FolderFile>,
    pub deletes: Vec<String>,
    pub keys: Vec<NodeKey>,
    #[serde(default, skip_serializing_if = "CodecState::is_empty")]
    pub state: CodecState,
}

impl From<Encoded> for EncodeResult {
    fn from(encoded: Encoded) -> Self {
        let Encoded {
            patch:
                FolderPatch {
                    writes,
                    deletes,
                    keys,
                },
            state,
        } = encoded;
        Self {
            writes,
            deletes,
            keys,
            state,
        }
    }
}

impl From<EncodeResult> for Encoded {
    fn from(result: EncodeResult) -> Self {
        let EncodeResult {
            writes,
            deletes,
            keys,
            state,
        } = result;
        Self {
            patch: FolderPatch {
                writes,
                deletes,
                keys,
            },
            state,
        }
    }
}

/// The `check` params: every path asked for so far (none on the first
/// call), the files among them the folder holds, the pending delta, and
/// the store's ontology when the codec asked for it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckParams<'a> {
    pub paths: Cow<'a, [String]>,
    pub files: Vec<WireFile<'a>>,
    pub delta: Cow<'a, GraphDelta>,
    #[serde(flatten)]
    pub ontology: WireOntology<'a>,
}

impl<'de, 'a> Deserialize<'de> for CheckParams<'a> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields, rename_all = "camelCase")]
        struct Wire {
            paths: Vec<String>,
            files: Vec<WireFile<'static>>,
            delta: GraphDelta,
            #[serde(default)]
            ontology: Option<CodecOntology>,
            #[serde(default)]
            ontology_sha256: Option<String>,
        }
        let wire = Wire::deserialize(deserializer)?;
        let ontology = WireOntology::from_wire(wire.ontology, wire.ontology_sha256)
            .map_err(serde::de::Error::custom)?;
        Ok(Self {
            paths: Cow::Owned(wire.paths),
            files: wire.files,
            delta: Cow::Owned(wire.delta),
            ontology,
        })
    }
}

/// The `implicitKeys` params: the codec's state as the store's sidecar
/// records it, absent while empty.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImplicitKeysParams<'a> {
    #[serde(default, skip_serializing_if = "CodecState::is_empty")]
    pub state: Cow<'a, CodecState>,
}

/// The `implicitKeys` result: label → key property.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImplicitKeysResult {
    pub keys: BTreeMap<String, String>,
}

/// The `legacyRelIdentities` params: the decoded relationships the
/// sidecar holds no id for under the host's identity.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LegacyRelIdentitiesParams<'a> {
    pub rels: Cow<'a, [CodecRel]>,
}

/// The `legacyRelIdentities` result: one identity (`null`: none) per
/// relationship, in order.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LegacyRelIdentitiesResult {
    pub identities: Vec<Option<String>>,
}
