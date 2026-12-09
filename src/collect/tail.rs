//! Incremental reader for append-only JSONL files (agent transcripts).
//! The first poll reads the whole file once; later polls read only new bytes.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

pub struct JsonlTail {
    pub path: PathBuf,
    offset: u64,
    buf: Vec<u8>,
}

pub enum Poll {
    /// Nothing new.
    Idle,
    /// New lines were delivered.
    Grew,
    /// The file shrank or was replaced: caller should reset its state;
    /// lines delivered in this call are from the start of the new file.
    Reset,
    Missing,
}

impl JsonlTail {
    pub fn new(path: PathBuf) -> Self {
        Self { path, offset: 0, buf: Vec::new() }
    }

    /// True (and rewinds) if the file was truncated or replaced since the last
    /// poll, so the caller can clear derived state before polling again.
    pub fn check_reset(&mut self) -> bool {
        match std::fs::metadata(&self.path) {
            Ok(m) if m.len() < self.offset => {
                self.offset = 0;
                true
            }
            _ => false,
        }
    }

    pub fn poll(&mut self, mut on_line: impl FnMut(&[u8])) -> Poll {
        let Ok(meta) = std::fs::metadata(&self.path) else {
            return Poll::Missing;
        };
        let len = meta.len();
        let mut result = Poll::Grew;
        if len < self.offset {
            self.offset = 0;
            result = Poll::Reset;
        }
        if len == self.offset {
            return if matches!(result, Poll::Reset) { result } else { Poll::Idle };
        }
        let Ok(mut f) = File::open(&self.path) else {
            return Poll::Missing;
        };
        if f.seek(SeekFrom::Start(self.offset)).is_err() {
            return Poll::Missing;
        }
        self.buf.clear();
        // Read whatever is there now; the file may still be growing.
        if f.take(len - self.offset).read_to_end(&mut self.buf).is_err() {
            return Poll::Missing;
        }
        // Only consume complete lines; a partial trailing line waits for next poll.
        let Some(last_nl) = memchr::memrchr(b'\n', &self.buf) else {
            return Poll::Idle;
        };
        for line in self.buf[..last_nl].split(|&b| b == b'\n') {
            if !line.is_empty() {
                on_line(line);
            }
        }
        self.offset += last_nl as u64 + 1;
        result
    }
}

/// Read the last `max` bytes of a file and yield complete lines newest-first
/// until `f` returns true.
pub fn scan_tail_rev(path: &Path, max: u64, mut f: impl FnMut(&[u8]) -> bool) {
    let Ok(mut file) = File::open(path) else { return };
    let Ok(len) = file.metadata().map(|m| m.len()) else { return };
    let start = len.saturating_sub(max);
    if file.seek(SeekFrom::Start(start)).is_err() {
        return;
    }
    let mut buf = Vec::with_capacity((len - start) as usize);
    if file.read_to_end(&mut buf).is_err() {
        return;
    }
    let mut lines: Vec<&[u8]> = buf.split(|&b| b == b'\n').collect();
    if start > 0 && !lines.is_empty() {
        lines.remove(0); // first line is probably cut
    }
    for line in lines.into_iter().rev() {
        if !line.is_empty() && f(line) {
            return;
        }
    }
}

#[inline]
pub fn contains(hay: &[u8], needle: &[u8]) -> bool {
    memchr::memmem::find(hay, needle).is_some()
}
