mod size;

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, MutexGuard};

use relate_codec_yaml::Syntax;
use relate_model::folder_codec::{CodecError, CodecOntology, FolderFile};
use relate_wire::codec::BoundedLru;
use serde_json::Value;

use crate::mapping::Mapping;
use crate::rows::{claimed_files, CachedFile, FileIndex, Source};

const MAX_MAPPINGS: usize = 8;
pub(crate) const DEFAULT_FILE_CACHE_BYTES: usize = 64 * 1024 * 1024;

pub(crate) struct CompiledMapping {
    pub id: u64,
    pub mapping: Mapping,
}

struct MappingEntry {
    hash: u64,
    ontology: Value,
    compiled: Arc<CompiledMapping>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct FileCacheKey {
    mapping_id: u64,
    path: String,
    hash: u64,
    len: usize,
}

struct CacheState {
    mappings: Vec<MappingEntry>,
    next_mapping_id: u64,
    files: BoundedLru<FileCacheKey, Arc<CachedFile>>,
}

impl CacheState {
    fn new(max_bytes: usize) -> Self {
        Self {
            mappings: Vec::new(),
            next_mapping_id: 1,
            files: BoundedLru::new(max_bytes),
        }
    }

    fn mapping_for(&mut self, ont: &CodecOntology) -> Result<Arc<CompiledMapping>, CodecError> {
        let hash = hash_value(&ont.0);
        if let Some(pos) = self
            .mappings
            .iter()
            .position(|entry| entry.hash == hash && entry.ontology == ont.0)
        {
            if pos > 0 {
                let entry = self.mappings.remove(pos);
                self.mappings.insert(0, entry);
            }
            return Ok(Arc::clone(&self.mappings[0].compiled));
        }
        let mapping = Mapping::compile(Some(ont))?;
        let id = self.next_mapping_id;
        self.next_mapping_id += 1;
        let compiled = Arc::new(CompiledMapping { id, mapping });
        self.mappings.insert(
            0,
            MappingEntry {
                hash,
                ontology: ont.0.clone(),
                compiled: Arc::clone(&compiled),
            },
        );
        while self.mappings.len() > MAX_MAPPINGS {
            if let Some(evicted) = self.mappings.pop() {
                self.files
                    .retain(|key| key.mapping_id != evicted.compiled.id);
            }
        }
        Ok(compiled)
    }

    fn get_file(&mut self, key: &FileCacheKey, bytes: &[u8]) -> Option<Arc<CachedFile>> {
        let cached = self.files.touch(key)?;
        (cached.text.as_bytes() == bytes).then(|| Arc::clone(cached))
    }

    fn insert_file(&mut self, key: FileCacheKey, file: Arc<CachedFile>) {
        let size = size::cached_file(&file);
        self.files.insert(key, file, size);
    }
}

enum SourceText<'a> {
    Bytes(&'a [u8]),
    Text(String),
}

impl SourceText<'_> {
    fn as_bytes(&self) -> &[u8] {
        match self {
            Self::Bytes(b) => b,
            Self::Text(s) => s.as_bytes(),
        }
    }

    fn into_string(self, path: &str) -> Result<String, CodecError> {
        match self {
            Self::Bytes(b) => String::from_utf8(b.to_vec())
                .map_err(|_| CodecError::malformed(format!("{path}: is not UTF-8"))),
            Self::Text(s) => Ok(s),
        }
    }
}

pub(crate) struct CodecCache {
    inner: Mutex<CacheState>,
}

impl CodecCache {
    pub fn new(max_bytes: usize) -> Self {
        Self {
            inner: Mutex::new(CacheState::new(max_bytes)),
        }
    }

    fn state(&self) -> MutexGuard<'_, CacheState> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn compile(
        &self,
        ontology: Option<&CodecOntology>,
    ) -> Result<Arc<CompiledMapping>, CodecError> {
        let ont = ontology.ok_or_else(Mapping::missing_ontology)?;
        self.state().mapping_for(ont)
    }

    fn load(
        &self,
        file_idx: FileIndex,
        path: &str,
        input: SourceText<'_>,
        doc_syntax: Option<Syntax>,
        compiled: &CompiledMapping,
    ) -> Result<Source, CodecError> {
        let bytes = input.as_bytes();
        let key = FileCacheKey {
            mapping_id: compiled.id,
            path: path.to_string(),
            hash: hash_bytes(bytes),
            len: bytes.len(),
        };
        let hit = self.state().get_file(&key, bytes);
        if let Some(cached) = hit {
            return Ok(Source::from_cached(file_idx, cached, doc_syntax));
        }
        let text = input.into_string(path)?;
        let cached = Arc::new(CachedFile::build(path, text, &compiled.mapping)?);
        self.state().insert_file(key, Arc::clone(&cached));
        Ok(Source::from_cached(file_idx, cached, doc_syntax))
    }

    pub fn sources(
        &self,
        files: &[FolderFile],
        compiled: &CompiledMapping,
    ) -> Result<Vec<Source>, CodecError> {
        let claimed = claimed_files(files, &compiled.mapping)?;
        let mut out = Vec::with_capacity(claimed.len());
        for entry in claimed {
            let folder_file = entry.file;
            out.push(self.load(
                entry.index,
                &folder_file.path,
                SourceText::Bytes(&folder_file.bytes),
                entry.doc_syntax,
                compiled,
            )?);
        }
        Ok(out)
    }

    pub fn source_from_text(
        &self,
        file_idx: FileIndex,
        path: &str,
        text: String,
        doc_syntax: Option<Syntax>,
        compiled: &CompiledMapping,
    ) -> Result<Source, CodecError> {
        self.load(file_idx, path, SourceText::Text(text), doc_syntax, compiled)
    }

    #[cfg(test)]
    pub fn stats(&self) -> (usize, usize) {
        let guard = self.state();
        (guard.mappings.len(), guard.files.used_bytes())
    }
}

fn hash_bytes(bytes: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

fn hash_value(value: &Value) -> u64 {
    let mut hasher = DefaultHasher::new();
    feed_value(value, &mut hasher);
    hasher.finish()
}

fn feed_value(value: &Value, hasher: &mut impl Hasher) {
    match value {
        Value::Null => 0u8.hash(hasher),
        Value::Bool(b) => {
            1u8.hash(hasher);
            b.hash(hasher);
        }
        Value::Number(n) => {
            2u8.hash(hasher);
            n.to_string().hash(hasher);
        }
        Value::String(s) => {
            3u8.hash(hasher);
            s.hash(hasher);
        }
        Value::Array(items) => {
            4u8.hash(hasher);
            items.len().hash(hasher);
            for item in items {
                feed_value(item, hasher);
            }
        }
        Value::Object(map) => {
            5u8.hash(hasher);
            map.len().hash(hasher);
            for (k, v) in map {
                k.hash(hasher);
                feed_value(v, hasher);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{file, ontology};
    use serde_json::json;

    fn csv_ontology(label: &str, files: &str) -> CodecOntology {
        ontology(
            json!({
                "item": {
                    "labels": {"identifier": label},
                    "properties": {"id": {"type": "STRING"}, "name": {"type": "STRING"}}
                }
            }),
            json!({}),
            json!({
                "items": {
                    "source": "local",
                    "columns": [{"name": "id"}, {"name": "name"}],
                    "custom": {"relate": {"files": files}}
                }
            }),
            json!([{
                "type": "NODE",
                "node": "item",
                "table": "items",
                "properties": {"id": {"column": "id"}, "name": {"column": "name"}},
                "identifying_properties": ["id"]
            }]),
        )
    }

    #[test]
    fn mapping_cache_reuses_and_evicts_past_limit() {
        let cache = CodecCache::new(DEFAULT_FILE_CACHE_BYTES);
        let first = csv_ontology("Item0", "*.csv");
        let c1 = cache.compile(Some(&first)).unwrap();
        let c2 = cache.compile(Some(&first)).unwrap();
        assert_eq!(c1.id, c2.id);
        assert!(Arc::ptr_eq(&c1, &c2));

        let f = [file("a.csv", "id,name\n1,Ada\n")];
        let loaded = cache.sources(&f, &c1).unwrap();
        assert_eq!(cache.stats(), (1, size::cached_file(&loaded[0].cached)));

        for i in 1..=MAX_MAPPINGS {
            let ont = csv_ontology(&format!("Item{i}"), "*.csv");
            cache.compile(Some(&ont)).unwrap();
        }
        assert_eq!(cache.stats(), (MAX_MAPPINGS, 0));
    }

    #[test]
    fn file_cache_enforces_byte_cap_and_lru_eviction() {
        let ont = csv_ontology("Item", "*.csv");
        let probe = CodecCache::new(DEFAULT_FILE_CACHE_BYTES);
        let compiled = probe.compile(Some(&ont)).unwrap();
        let f1 = [file("a.csv", "id,name\n1,Ada\n")];
        let src1 = probe.sources(&f1, &compiled).unwrap();
        let one_size = size::cached_file(&src1[0].cached);

        let cap = one_size * 2 + 64;
        let cache = CodecCache::new(cap);
        let compiled = cache.compile(Some(&ont)).unwrap();
        let fa = [file("a.csv", "id,name\n1,Ada\n")];
        let fb = [file("b.csv", "id,name\n2,Bob\n")];
        let fc = [file("c.csv", "id,name\n3,Cy!\n")];

        let sa1 = cache.sources(&fa, &compiled).unwrap();
        let sb1 = cache.sources(&fb, &compiled).unwrap();
        assert_eq!(cache.stats(), (1, one_size * 2));
        assert!(cache.stats().1 <= cap);

        let sa2 = cache.sources(&fa, &compiled).unwrap();
        assert!(Arc::ptr_eq(&sa1[0].cached, &sa2[0].cached));

        cache.sources(&fc, &compiled).unwrap();
        assert_eq!(cache.stats(), (1, one_size * 2));
        assert!(cache.stats().1 <= cap);

        let sa3 = cache.sources(&fa, &compiled).unwrap();
        assert!(Arc::ptr_eq(&sa1[0].cached, &sa3[0].cached));
        let sb2 = cache.sources(&fb, &compiled).unwrap();
        assert!(!Arc::ptr_eq(&sb1[0].cached, &sb2[0].cached));

        let tiny = CodecCache::new(one_size / 2);
        let compiled_tiny = tiny.compile(Some(&ont)).unwrap();
        tiny.sources(&fa, &compiled_tiny).unwrap();
        assert_eq!(tiny.stats(), (1, 0));
    }
}
