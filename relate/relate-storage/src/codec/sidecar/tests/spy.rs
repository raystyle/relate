use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use relate_core::{Node, PropertyMap, Value};
use relate_executor::Graph;

use crate::codec::folder::FolderFiles;
use crate::codec::SnapshotCodecKind;
use crate::vfs::NativeVfs;
use crate::StoreTarget;

#[derive(Default)]
pub(super) struct SpyLog {
    pub(super) read_opens: Vec<String>,
    pub(super) metadata: Vec<String>,
    pub(super) list_dirs: Vec<String>,
    pub(super) sync_alls: Vec<String>,
    pub(super) barriers: Vec<String>,
    pub(super) renames: Vec<(String, String)>,
    pub(super) remove_batches: Vec<Vec<String>>,
}

pub(super) struct SpyVfs {
    pub(super) inner: Arc<dyn crate::Vfs>,
    log: Arc<Mutex<SpyLog>>,
}

impl SpyVfs {
    pub(super) fn new(inner: Arc<dyn crate::Vfs>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            log: Arc::new(Mutex::new(SpyLog::default())),
        })
    }

    pub(super) fn take(&self) -> SpyLog {
        std::mem::take(&mut self.log.lock().unwrap())
    }
}

struct SpyFile {
    path: String,
    inner: Box<dyn crate::VfsFile>,
    log: Arc<Mutex<SpyLog>>,
}

impl crate::VfsFile for SpyFile {
    fn write_all(&mut self, buf: &[u8]) -> relate_core::Result<()> {
        self.inner.write_all(buf)
    }
    fn read_exact(&mut self, buf: &mut [u8]) -> relate_core::Result<()> {
        self.inner.read_exact(buf)
    }
    fn seek(&mut self, pos: std::io::SeekFrom) -> relate_core::Result<u64> {
        self.inner.seek(pos)
    }
    fn sync_all(&mut self) -> relate_core::Result<()> {
        self.log.lock().unwrap().sync_alls.push(self.path.clone());
        self.inner.sync_all()
    }
    fn durability_barrier(&mut self) -> relate_core::Result<()> {
        self.log.lock().unwrap().barriers.push(self.path.clone());
        self.inner.durability_barrier()
    }
    fn set_len(&mut self, len: u64) -> relate_core::Result<()> {
        self.inner.set_len(len)
    }
    fn len(&self) -> relate_core::Result<u64> {
        self.inner.len()
    }
}

impl crate::Vfs for SpyVfs {
    fn durable(&self) -> bool {
        self.inner.durable()
    }
    fn create_dir_all(&self, path: &str) -> relate_core::Result<()> {
        self.inner.create_dir_all(path)
    }
    fn create_dir_all_for_atomic(&self, path: &str) -> relate_core::Result<()> {
        self.inner.create_dir_all_for_atomic(path)
    }
    fn list_dir(&self, path: &str) -> relate_core::Result<Vec<String>> {
        self.log.lock().unwrap().list_dirs.push(path.to_string());
        self.inner.list_dir(path)
    }
    fn exists(&self, path: &str) -> relate_core::Result<bool> {
        self.inner.exists(path)
    }
    fn metadata(&self, path: &str) -> relate_core::Result<crate::VfsMeta> {
        self.log.lock().unwrap().metadata.push(path.to_string());
        self.inner.metadata(path)
    }
    fn open(
        &self,
        path: &str,
        opts: crate::VfsOpen,
    ) -> relate_core::Result<Box<dyn crate::VfsFile>> {
        if opts.reads_only() {
            self.log.lock().unwrap().read_opens.push(path.to_string());
        }
        Ok(Box::new(SpyFile {
            path: path.to_string(),
            inner: self.inner.open(path, opts)?,
            log: Arc::clone(&self.log),
        }))
    }
    fn open_exclusive(&self, path: &str) -> relate_core::Result<Option<Box<dyn crate::VfsFile>>> {
        Ok(self.inner.open_exclusive(path)?.map(|inner| {
            Box::new(SpyFile {
                path: path.to_string(),
                inner,
                log: Arc::clone(&self.log),
            }) as Box<dyn crate::VfsFile>
        }))
    }
    fn remove_file(&self, path: &str) -> relate_core::Result<()> {
        self.inner.remove_file(path)
    }
    fn remove_files(&self, paths: &[String]) -> relate_core::Result<()> {
        self.log.lock().unwrap().remove_batches.push(paths.to_vec());
        self.inner.remove_files(paths)
    }
    fn remove_dir_all(&self, path: &str) -> relate_core::Result<()> {
        self.inner.remove_dir_all(path)
    }
    fn rename(&self, from: &str, to: &str) -> relate_core::Result<()> {
        self.log
            .lock()
            .unwrap()
            .renames
            .push((from.to_string(), to.to_string()));
        self.inner.rename(from, to)
    }
    fn sync_dir(&self, path: &str) -> relate_core::Result<()> {
        self.inner.sync_dir(path)
    }
}

pub(super) fn three_person_graph() -> Graph {
    let graph = Graph::default();
    for (id, name) in [(1, "Ada"), (2, "Grace"), (3, "Lin")] {
        graph
            .load_checkpoint_node(Node::new(
                id,
                Arc::new(vec!["Person".to_string()]),
                PropertyMap::share(BTreeMap::from([(
                    "name".to_string(),
                    Value::String(Arc::from(name)),
                )])),
            ))
            .unwrap();
    }
    graph.set_next_node_id(4);
    graph.set_next_rel_id(1);
    graph.set_commit_ts(1);
    graph
}

pub(super) struct SpyVault {
    pub(super) dir: tempfile::TempDir,
    pub(super) graph: Graph,
    pub(super) spy: Arc<SpyVfs>,
    pub(super) target: StoreTarget,
}

impl SpyVault {
    #[expect(
        clippy::clone_on_ref_ptr,
        reason = "unsizing coercion blocks Arc::clone"
    )]
    pub(super) fn checkpointed(graph: Graph) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let spy = SpyVfs::new(Arc::new(NativeVfs::new(dir.path())));
        let target = StoreTarget::from_vfs_with_codec_opening(
            spy.clone(),
            SnapshotCodecKind::Markdown,
            crate::OpenMode::OpenOrCreate,
            None,
        )
        .unwrap();
        crate::checkpoint(&target, &graph, None).unwrap();
        spy.take();
        Self {
            dir,
            graph,
            spy,
            target,
        }
    }

    pub(super) fn three_persons() -> Self {
        Self::checkpointed(three_person_graph())
    }

    pub(super) fn class(&self) -> FolderFiles<'_> {
        FolderFiles::of_store(&self.target)
    }
}
