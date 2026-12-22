//! Open a folder of foreign files as a live writable store through an
//! in-process folder codec (ADR-0834): the files decode into the graph,
//! and a checkpoint writes the codec's patch back. A write the codec
//! cannot express is refused at commit (ADR-0837): the codec checks only
//! the nodes written since the last checkpoint. A store that names its
//! codec in `relate.yaml` then opens with no codec argument, through the
//! process's codec provider.
//! Run: cargo run -p relate --example folder_codec

use std::collections::BTreeMap;
use std::sync::Arc;

use relate::folder_codec::{
    set_codec_provider, CheckAnswer, CodecError, CodecGraph, CodecInfo, CodecNode, CodecOntology,
    CodecPin, CodecProvider, CodecResolveError, CodecSettings, CodecState, CypherValue,
    DecodeInput, Decoded, EncodeInput, EncodeNode, Encoded, FolderCodec, FolderCodecError,
    FolderFile, FolderPatch, GraphDelta, NodeKey,
};
use relate::{Database, Error, OpenOptions, Result, Value};

/// One `<key> <name>` line per node in `*.names` files. It declares the
/// `names` extension, so the default `select` reads every `*.names`
/// file, and it refuses at commit (the default refusal point).
#[derive(Debug)]
struct Names {
    info: CodecInfo,
}

impl Names {
    fn new() -> Self {
        Self {
            info: CodecInfo {
                file_extensions: vec!["names".to_string()],
                ..CodecInfo::new("names", "0.1.0")
            },
        }
    }
}

impl FolderCodec for Names {
    fn info(&self) -> &CodecInfo {
        &self.info
    }

    fn decode(&self, input: DecodeInput<'_>) -> std::result::Result<Decoded, FolderCodecError> {
        let files = input.files;
        let mut graph = CodecGraph::default();
        for file in files {
            let text = std::str::from_utf8(&file.bytes)
                .map_err(|e| CodecError::malformed(format!("{}: {e}", file.path)))?;
            for line in text.lines() {
                let (key, name) = line
                    .split_once(' ')
                    .ok_or_else(|| CodecError::malformed(format!("{}: '{line}'", file.path)))?;
                graph.nodes.push(CodecNode {
                    key: key.to_string(),
                    labels: vec!["Person".to_string()],
                    props: [("name".to_string(), CypherValue::Str(name.to_string()))]
                        .into_iter()
                        .collect(),
                });
            }
        }
        Ok(Decoded {
            graph,
            state: CodecState::default(),
        })
    }

    fn encode(&self, input: EncodeInput<'_>) -> std::result::Result<Encoded, FolderCodecError> {
        let (files, graph) = (input.files, input.graph);
        // Every keyed node stays in the file that holds its line; a new
        // node joins `people.names`. A file left with no node is deleted.
        let mut home = BTreeMap::new();
        for file in files {
            let text = std::str::from_utf8(&file.bytes)
                .map_err(|e| CodecError::malformed(format!("{}: {e}", file.path)))?;
            for line in text.lines() {
                let key = line.split_once(' ').map_or(line, |(key, _)| key);
                home.insert(key.to_string(), file.path.clone());
            }
        }
        let mut rendered: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut keys = Vec::new();
        for node in &graph.nodes {
            let key = node.key.clone().unwrap_or_else(|| {
                let key = format!("p{}", node.id);
                keys.push(NodeKey {
                    id: node.id,
                    key: key.clone(),
                });
                key
            });
            let name = name_of(node)?;
            let path = home.get(&key).map_or("people.names", String::as_str);
            rendered
                .entry(path.to_string())
                .or_default()
                .push(format!("{key} {name}\n"));
        }
        let deletes = files
            .iter()
            .filter(|file| !rendered.contains_key(&file.path))
            .map(|file| file.path.clone())
            .collect();
        let writes = rendered
            .into_iter()
            .map(|(path, mut lines)| {
                lines.sort();
                FolderFile {
                    path,
                    bytes: lines.concat().into_bytes(),
                }
            })
            .collect();
        Ok(Encoded {
            patch: FolderPatch {
                writes,
                deletes,
                keys,
            },
            state: CodecState::default(),
        })
    }

    fn check(
        &self,
        _: &[String],
        _: &[FolderFile],
        delta: &GraphDelta,
        _: Option<&CodecOntology>,
    ) -> std::result::Result<CheckAnswer, FolderCodecError> {
        for node in &delta.nodes {
            name_of(node)?;
        }
        Ok(CheckAnswer::Admit)
    }
}

/// The host's provider: it resolves the one codec this host has.
#[derive(Debug)]
struct Installed;

impl CodecProvider for Installed {
    fn resolve(
        &self,
        name: &str,
        _pin: &CodecPin,
        _settings: &CodecSettings,
    ) -> std::result::Result<Arc<dyn FolderCodec>, CodecResolveError> {
        match name {
            "names" => Ok(Arc::new(Names::new())),
            _ => Err(CodecResolveError::Unavailable {
                name: name.to_string(),
            }),
        }
    }
}

fn name_of(node: &EncodeNode) -> std::result::Result<&str, FolderCodecError> {
    match node.props.get("name") {
        Some(CypherValue::Str(name)) => Ok(name),
        _ => Err(CodecError::unsupported("a person needs a string name").into()),
    }
}

fn main() -> Result<()> {
    let tmp = tempfile::tempdir().map_err(|e| Error::io(e.to_string()))?;
    let dir = tmp.path();
    let write = |name: &str, text: &str| {
        std::fs::write(dir.join(name), text).map_err(|e| Error::io(e.to_string()))
    };
    write("people.names", "a Ada\ng Grace\n")?;
    write("more.names", "l Lin\n")?;
    let uri = dir.to_str().expect("a UTF-8 temp path");
    let opts = || OpenOptions {
        folder_codec: Some(Arc::new(Names::new())),
        ..OpenOptions::default()
    };

    {
        let db = Database::open_with(uri, opts())?;
        let mut conn = db.connect()?;
        let count = conn.query("MATCH (p:Person) RETURN count(p) AS n")?;
        assert_eq!(count.rows, vec![vec![Value::Int(3)]]);
        conn.query("MATCH (p:Person {name: 'Grace'}) SET p.name = 'Hopper'")?;
        conn.query("MATCH (p:Person {name: 'Lin'}) DELETE p")?;
        conn.query("CREATE (:Person {name: 'Mary'})")?;
        let refused = conn.query("CREATE (:Person {name: 7})").unwrap_err();
        assert!(matches!(refused, Error::CodecRefused { .. }), "{refused}");
        db.checkpoint()?;
    }
    let text =
        std::fs::read_to_string(dir.join("people.names")).map_err(|e| Error::io(e.to_string()))?;
    assert!(text.starts_with("a Ada\ng Hopper\np"), "{text}");
    assert!(
        !dir.join("more.names").exists(),
        "a file left empty is deleted"
    );

    let reopened = Database::open_with(uri, opts())?;
    let names = reopened
        .connect()?
        .query("MATCH (p:Person) RETURN p.name AS name ORDER BY name")?;
    println!("{:?}", names.rows);
    drop(reopened);

    write(
        "relate.yaml",
        "version: 1\nfolder:\n  codec: {name: names, version: ^0.1}\n",
    )?;
    let unresolved = Database::open(uri).err().expect("no provider yet");
    assert!(
        matches!(
            unresolved,
            Error::CodecUnresolved(CodecResolveError::NoProvider { .. })
        ),
        "{unresolved}"
    );
    set_codec_provider(Arc::new(Installed)).expect("the first provider");
    let declared = Database::open(uri)?;
    let count = declared
        .connect()?
        .query("MATCH (p:Person) RETURN count(p) AS n")?;
    assert_eq!(count.rows, vec![vec![Value::Int(3)]]);
    Ok(())
}
