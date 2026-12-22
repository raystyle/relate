//! Append-only spill files with a read-ahead window: rows are written once
//! during the pass and read back near-sequentially by the checkpoint dump,
//! so one syscall serves a megabyte of rows.

use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::sync::Mutex;

const WINDOW: usize = 1 << 20;

/// Read-ahead windows held, one per reading thread (modulo): concurrent
/// readers (the checkpoint's parallel file writers, ADR-0844) each keep
/// their own window instead of evicting one shared one on every read.
const SLOTS: usize = 64;

/// The window slot of the calling thread: threads take consecutive slots
/// in first-read order, so up to `SLOTS` readers never share one.
fn thread_slot() -> usize {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    thread_local! {
        static SLOT: usize = NEXT.fetch_add(1, Ordering::Relaxed) % SLOTS;
    }
    SLOT.with(|slot| *slot)
}

pub struct SpillWriter {
    out: BufWriter<File>,
    pos: u64,
}

impl SpillWriter {
    pub fn new() -> io::Result<Self> {
        Ok(Self {
            out: BufWriter::with_capacity(1 << 20, tempfile::tempfile()?),
            pos: 0,
        })
    }

    /// Append `bytes`, returning the offset they start at.
    pub fn append(&mut self, bytes: &[u8]) -> io::Result<u64> {
        let at = self.pos;
        self.out.write_all(bytes)?;
        self.pos += bytes.len() as u64;
        Ok(at)
    }

    pub fn finish(self) -> io::Result<SpillReader> {
        let file = self.out.into_inner().map_err(|e| e.into_error())?;
        Ok(SpillReader {
            file,
            cache: (0..SLOTS).map(|_| Mutex::new(Window::default())).collect(),
        })
    }
}

#[derive(Default)]
struct Window {
    start: u64,
    buf: Vec<u8>,
}

pub struct SpillReader {
    file: File,
    cache: Vec<Mutex<Window>>,
}

#[cfg(unix)]
fn read_at(file: &File, buf: &mut [u8], off: u64) -> io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(file, buf, off)
}

#[cfg(windows)]
fn read_at(file: &File, buf: &mut [u8], off: u64) -> io::Result<usize> {
    std::os::windows::fs::FileExt::seek_read(file, buf, off)
}

impl SpillReader {
    pub fn read(&self, off: u64, out: &mut [u8]) -> io::Result<()> {
        let mut w = self.cache[thread_slot()]
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let end = off + out.len() as u64;
        if !(off >= w.start && end <= w.start + w.buf.len() as u64) {
            let want = WINDOW.max(out.len());
            // Fill a taken buffer: a failed read leaves the cache empty (it
            // claims no bytes), never half-overwritten under the old range.
            let mut buf = std::mem::take(&mut w.buf);
            buf.resize(want, 0);
            let mut filled = 0;
            while filled < want {
                let n = read_at(&self.file, &mut buf[filled..], off + filled as u64)?;
                if n == 0 {
                    break;
                }
                filled += n;
            }
            buf.truncate(filled);
            w.buf = buf;
            w.start = off;
            if filled < out.len() {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "spill read past end",
                ));
            }
        }
        let from = (off - w.start) as usize;
        out.copy_from_slice(&w.buf[from..from + out.len()]);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_back_what_was_appended_across_windows() {
        let mut w = SpillWriter::new().unwrap();
        let big = vec![7u8; WINDOW + 10];
        let a = w.append(b"hello").unwrap();
        let b = w.append(&big).unwrap();
        let c = w.append(b"tail").unwrap();
        let r = w.finish().unwrap();
        let mut buf = [0u8; 4];
        r.read(c, &mut buf).unwrap();
        assert_eq!(&buf, b"tail");
        let mut five = [0u8; 5];
        r.read(a, &mut five).unwrap();
        assert_eq!(&five, b"hello");
        let mut mid = vec![0u8; big.len()];
        r.read(b, &mut mid).unwrap();
        assert_eq!(mid, big);
        assert!(r.read(c + 2, &mut [0u8; 9]).is_err());
        // a failed read leaves the cache consistent for the next one
        let mut again = [0u8; 5];
        r.read(a, &mut again).unwrap();
        assert_eq!(&again, b"hello");
    }
}
