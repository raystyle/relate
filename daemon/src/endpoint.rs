//! Local endpoint ownership, following Herdr's listener rules.
//!
//! A live peer keeps the name. A connect that fails with "nothing is
//! listening" is a stale socket file and may be removed. Shutdown unlinks
//! the file only when its identity still matches the one this process bound.
//! Unix uses a filesystem socket. Windows uses a named pipe plus a marker
//! file at the same runtime path (the marker is what `prepare` probes).

use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

pub fn socket_path(runtime: &Path) -> PathBuf {
    runtime.join("relate.sock")
}

pub fn pid_path(runtime: &Path) -> PathBuf {
    runtime.join("relate.pid")
}

pub fn transport_name() -> &'static str {
    if cfg!(unix) {
        "unix-socket"
    } else {
        "named-pipe"
    }
}

/// Herdr treats these as "nobody is listening", not as a hard I/O failure.
pub fn stale_connect_error(kind: io::ErrorKind) -> bool {
    matches!(
        kind,
        io::ErrorKind::ConnectionRefused | io::ErrorKind::NotFound | io::ErrorKind::TimedOut
    ) || (cfg!(windows) && kind == io::ErrorKind::WouldBlock)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SocketIdentity {
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    #[cfg(not(unix))]
    marker: Vec<u8>,
}

pub fn socket_file_identity(path: &Path) -> io::Result<SocketIdentity> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let metadata = fs::metadata(path)?;
        Ok(SocketIdentity {
            dev: metadata.dev(),
            ino: metadata.ino(),
        })
    }
    #[cfg(not(unix))]
    {
        Ok(SocketIdentity {
            marker: fs::read(path)?,
        })
    }
}

pub fn remove_socket_file_if_owned(path: &Path, identity: &SocketIdentity) -> io::Result<()> {
    let current = match socket_file_identity(path) {
        Ok(current) => current,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if current != *identity {
        return Ok(());
    }
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// Create the runtime directory. If a socket file is left behind, connect
/// before deleting it. A successful connect means another daemon is live.
pub fn prepare_socket_path(path: &Path) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    if !path.exists() {
        return Ok(());
    }
    match probe_connect(path) {
        Ok(()) => Err(io::Error::new(
            io::ErrorKind::AddrInUse,
            format!("relate daemon already listening at {}", path.display()),
        )),
        Err(error) if stale_connect_error(error.kind()) => remove_file_if_present(path),
        Err(error) => Err(error),
    }
}

fn remove_file_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

pub fn write_pid_file(runtime: &Path) -> io::Result<()> {
    fs::create_dir_all(runtime)?;
    fs::write(pid_path(runtime), std::process::id().to_string())
}

pub fn remove_pid_file_if_ours(runtime: &Path) {
    let path = pid_path(runtime);
    let Ok(text) = fs::read_to_string(&path) else {
        return;
    };
    if text.trim() == std::process::id().to_string() {
        let _ = fs::remove_file(path);
    }
}

pub fn read_pid_file(runtime: &Path) -> Option<u32> {
    fs::read_to_string(pid_path(runtime))
        .ok()
        .and_then(|text| text.trim().parse().ok())
}

#[cfg(any(windows, test))]
fn marker_bytes() -> Vec<u8> {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    format!("{}:{nanos}", std::process::id()).into_bytes()
}

pub struct Accepted {
    #[cfg(unix)]
    inner: std::os::unix::net::UnixStream,
    #[cfg(windows)]
    inner: interprocess::local_socket::Stream,
}

impl Accepted {
    pub fn set_timeouts(&self) -> io::Result<()> {
        #[cfg(unix)]
        {
            self.inner
                .set_read_timeout(Some(std::time::Duration::from_secs(8)))?;
            self.inner
                .set_write_timeout(Some(std::time::Duration::from_secs(8)))?;
        }
        // Windows named pipes do not support I/O timeouts (interprocess
        // surfaces that as an error); reads block until the peer speaks or
        // disconnects.
        Ok(())
    }
}

impl Read for Accepted {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.inner.read(buf)
    }
}

impl Write for Accepted {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.inner.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

pub struct BoundListener {
    #[cfg(unix)]
    inner: std::os::unix::net::UnixListener,
    #[cfg(windows)]
    inner: interprocess::local_socket::Listener,
}

impl BoundListener {
    pub fn set_nonblocking(&self, enabled: bool) -> io::Result<()> {
        #[cfg(unix)]
        {
            self.inner.set_nonblocking(enabled)
        }
        #[cfg(windows)]
        {
            use interprocess::local_socket::traits::Listener;
            use interprocess::local_socket::ListenerNonblockingMode;
            let mode = if enabled {
                ListenerNonblockingMode::Accept
            } else {
                ListenerNonblockingMode::Neither
            };
            Listener::set_nonblocking(&self.inner, mode)
        }
    }

    pub fn accept(&self) -> io::Result<Accepted> {
        #[cfg(unix)]
        {
            let (inner, _) = self.inner.accept()?;
            // macOS inherits the listener's non-blocking flag into the
            // accepted stream (Linux does not) — a blocking read on the
            // stream then fails EAGAIN instead of waiting. The accept
            // loop keeps the listener non-blocking; the stream it hands
            // out is blocking with the I/O timeouts below.
            inner.set_nonblocking(false)?;
            let stream = Accepted { inner };
            stream.set_timeouts()?;
            Ok(stream)
        }
        #[cfg(windows)]
        {
            use interprocess::local_socket::traits::Listener;
            let inner = Listener::accept(&self.inner)?;
            Ok(Accepted { inner })
        }
    }
}

#[cfg(unix)]
pub fn probe_connect(path: &Path) -> io::Result<()> {
    std::os::unix::net::UnixStream::connect(path).map(|_| ())
}

#[cfg(windows)]
pub fn probe_connect(path: &Path) -> io::Result<()> {
    open_pipe(path).map(|_| ())
}

pub fn connect(path: &Path) -> io::Result<Accepted> {
    #[cfg(unix)]
    {
        let inner = std::os::unix::net::UnixStream::connect(path)?;
        let stream = Accepted { inner };
        stream.set_timeouts()?;
        Ok(stream)
    }
    #[cfg(windows)]
    {
        let inner = open_pipe(path)?;
        Ok(Accepted { inner })
    }
}

#[cfg(unix)]
pub fn bind_listener(path: &Path) -> io::Result<BoundListener> {
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;

    prepare_socket_path(path)?;
    let inner = UnixListener::bind(path)?;
    let mut permissions = fs::metadata(path)?.permissions();
    permissions.set_mode(0o600);
    fs::set_permissions(path, permissions)?;
    Ok(BoundListener { inner })
}

#[cfg(windows)]
pub fn bind_listener(path: &Path) -> io::Result<BoundListener> {
    use interprocess::local_socket::{GenericNamespaced, ListenerOptions, ToNsName};

    prepare_socket_path(path)?;
    let text = path.to_string_lossy().into_owned();
    let name = text.to_ns_name::<GenericNamespaced>()?;
    let inner = ListenerOptions::new()
        .name(name)
        .reclaim_name(false)
        .create_sync()?;
    fs::write(path, marker_bytes())?;
    Ok(BoundListener { inner })
}

/// Named-pipe connect. The owned path string has to stay alive for the
/// `Name` borrow, so this is not split into a function that returns `Name`.
#[cfg(windows)]
fn open_pipe(path: &Path) -> io::Result<interprocess::local_socket::Stream> {
    use interprocess::local_socket::traits::Stream as StreamExt;
    use interprocess::local_socket::{GenericNamespaced, ToNsName};

    let text = path.to_string_lossy().into_owned();
    let name = text.to_ns_name::<GenericNamespaced>()?;
    StreamExt::connect(name)
}

/// Clear the `HANDLE_FLAG_INHERIT` flag on this process's own stdio
/// handles (Windows only). Called immediately before spawning the
/// detached daemon, whose child would otherwise inherit every
/// inheritable handle — including the stdout/stderr pipes a native
/// parent (`Command::output()`, `subprocess.PIPE`) waits on for EOF
/// while the daemon outlives this CLI.
#[cfg(windows)]
#[allow(unsafe_code)]
// The one audited FFI site in the crate (see lib.rs): each block below
// carries its own SAFETY note.
pub(crate) fn clear_stdio_inherit() -> io::Result<()> {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetStdHandle(nStdHandle: u32) -> *mut std::ffi::c_void;
        fn GetHandleInformation(hObject: *mut std::ffi::c_void, lpdwFlags: *mut u32) -> i32;
        fn SetHandleInformation(hObject: *mut std::ffi::c_void, dwMask: u32, dwFlags: u32) -> i32;
    }
    const HANDLE_FLAG_INHERIT: u32 = 0x0000_0001;
    // SAFETY: GetStdHandle is a read-only lookup of a process-owned
    // standard handle; the id is one of the three documented constants.
    let handles = [-10i32, -11, -12]
        .into_iter()
        .map(|id| unsafe { GetStdHandle(id as u32) });
    for handle in handles {
        if handle.is_null() {
            continue;
        }
        let mut flags = 0u32;
        // SAFETY: read-only query on a process-owned handle; the flags
        // pointer is a live local.
        if unsafe { GetHandleInformation(handle, &mut flags) } == 0 {
            continue;
        }
        if flags & HANDLE_FLAG_INHERIT == 0 {
            continue;
        }
        // SAFETY: flag-masking on the same process-owned handle; clearing
        // the inherit bit the caller just checked is set.
        if unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) } == 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn scratch() -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("relate-endpoint-{nanos}"));
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn stale_errors_match_herdr() {
        assert!(stale_connect_error(io::ErrorKind::ConnectionRefused));
        assert!(stale_connect_error(io::ErrorKind::NotFound));
        assert!(stale_connect_error(io::ErrorKind::TimedOut));
        assert!(!stale_connect_error(io::ErrorKind::PermissionDenied));
        assert!(!stale_connect_error(io::ErrorKind::AddrInUse));
    }

    #[test]
    fn remove_only_the_file_this_process_bound() {
        let dir = scratch();
        let ours = dir.join("ours.sock");
        let other = dir.join("other.sock");
        fs::write(&ours, b"first").unwrap();
        fs::write(&other, b"second").unwrap();
        let identity = socket_file_identity(&ours).unwrap();
        remove_socket_file_if_owned(&other, &identity).unwrap();
        assert!(other.exists(), "a different file must survive");
        remove_socket_file_if_owned(&ours, &identity).unwrap();
        assert!(!ours.exists());
        assert!(other.exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn marker_names_this_process() {
        let text = String::from_utf8(marker_bytes()).unwrap();
        assert!(text.starts_with(&format!("{}:", std::process::id())));
    }

    #[cfg(unix)]
    #[test]
    fn dead_socket_is_removed_and_a_live_one_is_kept() {
        use std::os::unix::net::UnixListener;

        let dir = scratch();
        let path = socket_path(&dir);
        let abandoned = UnixListener::bind(&path).unwrap();
        drop(abandoned);
        prepare_socket_path(&path).unwrap();
        assert!(!path.exists(), "a refused socket file is stale");

        let listener = bind_listener(&path).unwrap();
        let error = prepare_socket_path(&path).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AddrInUse);
        drop(listener);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn pid_file_is_removed_only_when_it_names_this_process() {
        let dir = scratch();
        let other = if std::process::id() == 1 { 2 } else { 1 };
        fs::write(pid_path(&dir), other.to_string()).unwrap();
        remove_pid_file_if_ours(&dir);
        assert_eq!(read_pid_file(&dir), Some(other));
        write_pid_file(&dir).unwrap();
        assert_eq!(read_pid_file(&dir), Some(std::process::id()));
        remove_pid_file_if_ours(&dir);
        assert_eq!(read_pid_file(&dir), None);
        let _ = fs::remove_dir_all(dir);
    }
}
