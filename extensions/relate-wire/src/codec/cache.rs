use std::borrow::Borrow;
use std::collections::{BTreeMap, HashMap};
use std::hash::Hash;

use relate_model::folder_codec::{CodecOntology, FolderFile};

use super::wire::{bytes_sha256, ontology_digest, WireFile, WireOntology};

/// Default byte budget for a codec child's per-session file and ontology cache.
pub const DEFAULT_SESSION_CACHE_BYTES: usize = 64 * 1024 * 1024;

/// Content-addressed key for one cached file or ontology digest.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum CacheKey {
    File(String),
    Ontology(String),
}

impl CacheKey {
    /// Construct a normalized lowercase file digest key.
    pub fn file(sha256: &str) -> Self {
        Self::File(sha256.to_ascii_lowercase())
    }

    /// Construct a normalized lowercase ontology digest key.
    pub fn ontology(sha256: &str) -> Self {
        Self::Ontology(sha256.to_ascii_lowercase())
    }

    /// Normalized lowercase SHA-256 hex digest carried by this key.
    pub fn sha256(&self) -> &str {
        match self {
            Self::File(sha) | Self::Ontology(sha) => sha.as_str(),
        }
    }
}

struct LruEntry<V> {
    value: V,
    size: usize,
    generation: u64,
}

/// Byte-bounded LRU cache shared by the codec child and host session trackers.
pub struct BoundedLru<K, V> {
    max_bytes: usize,
    used_bytes: usize,
    next_generation: u64,
    entries: HashMap<K, LruEntry<V>>,
    order: BTreeMap<u64, K>,
}

impl<K: Eq + Hash + Clone, V> BoundedLru<K, V> {
    /// Create a cache bounded to `max_bytes`.
    pub fn new(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            used_bytes: 0,
            next_generation: 0,
            entries: HashMap::new(),
            order: BTreeMap::new(),
        }
    }

    /// Current bytes held in the cache.
    pub fn used_bytes(&self) -> usize {
        self.used_bytes
    }

    /// Maximum bytes this cache may retain.
    pub fn max_bytes(&self) -> usize {
        self.max_bytes
    }

    fn bump_generation(&mut self) -> u64 {
        let generation = self.next_generation;
        self.next_generation += 1;
        generation
    }

    fn evict_oldest(&mut self) -> bool {
        let Some(oldest_key) = self.order.values().next().cloned() else {
            return false;
        };
        self.remove(&oldest_key)
            .expect("LRU order index matches entries map");
        true
    }

    /// Remove `key` if present, reclaiming its accounted bytes.
    pub fn remove<Q>(&mut self, key: &Q) -> Option<V>
    where
        K: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        let existing = self.entries.remove(key)?;
        self.order.remove(&existing.generation);
        self.used_bytes -= existing.size;
        Some(existing.value)
    }

    /// Retain only entries whose keys satisfy `keep`, reclaiming dropped bytes.
    pub fn retain(&mut self, mut keep: impl FnMut(&K) -> bool) {
        let drop_keys: Vec<K> = self
            .entries
            .keys()
            .filter(|key| !keep(key))
            .cloned()
            .collect();
        for key in drop_keys {
            self.remove(&key);
        }
    }

    /// Evict least-recently-used entries until `incoming_bytes` fits within `max_bytes`.
    pub fn evict_until_fits(&mut self, incoming_bytes: usize) {
        let budget = self.max_bytes.saturating_sub(incoming_bytes);
        while self.used_bytes > budget {
            if !self.evict_oldest() {
                break;
            }
        }
    }

    /// Insert `key` and `value` with `size` bytes, evicting least-recently-used entries as needed.
    pub fn insert(&mut self, key: K, value: V, size: usize) {
        self.remove(&key);
        if size > self.max_bytes {
            return;
        }
        self.evict_until_fits(size);
        let generation = self.bump_generation();
        self.order.insert(generation, key.clone());
        self.entries.insert(
            key,
            LruEntry {
                value,
                size,
                generation,
            },
        );
        self.used_bytes += size;
    }

    /// Look up `key`, promoting it to most-recently-used on hit.
    pub fn touch<Q>(&mut self, key: &Q) -> Option<&V>
    where
        K: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        if !self.entries.contains_key(key) {
            return None;
        }
        let new_gen = self.bump_generation();
        let entry = self
            .entries
            .get_mut(key)
            .expect("LRU entry exists after contains_key");
        let old_gen = std::mem::replace(&mut entry.generation, new_gen);
        let owned_key = self
            .order
            .remove(&old_gen)
            .expect("LRU order index matches entries map");
        self.order.insert(new_gen, owned_key);
        Some(&entry.value)
    }
}

pub(crate) enum CacheEntry {
    File(Vec<u8>),
    Ontology(CodecOntology),
}

enum ResolvedOntology {
    None,
    Inline(CodecOntology),
    Cached(CodecOntology),
}

pub(crate) struct SessionCache {
    pub(crate) entries: BoundedLru<CacheKey, CacheEntry>,
}

impl SessionCache {
    pub(crate) fn new(max_bytes: usize) -> Self {
        Self {
            entries: BoundedLru::new(max_bytes),
        }
    }

    pub(crate) fn get_file(&mut self, sha256: &str) -> Option<&[u8]> {
        match self.entries.touch(&CacheKey::file(sha256)) {
            Some(CacheEntry::File(bytes)) => Some(bytes.as_slice()),
            _ => None,
        }
    }

    pub(crate) fn insert_file(&mut self, sha256: String, bytes: Vec<u8>) {
        let size = bytes.len();
        self.entries
            .insert(CacheKey::file(&sha256), CacheEntry::File(bytes), size);
    }

    pub(crate) fn get_ontology(&mut self, sha256: &str) -> Option<&CodecOntology> {
        match self.entries.touch(&CacheKey::ontology(sha256)) {
            Some(CacheEntry::Ontology(ont)) => Some(ont),
            _ => None,
        }
    }

    pub(crate) fn insert_ontology(&mut self, sha256: String, ontology: CodecOntology, size: usize) {
        self.entries.insert(
            CacheKey::ontology(&sha256),
            CacheEntry::Ontology(ontology),
            size,
        );
    }
}

/// The wire files and ontology of one cached call, before resolution.
pub(super) struct CacheInputs {
    pub(super) files: Vec<WireFile<'static>>,
    pub(super) ontology: WireOntology<'static>,
}

pub(crate) fn resolve_call(
    mut cache: Option<&mut SessionCache>,
    inputs: CacheInputs,
) -> Result<(Vec<FolderFile>, Option<CodecOntology>), ResolveError> {
    const CACHE_DISABLED: &str = "session cache is not enabled by this codec";

    let resolved_ontology = match inputs.ontology {
        WireOntology::None => ResolvedOntology::None,
        WireOntology::Inline(ont) => ResolvedOntology::Inline(ont.into_owned()),
        WireOntology::Cached(sha) => match cache.as_deref_mut() {
            None => return Err(ResolveError::Disabled(CACHE_DISABLED.to_string())),
            Some(cache) => {
                let ont = cache.get_ontology(&sha).cloned().ok_or_else(|| {
                    ResolveError::Miss(format!("cache miss: ontology (sha256 {sha})"))
                })?;
                ResolvedOntology::Cached(ont)
            }
        },
    };

    let mut inline_index: HashMap<String, usize> = HashMap::new();
    let mut inline_order: Vec<(String, usize)> = Vec::new();
    let mut cached_bytes: std::collections::VecDeque<Vec<u8>> = std::collections::VecDeque::new();
    if cache.is_some() {
        for (idx, item) in inputs.files.iter().enumerate() {
            if let WireFile::Inline(file) = item {
                let sha = bytes_sha256(&file.bytes);
                inline_index.entry(sha).or_insert_with_key(|key| {
                    inline_order.push((key.clone(), idx));
                    idx
                });
            }
        }
    }
    for item in &inputs.files {
        if let WireFile::Cached(reference) = item {
            let Some(cache) = cache.as_deref_mut() else {
                return Err(ResolveError::Disabled(CACHE_DISABLED.to_string()));
            };
            let bytes = match cache.get_file(&reference.sha256) {
                Some(bytes) => bytes.to_vec(),
                None => match inline_index.get(&reference.sha256) {
                    Some(&idx) => match &inputs.files[idx] {
                        WireFile::Inline(file) => file.bytes.clone(),
                        WireFile::Cached(_) => {
                            return Err(ResolveError::Miss(format!(
                                "cache miss: file '{}' (sha256 {})",
                                reference.path, reference.sha256
                            )));
                        }
                    },
                    None => {
                        return Err(ResolveError::Miss(format!(
                            "cache miss: file '{}' (sha256 {})",
                            reference.path, reference.sha256
                        )));
                    }
                },
            };
            cached_bytes.push_back(bytes);
        }
    }

    let resolved_files: Vec<FolderFile> = inputs
        .files
        .into_iter()
        .map(|item| match item {
            WireFile::Inline(file) => file.into_owned(),
            WireFile::Cached(reference) => FolderFile {
                path: reference.path,
                bytes: cached_bytes
                    .pop_front()
                    .expect("each cached file resolved its bytes above"),
            },
        })
        .collect();

    if let Some(cache) = cache.as_deref_mut() {
        for (sha, idx) in inline_order {
            let bytes = &resolved_files[idx].bytes;
            if bytes.len() <= cache.entries.max_bytes() {
                cache.insert_file(sha, bytes.clone());
            }
        }
    }
    let ontology = match resolved_ontology {
        ResolvedOntology::None => None,
        ResolvedOntology::Cached(ont) => Some(ont),
        ResolvedOntology::Inline(ont) => {
            if let Some(cache) = cache {
                let (sha, size) = ontology_digest(&ont);
                cache.insert_ontology(sha, ont.clone(), size);
            }
            Some(ont)
        }
    };

    Ok((resolved_files, ontology))
}

pub(crate) enum SessionCacheMode {
    Disabled,
    Enabled(SessionCache),
}

pub(crate) enum ResolveError {
    Disabled(String),
    Miss(String),
}

impl SessionCacheMode {
    pub(crate) fn for_codec(enabled: bool, capacity: usize) -> Self {
        if enabled {
            Self::Enabled(SessionCache::new(capacity))
        } else {
            Self::Disabled
        }
    }

    pub(crate) fn resolve_call(
        &mut self,
        inputs: CacheInputs,
    ) -> Result<(Vec<FolderFile>, Option<CodecOntology>), ResolveError> {
        let cache = match self {
            Self::Disabled => None,
            Self::Enabled(cache) => Some(cache),
        };
        resolve_call(cache, inputs)
    }
}
