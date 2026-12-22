use std::time::Duration;

use relate::folder_codec::{CodecOntology, FolderFile};
use relate_wire::codec::{
    bytes_sha256, ontology_digest, BoundedLru, CacheKey, CodecRequest, WireFile, WireOntology,
    DEFAULT_SESSION_CACHE_BYTES,
};
use serde::de::DeserializeOwned;

use super::session::{CallError, Session};

pub(super) struct HostSessionCache {
    lru: BoundedLru<CacheKey, ()>,
}

impl HostSessionCache {
    pub(super) fn default_bounded() -> Self {
        Self {
            lru: BoundedLru::new(DEFAULT_SESSION_CACHE_BYTES),
        }
    }

    pub(super) fn has(&mut self, key: &CacheKey) -> bool {
        self.lru.touch(key).is_some()
    }

    pub(super) fn record(&mut self, key: &CacheKey, size: usize) {
        self.lru.insert(key.clone(), (), size);
    }

    pub(super) fn remove(&mut self, key: &CacheKey) {
        self.lru.remove(key);
    }

    pub(super) fn max_bytes(&self) -> usize {
        self.lru.max_bytes()
    }
}

struct FileDigest<'a> {
    file: &'a FolderFile,
    key: CacheKey,
    len: usize,
}

struct OntologyDigest<'a> {
    ontology: &'a CodecOntology,
    key: CacheKey,
    len: usize,
}

pub(super) struct CallDigests<'a> {
    files: Vec<FileDigest<'a>>,
    ontology: Option<OntologyDigest<'a>>,
}

impl<'a> CallDigests<'a> {
    pub(super) fn compute(files: &'a [FolderFile], ontology: Option<&'a CodecOntology>) -> Self {
        Self {
            files: files
                .iter()
                .map(|file| FileDigest {
                    file,
                    key: CacheKey::File(bytes_sha256(&file.bytes)),
                    len: file.bytes.len(),
                })
                .collect(),
            ontology: ontology.map(|ontology| {
                let (sha, len) = ontology_digest(ontology);
                OntologyDigest {
                    ontology,
                    key: CacheKey::Ontology(sha),
                    len,
                }
            }),
        }
    }

    fn iter(&self) -> impl Iterator<Item = (&CacheKey, usize)> {
        self.files
            .iter()
            .map(|entry| (&entry.key, entry.len))
            .chain(self.ontology.iter().map(|entry| (&entry.key, entry.len)))
    }

    fn total_bytes(&self) -> usize {
        self.iter()
            .map(|(_, len)| len)
            .fold(0usize, usize::saturating_add)
    }

    fn inline_files(&self) -> Vec<WireFile<'a>> {
        self.files
            .iter()
            .map(|entry| WireFile::inline(entry.file))
            .collect()
    }

    fn inline_ontology(&self) -> WireOntology<'a> {
        WireOntology::from_option(self.ontology.as_ref().map(|entry| entry.ontology))
    }
}

struct PlannedRefs<'a> {
    files: Vec<WireFile<'a>>,
    ontology: WireOntology<'a>,
}

impl<'a> PlannedRefs<'a> {
    fn inline(digests: &CallDigests<'a>) -> Self {
        Self {
            files: digests.inline_files(),
            ontology: digests.inline_ontology(),
        }
    }

    fn used_cache(&self) -> bool {
        matches!(self.ontology, WireOntology::Cached(_))
            || self
                .files
                .iter()
                .any(|file| matches!(file, WireFile::Cached(_)))
    }
}

fn plan_refs<'a>(cache: &mut HostSessionCache, digests: &CallDigests<'a>) -> PlannedRefs<'a> {
    if digests.total_bytes() > cache.max_bytes() {
        return PlannedRefs::inline(digests);
    }
    let files = digests
        .files
        .iter()
        .map(|entry| {
            if cache.has(&entry.key) {
                WireFile::cached(entry.file.path.clone(), entry.key.sha256())
                    .expect("CacheKey carries a validated sha256 digest")
            } else {
                WireFile::inline(entry.file)
            }
        })
        .collect();
    let ontology = match &digests.ontology {
        Some(entry) if cache.has(&entry.key) => WireOntology::cached(entry.key.sha256())
            .expect("CacheKey carries a validated sha256 digest"),
        Some(entry) => WireOntology::inline(entry.ontology),
        None => WireOntology::None,
    };
    PlannedRefs { files, ontology }
}

pub(super) fn exchange_cached<'a, T: DeserializeOwned>(
    session: &mut Session,
    deadline: Duration,
    digests: &CallDigests<'a>,
    build: impl Fn(Vec<WireFile<'a>>, WireOntology<'a>) -> CodecRequest<'a>,
) -> Result<T, CallError> {
    let planned = session
        .with_cache(|cache| plan_refs(cache, digests))
        .unwrap_or_else(|| PlannedRefs::inline(digests));
    let used_cache = planned.used_cache();
    let request = build(planned.files, planned.ontology);
    match session.exchange(&request, deadline) {
        Err(CallError::CacheMiss(_)) if used_cache => {
            session.with_cache(|cache| evict_digests(cache, digests));
            let retry = build(digests.inline_files(), digests.inline_ontology());
            let outcome = session.exchange(&retry, deadline);
            settle(session, outcome, Some(digests))
        }
        outcome => settle(session, outcome, Some(digests)),
    }
}

pub(super) fn settle<T>(
    session: &mut Session,
    outcome: Result<T, CallError>,
    digests: Option<&CallDigests<'_>>,
) -> Result<T, CallError> {
    match outcome {
        outcome @ (Ok(_) | Err(CallError::Refused(_))) => {
            if let Some(digests) = digests {
                session.with_cache(|cache| record_digests(cache, digests));
            }
            outcome
        }
        Err(CallError::CacheMiss(message)) => {
            session.kill();
            Err(CallError::Broken(message))
        }
        Err(other) => Err(other),
    }
}

fn record_digests(cache: &mut HostSessionCache, digests: &CallDigests<'_>) {
    for (key, size) in digests.iter() {
        cache.record(key, size);
    }
}

fn evict_digests(cache: &mut HostSessionCache, digests: &CallDigests<'_>) {
    for (key, _) in digests.iter() {
        cache.remove(key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_session_cache_key_methods_and_derived_used_cache() {
        let files = vec![FolderFile {
            path: "people.names".to_string(),
            bytes: b"a Ada\n".to_vec(),
        }];
        let ont = CodecOntology(serde_json::json!({"nodes": {"Person": {}}}));
        let digests = CallDigests::compute(&files, Some(&ont));

        let mut cache = HostSessionCache::default_bounded();
        let cold = plan_refs(&mut cache, &digests);
        assert!(!cold.used_cache());
        assert!(matches!(cold.files[0], WireFile::Inline(_)));
        assert!(matches!(cold.ontology, WireOntology::Inline(_)));

        record_digests(&mut cache, &digests);
        let warm = plan_refs(&mut cache, &digests);
        assert!(warm.used_cache());
        assert!(matches!(warm.files[0], WireFile::Cached(_)));
        assert!(matches!(warm.ontology, WireOntology::Cached(_)));

        evict_digests(&mut cache, &digests);
        for (key, _) in digests.iter() {
            assert!(!cache.has(key));
        }
        let after_evict = plan_refs(&mut cache, &digests);
        assert!(!after_evict.used_cache());
    }

    #[test]
    fn oversized_call_plans_inline_instead_of_miss_loop() {
        let files = vec![
            FolderFile {
                path: "a.csv".to_string(),
                bytes: vec![b'a'; 16],
            },
            FolderFile {
                path: "b.csv".to_string(),
                bytes: vec![b'b'; 16],
            },
        ];
        let ont = CodecOntology(serde_json::json!({"nodes": {"Person": {}}}));
        let digests = CallDigests::compute(&files, Some(&ont));

        let mut cache = HostSessionCache {
            lru: BoundedLru::new(24),
        };
        record_digests(&mut cache, &digests);
        let planned = plan_refs(&mut cache, &digests);
        assert!(!planned.used_cache());
        assert!(planned
            .files
            .iter()
            .all(|f| matches!(f, WireFile::Inline(_))));
        assert!(matches!(planned.ontology, WireOntology::Inline(_)));
    }
}
