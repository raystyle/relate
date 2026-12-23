//! Many stores, one process.
//!
//! `--database` is an argument of the call, not of daemon startup. Each store
//! is one `relate::Database` with its own write lock, so two databases
//! proceed together and two writers of one database queue. Other OS
//! processes never open the store themselves.
//!
//! Every open store is opened [`OpenMode::Writable`](relate::OpenMode) —
//! this process is the designated writer, holding the store's
//! `.cypherlite.writer` lease for as long as the entry lives (a `close`
//! drops the handle: final checkpoint, then the lease releases). The
//! first touch decides creation: a read-named request opens with
//! [`CreateMode::MustExist`] so a typo'd path cannot silently create a
//! store; a write-named one adopts or creates
//! ([`CreateMode::IfMissing`]).

use crate::engine::{ScriptWire, Store};
use crate::error::RelateError;
use crate::parse;
use relate::{CreateMode, TimeoutPolicy};
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

/// The per-store configuration one registry entry carries: the statement
/// deadline policy every surface serving this store resolves through —
/// the same [`TimeoutPolicy`] the network surfaces use, never a second
/// timeout vocabulary. The daemon default is unbounded (a local tool),
/// overridable at `open`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StoreConfig {
    pub timeout: TimeoutPolicy,
}

/// Which served face a manager call addresses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FaceSlot {
    Bolt,
    Http,
    Mcp,
}

struct OpenStore {
    store: RwLock<Store>,
    reads: AtomicU64,
    writes: AtomicU64,
    config: StoreConfig,
    /// The store's TCP endpoints when their per-store listeners are up:
    /// OS-assigned address plus the stop-flag handle whose Drop ends the
    /// accept loop within one POLL tick.
    bolt: RwLock<Option<crate::surface::Endpoint>>,
    http: RwLock<Option<crate::surface::Endpoint>>,
    mcp: RwLock<Option<crate::surface::Endpoint>>,
}

impl OpenStore {
    fn engine_handle(&self) -> std::sync::Arc<relate::Database> {
        self.store
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .engine_handle()
    }
}

#[derive(Clone)]
pub struct StoreManager {
    stores: Arc<RwLock<BTreeMap<String, Arc<OpenStore>>>>,
    /// The one generated token every served face of this daemon checks
    /// (Bolt, HTTP; the MCP relay needs none — the daemon authenticates
    /// the IPC caller by transport). Generated once per process with the
    /// upstream `serve` semantics (user `relate`, random token), so
    /// `status` can publish it to the local user.
    auth: Arc<relate_auth::AuthConfig>,
}

impl Default for StoreManager {
    fn default() -> Self {
        Self::new()
    }
}

impl StoreManager {
    pub fn new() -> Self {
        // One token per daemon process, the unset-`--auth` upstream
        // serve shape: user `relate`, random token. Arc-shared so every
        // face checks the same credential.
        Self {
            stores: Arc::new(RwLock::new(BTreeMap::new())),
            auth: Arc::new(relate_auth::AuthConfig::basic("relate", generate_token())),
        }
    }

    /// The shared served-face credential (Bolt, HTTP).
    pub fn serve_auth(&self) -> relate_auth::AuthConfig {
        (*self.auth).clone()
    }

    /// The generated token, for `status` to publish to the local user.
    pub fn auth_token(&self) -> Option<String> {
        match &*self.auth {
            relate_auth::AuthConfig::Basic { password, .. } => Some(password.clone()),
            _ => None,
        }
    }
}

/// A random hex token, the upstream generator's shape.
fn generate_token() -> String {
    let bytes: [u8; 16] = rand::random();
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreInfo {
    pub database: String,
    pub reads: u64,
    pub writes: u64,
    /// The handle's open mode: always `writable` — presence in the
    /// registry is the lease being held; `close` removes the entry and
    /// the lease goes with it.
    pub mode: &'static str,
    pub config: StoreConfig,
}

impl StoreManager {
    pub fn open(
        &self,
        database: &str,
        create: bool,
        config: StoreConfig,
    ) -> Result<StoreInfo, RelateError> {
        let outcome = self.open_inner(database, create, config);
        crate::telemetry::event(
            "db.open",
            serde_json::json!({
                "database": database,
                "create": create,
                "ok": outcome.is_ok(),
            }),
            0,
        );
        outcome
    }

    fn open_inner(
        &self,
        database: &str,
        create: bool,
        config: StoreConfig,
    ) -> Result<StoreInfo, RelateError> {
        let database = normalize(database)?;
        let mut guard = self
            .stores
            .write()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(store) = guard.get(&database) {
            return Ok(info_of(&database, store));
        }
        let mode = if create {
            CreateMode::IfMissing
        } else {
            CreateMode::MustExist
        };
        let opened = Arc::new(OpenStore {
            store: RwLock::new(Store::open(&database, mode)?),
            reads: AtomicU64::new(0),
            writes: AtomicU64::new(0),
            config,
            bolt: RwLock::new(None),
            http: RwLock::new(None),
            mcp: RwLock::new(None),
        });
        let info = info_of(&database, &opened);
        guard.insert(database.clone(), opened);
        Ok(info)
    }

    /// Start one face's per-store listener (OS-assigned port) and record
    /// the endpoint. Idempotent: an endpoint already up returns its
    /// address unchanged.
    fn face_start(
        &self,
        database: &str,
        slot: FaceSlot,
        serve: fn(
            &StoreManager,
            &str,
            std::net::TcpListener,
        ) -> Result<crate::surface::Endpoint, RelateError>,
    ) -> Result<String, RelateError> {
        let database = normalize(database)?;
        let store = self
            .entry(&database, true)?
            .ok_or_else(|| RelateError::new("store is not open"))?;
        let mut guard = match slot {
            FaceSlot::Bolt => store
                .bolt
                .write()
                .unwrap_or_else(|error| error.into_inner()),
            FaceSlot::Http => store
                .http
                .write()
                .unwrap_or_else(|error| error.into_inner()),
            FaceSlot::Mcp => store.mcp.write().unwrap_or_else(|error| error.into_inner()),
        };
        if let Some(endpoint) = guard.as_ref() {
            return Ok(endpoint.address.clone());
        }
        let listener = crate::surface::bind()?;
        let address = listener
            .local_addr()
            .map_err(|e| RelateError::new(e.to_string()))?
            .to_string();
        *guard = Some(serve(self, &database, listener)?);
        Ok(address)
    }

    /// The store's Bolt listener (OS-assigned port), started if needed.
    pub fn bolt_start(&self, database: &str) -> Result<String, RelateError> {
        self.face_start(database, FaceSlot::Bolt, crate::surface::serve_bolt)
    }

    /// The store's HTTP Query API v2 listener (OS-assigned port), started
    /// if needed.
    pub fn http_start(&self, database: &str) -> Result<String, RelateError> {
        self.face_start(database, FaceSlot::Http, crate::surface::serve_http)
    }

    /// The store's streamable HTTP MCP listener (OS-assigned port), started
    /// if needed.
    pub fn mcp_start(&self, database: &str) -> Result<String, RelateError> {
        self.face_start(database, FaceSlot::Mcp, crate::surface::serve_mcp)
    }

    /// The store's Bolt address, if its listener is up.
    pub fn bolt_address(&self, database: &str) -> Option<String> {
        self.face_address(database, FaceSlot::Bolt)
    }

    /// The store's HTTP address, if its listener is up.
    pub fn http_address(&self, database: &str) -> Option<String> {
        self.face_address(database, FaceSlot::Http)
    }

    /// The store's streamable HTTP MCP address, if its listener is up.
    pub fn mcp_address(&self, database: &str) -> Option<String> {
        self.face_address(database, FaceSlot::Mcp)
    }

    fn face_address(&self, database: &str, slot: FaceSlot) -> Option<String> {
        let database = normalize(database).ok()?;
        let guard = self
            .stores
            .read()
            .unwrap_or_else(|error| error.into_inner());
        let store = guard.get(&database)?;
        let face = match slot {
            FaceSlot::Bolt => store.bolt.read().unwrap_or_else(|e| e.into_inner()),
            FaceSlot::Http => store.http.read().unwrap_or_else(|e| e.into_inner()),
            FaceSlot::Mcp => store.mcp.read().unwrap_or_else(|e| e.into_inner()),
        };
        face.as_ref().map(|endpoint| endpoint.address.clone())
    }

    pub fn execute(
        &self,
        database: &str,
        cypher: &str,
        read_only: bool,
    ) -> Result<ScriptWire, RelateError> {
        let started = std::time::Instant::now();
        let outcome = self.execute_inner(database, cypher, read_only);
        // One span per statement batch: duration, statement class, error
        // class — the slow-path and error-hotspot signal the analysis
        // queries read.
        crate::telemetry::event(
            "db.execute",
            serde_json::json!({
                "database": normalize(database).unwrap_or_default(),
                "read_only": read_only,
                "is_write": parse::is_write(cypher),
                "ok": outcome.is_ok(),
                "locked": outcome.as_ref().is_err_and(|e| e.is_locked()),
                "error": outcome.as_ref().err().map(|e| e.message().to_string()),
            }),
            started.elapsed().as_nanos(),
        );
        outcome
    }

    fn execute_inner(
        &self,
        database: &str,
        cypher: &str,
        read_only: bool,
    ) -> Result<ScriptWire, RelateError> {
        let database = normalize(database)?;
        if cypher.trim().is_empty() {
            return Err(RelateError::new("empty query"));
        }
        if read_only && parse::is_write(cypher) {
            return Err(RelateError::new(
                "read-only transaction cannot write; the store was not opened",
            ));
        }
        // The first touch decides creation: a read-only request must not
        // conjure a store out of a typo'd path.
        let create = !read_only;
        if parse::is_write(cypher) {
            return self.with_lock(&database, create, true, |store| {
                store.execute(cypher, store_config_of(self, &database).timeout)
            })?;
        }
        self.with_lock(&database, create, false, |store| {
            store.execute(cypher, store_config_of(self, &database).timeout)
        })?
    }

    pub fn schema(&self, database: &str) -> Result<Value, RelateError> {
        self.with_lock(database, false, false, |store| {
            store.schema(store_config_of(self, database).timeout)
        })?
    }

    /// One entry path for every store touch: find-or-open under the
    /// registry write lock (no reader/writer double-check — the registry
    /// is cold on every hit and the write lock is uncontended), then the
    /// store's own lock decides read or write admission. `create` is the
    /// [`CreateMode`] choice for a cold open; `write` only counts the
    /// touch and takes the store write lock.
    fn with_lock<T>(
        &self,
        database: &str,
        create: bool,
        write: bool,
        body: impl FnOnce(&Store) -> T,
    ) -> Result<T, RelateError> {
        let database = normalize(database)?;
        let store = {
            let mut guard = self
                .stores
                .write()
                .unwrap_or_else(|error| error.into_inner());
            if let Some(store) = guard.get(&database) {
                Arc::clone(store)
            } else {
                let mode = if create {
                    CreateMode::IfMissing
                } else {
                    CreateMode::MustExist
                };
                let opened = Arc::new(OpenStore {
                    store: RwLock::new(Store::open(&database, mode)?),
                    reads: AtomicU64::new(0),
                    writes: AtomicU64::new(0),
                    config: StoreConfig::default(),
                    bolt: RwLock::new(None),
                    http: RwLock::new(None),
                    mcp: RwLock::new(None),
                });
                guard.insert(database.clone(), Arc::clone(&opened));
                opened
            }
        };
        if write {
            let guard = store
                .store
                .write()
                .unwrap_or_else(|error| error.into_inner());
            store.writes.fetch_add(1, Ordering::Relaxed);
            Ok(body(&guard))
        } else {
            let guard = store
                .store
                .read()
                .unwrap_or_else(|error| error.into_inner());
            store.reads.fetch_add(1, Ordering::Relaxed);
            Ok(body(&guard))
        }
    }

    /// The old read/write helper shapes stay for the tests that exercise
    /// locking directly.
    pub fn with_read_lock<T>(
        &self,
        database: &str,
        body: impl FnOnce(&Store) -> T,
    ) -> Result<T, RelateError> {
        self.with_lock(database, false, false, body)
    }

    pub fn with_write_lock<T>(
        &self,
        database: &str,
        body: impl FnOnce(&mut Store) -> T,
    ) -> Result<T, RelateError> {
        self.with_write_entry(database, body)
    }

    fn with_write_entry<T>(
        &self,
        database: &str,
        body: impl FnOnce(&mut Store) -> T,
    ) -> Result<T, RelateError> {
        let database = normalize(database)?;
        let store = {
            let mut guard = self
                .stores
                .write()
                .unwrap_or_else(|error| error.into_inner());
            if let Some(store) = guard.get(&database) {
                Arc::clone(store)
            } else {
                let opened = Arc::new(OpenStore {
                    store: RwLock::new(Store::open(&database, CreateMode::IfMissing)?),
                    reads: AtomicU64::new(0),
                    writes: AtomicU64::new(0),
                    config: StoreConfig::default(),
                    bolt: RwLock::new(None),
                    http: RwLock::new(None),
                    mcp: RwLock::new(None),
                });
                guard.insert(database.clone(), Arc::clone(&opened));
                opened
            }
        };
        let mut guard = store
            .store
            .write()
            .unwrap_or_else(|error| error.into_inner());
        store.writes.fetch_add(1, Ordering::Relaxed);
        Ok(body(&mut guard))
    }

    pub fn close(&self, database: &str) -> Result<bool, RelateError> {
        let outcome = self.close_inner(database);
        crate::telemetry::event(
            "db.close",
            serde_json::json!({"database": database, "closed": outcome.as_ref().copied().unwrap_or(false)}),
            0,
        );
        outcome
    }

    fn close_inner(&self, database: &str) -> Result<bool, RelateError> {
        let database = normalize(database)?;
        let mut guard = self
            .stores
            .write()
            .unwrap_or_else(|error| error.into_inner());
        // Removing the entry drops the bolt listener (the accept thread
        // ends on its next accept) before the store handle — the surface
        // never outlives the lease it served.
        Ok(guard.remove(&database).is_some())
    }

    /// The registry's entry for `database`, opening it (writable,
    /// adopt-or-create) when absent — the one find-or-open read shared
    /// by the surface starters.
    fn entry(&self, database: &str, create: bool) -> Result<Option<Arc<OpenStore>>, RelateError> {
        let mut guard = self
            .stores
            .write()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(store) = guard.get(database) {
            return Ok(Some(Arc::clone(store)));
        }
        let mode = if create {
            CreateMode::IfMissing
        } else {
            CreateMode::MustExist
        };
        let opened = Arc::new(OpenStore {
            store: RwLock::new(Store::open(database, mode)?),
            reads: AtomicU64::new(0),
            writes: AtomicU64::new(0),
            config: StoreConfig::default(),
            bolt: RwLock::new(None),
            http: RwLock::new(None),
            mcp: RwLock::new(None),
        });
        guard.insert(database.to_string(), Arc::clone(&opened));
        Ok(Some(opened))
    }

    /// The store's engine handle, for a per-store surface thread (Bolt).
    /// Presence in the registry is the lease being held, so the handle
    /// this returns is the one holding `.cypherlite.writer`.
    pub fn database_handle(&self, database: &str) -> Option<std::sync::Arc<relate::Database>> {
        let database = normalize(database).ok()?;
        let guard = self
            .stores
            .read()
            .unwrap_or_else(|error| error.into_inner());
        guard.get(&database).map(|store| store.engine_handle())
    }

    pub fn list(&self) -> Vec<StoreInfo> {
        let guard = self
            .stores
            .read()
            .unwrap_or_else(|error| error.into_inner());
        guard
            .iter()
            .map(|(database, store)| info_of(database, store))
            .collect()
    }
}

fn info_of(database: &str, store: &OpenStore) -> StoreInfo {
    StoreInfo {
        database: database.to_string(),
        reads: store.reads.load(Ordering::Relaxed),
        writes: store.writes.load(Ordering::Relaxed),
        mode: "writable",
        config: store.config,
    }
}

/// The store's config at call time, read from the registry so a `close`
/// plus `open` with a new config takes effect without a store handle
/// re-read. The entry is already present (the caller holds its lock
/// order), so a miss is impossible; the default is the fallback shape.
fn store_config_of(manager: &StoreManager, database: &str) -> StoreConfig {
    let guard = manager
        .stores
        .read()
        .unwrap_or_else(|error| error.into_inner());
    guard
        .get(database)
        .map(|store| store.config)
        .unwrap_or_default()
}

pub fn normalize(database: &str) -> Result<String, RelateError> {
    let mut text = database.trim().replace('\\', "/");
    if text.is_empty() {
        return Err(RelateError::new("database path is empty"));
    }
    while text.contains("//") {
        text = text.replace("//", "/");
    }
    if text.len() > 1 && text.ends_with('/') {
        text.pop();
    }
    if text.is_empty() {
        return Err(RelateError::new("database path is empty"));
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
    use std::sync::{Arc, Barrier};
    use std::thread;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    fn scratch() -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("relate-store-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn bolt_start_serves_and_close_stops_the_listener() {
        let dir = scratch();
        let database = dir.join("bolt.rl").to_string_lossy().into_owned();
        let manager = StoreManager::new();
        manager
            .execute(&database, "CREATE (n:Person {name: 'Ada'})", false)
            .unwrap();
        let address = manager.bolt_start(&database).unwrap();
        assert!(address.starts_with("127.0.0.1:"), "{address}");
        // OS-assigned: two calls must not collide on one port.
        let again = manager.bolt_start(&database).unwrap();
        assert_eq!(again, address);
        // The listener answers a TCP connect.
        let port: u16 = address
            .rsplit(':')
            .next()
            .and_then(|p| p.parse().ok())
            .expect("port");
        std::net::TcpStream::connect(("127.0.0.1", port))
            .expect("the per-store Bolt listener accepts");
        // close removes the entry and the listener with it: the port
        // stops answering.
        manager.close(&database).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(100));
        let refused = std::net::TcpStream::connect(("127.0.0.1", port)).is_err();
        assert!(refused, "the listener must stop with the store entry");
        drop(manager);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn slash_forms_name_one_store_and_read_only_does_not_open() {
        let dir = scratch();
        let unix = dir
            .join("project-a.rl")
            .to_string_lossy()
            .replace('\\', "/");
        let windows = format!("{}\\", unix.replace('/', "\\"));
        let manager = StoreManager::new();
        manager
            .execute(&windows, "CREATE (n:Person {name: 'Ada'})", false)
            .unwrap();
        let count = manager
            .execute(&unix, "MATCH (n) RETURN count(n)", true)
            .unwrap();
        assert_eq!(count.envelopes[0]["rows"][0]["count(n)"], 1);
        assert_eq!(manager.list().len(), 1);
        let missing = dir.join("missing.rl").to_string_lossy().into_owned();
        let error = manager.execute(&missing, "DELETE n", true).unwrap_err();
        assert!(error.message().contains("read-only"));
        let error = manager.execute(&missing, "CREATE (n:X)", true).unwrap_err();
        assert!(error.message().contains("read-only"));
        assert_eq!(manager.list().len(), 1);
        drop(manager);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn databases_do_not_share_nodes() {
        let dir = scratch();
        let a = dir.join("a.rl").to_string_lossy().into_owned();
        let b = dir.join("b.rl").to_string_lossy().into_owned();
        let manager = StoreManager::new();
        manager
            .execute(&a, "CREATE (n:Person {name: 'Ada'})", false)
            .unwrap();
        manager
            .execute(&b, "CREATE (n:Person {name: 'Bea'})", false)
            .unwrap();
        let count = manager
            .execute(&a, "MATCH (n) RETURN count(n)", true)
            .unwrap();
        assert_eq!(count.envelopes[0]["rows"][0]["count(n)"], 1);
        let names = manager
            .execute(&b, "MATCH (n) RETURN n.name", true)
            .unwrap();
        assert_eq!(names.envelopes[0]["rows"][0]["n.name"], "Bea");
        drop(manager);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn one_store_admits_one_writer() {
        let dir = scratch();
        let database = dir.join("a.rl").to_string_lossy().into_owned();
        let manager = Arc::new(StoreManager::new());
        let active = Arc::new(AtomicUsize::new(0));
        let max = Arc::new(AtomicUsize::new(0));
        let mut threads = Vec::new();
        for _ in 0..4 {
            let manager = Arc::clone(&manager);
            let active = Arc::clone(&active);
            let max = Arc::clone(&max);
            let database = database.clone();
            threads.push(thread::spawn(move || {
                manager
                    .with_write_lock(&database, |_| {
                        let now = active.fetch_add(1, AtomicOrdering::SeqCst) + 1;
                        max.fetch_max(now, AtomicOrdering::SeqCst);
                        thread::sleep(Duration::from_millis(40));
                        active.fetch_sub(1, AtomicOrdering::SeqCst);
                    })
                    .unwrap();
            }));
        }
        for thread in threads {
            thread.join().unwrap();
        }
        assert_eq!(max.load(AtomicOrdering::SeqCst), 1);
        drop(manager);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn two_stores_write_at_the_same_time() {
        let dir = scratch();
        let databases = [
            dir.join("a.rl").to_string_lossy().into_owned(),
            dir.join("b.rl").to_string_lossy().into_owned(),
        ];
        let manager = Arc::new(StoreManager::new());
        let entered = Arc::new(std::sync::Mutex::new(Vec::new()));
        let barrier = Arc::new(Barrier::new(2));
        let mut threads = Vec::new();
        for database in databases {
            let manager = Arc::clone(&manager);
            let entered = Arc::clone(&entered);
            let barrier = Arc::clone(&barrier);
            threads.push(thread::spawn(move || {
                barrier.wait();
                manager
                    .with_write_lock(&database, |_| {
                        entered.lock().unwrap().push(Instant::now());
                        thread::sleep(Duration::from_millis(80));
                    })
                    .unwrap();
            }));
        }
        for thread in threads {
            thread.join().unwrap();
        }
        let mut times = entered.lock().unwrap().clone();
        times.sort();
        assert!(
            times[1].duration_since(times[0]) < Duration::from_millis(40),
            "distinct stores must overlap, difference {:?}",
            times[1].duration_since(times[0])
        );
        drop(manager);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn concurrent_creates_all_land() {
        let dir = scratch();
        let database = dir.join("a.rl").to_string_lossy().into_owned();
        let manager = Arc::new(StoreManager::new());
        let mut threads = Vec::new();
        for index in 0..20 {
            let manager = Arc::clone(&manager);
            let database = database.clone();
            threads.push(thread::spawn(move || {
                manager
                    .execute(&database, &format!("CREATE (n:Item {{i: {index}}})"), false)
                    .unwrap();
            }));
        }
        for thread in threads {
            thread.join().unwrap();
        }
        let count = manager
            .execute(&database, "MATCH (n:Item) RETURN count(n)", true)
            .unwrap();
        assert_eq!(count.envelopes[0]["rows"][0]["count(n)"], 20);
        drop(manager);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn reads_of_one_store_overlap() {
        let dir = scratch();
        let database = dir.join("a.rl").to_string_lossy().into_owned();
        let manager = Arc::new(StoreManager::new());
        manager
            .execute(&database, "CREATE (n:Person {name: 'Ada'})", false)
            .unwrap();
        let entered = Arc::new(std::sync::Mutex::new(Vec::new()));
        let barrier = Arc::new(Barrier::new(2));
        let mut threads = Vec::new();
        for _ in 0..2 {
            let manager = Arc::clone(&manager);
            let entered = Arc::clone(&entered);
            let barrier = Arc::clone(&barrier);
            let database = database.clone();
            threads.push(thread::spawn(move || {
                barrier.wait();
                manager
                    .with_read_lock(&database, |_| {
                        entered.lock().unwrap().push(Instant::now());
                        thread::sleep(Duration::from_millis(80));
                    })
                    .unwrap();
            }));
        }
        for thread in threads {
            thread.join().unwrap();
        }
        let mut times = entered.lock().unwrap().clone();
        times.sort();
        assert!(
            times[1].duration_since(times[0]) < Duration::from_millis(40),
            "shared reads must overlap, difference {:?}",
            times[1].duration_since(times[0])
        );
        drop(manager);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn engine_runs_the_queries_the_subset_used_to_fake() {
        let dir = scratch();
        let database = dir.join("friends.rl").to_string_lossy().into_owned();
        let manager = StoreManager::new();
        let created = manager
            .execute(
                &database,
                "CREATE (a:Person {name: 'Ada'})-[:KNOWS]->(b:Person {name: 'Bea'})",
                false,
            )
            .unwrap();
        let envelope = &created.envelopes[0];
        assert_eq!(envelope["stats"]["nodes_created"], 2);
        assert_eq!(envelope["stats"]["relationships_created"], 1);
        let found = manager
            .execute(
                &database,
                "MATCH (a:Person)-[r:KNOWS]->(b) WHERE a.name = 'Ada' RETURN a.name, b.name",
                true,
            )
            .unwrap();
        let envelope = &found.envelopes[0];
        assert_eq!(envelope["rows"][0]["a.name"], "Ada");
        assert_eq!(envelope["rows"][0]["b.name"], "Bea");
        manager
            .execute(
                &database,
                "CREATE (a:Person {name: 'Cy'})<-[:KNOWS]-(b:Person {name: 'Dee'})",
                false,
            )
            .unwrap();
        let incoming = manager
            .execute(
                &database,
                "MATCH (a)<-[:KNOWS]-(b) WHERE a.name = 'Cy' RETURN b.name",
                true,
            )
            .unwrap();
        let envelope = &incoming.envelopes[0];
        assert_eq!(envelope["rows"][0]["b.name"], "Dee");
        let script = manager
            .execute(
                &database,
                "CREATE (n:Person {year: -1, ok: true, note: null}); MATCH (n) WHERE n.year = -1 AND n.ok = true RETURN n.year, n.note",
                false,
            )
            .unwrap();
        assert_eq!(script.envelopes.len(), 2);
        assert_eq!(script.envelopes[0]["stats"]["nodes_created"], 1);
        assert_eq!(script.envelopes[1]["rows"][0]["n.year"], -1);
        assert_eq!(
            script.envelopes[1]["rows"][0]["n.note"],
            serde_json::Value::Null
        );
        let schema = manager.schema(&database).unwrap();
        assert_eq!(schema["Person"]["type"], "node");
        assert_eq!(
            schema["Person"]["relationships"]["KNOWS"]["direction"],
            "out"
        );
        drop(manager);
        let _ = std::fs::remove_dir_all(dir);
    }
}
