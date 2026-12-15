//! The editable memory buffer shown in the hex view.

use std::path::PathBuf;

pub struct Buffer {
    pub data: Vec<u8>,
    /// One bit per byte: changed since the last load / read.
    dirty: Vec<u64>,
    /// File the buffer came from, or "read from <chip>".
    pub source: String,
    pub path: Option<PathBuf>,
    /// Bumped on every change, so derived values (checksums) can be cached.
    generation: u64,
    edited: bool,
}

impl Buffer {
    pub fn new(size: usize) -> Self {
        Self {
            data: vec![0xFF; size],
            dirty: vec![0; size.div_ceil(64)],
            source: "empty".into(),
            path: None,
            generation: 0,
            edited: false,
        }
    }

    pub fn len(&self) -> usize {
        self.data.len()
    }

    /// Replace the contents (after a read or file load); clears dirty marks.
    pub fn replace(&mut self, data: Vec<u8>, source: String, path: Option<PathBuf>) {
        self.dirty = vec![0; data.len().div_ceil(64)];
        self.data = data;
        self.source = source;
        self.path = path;
        self.edited = false;
        self.generation += 1;
    }

    /// Change the size (when a different chip is selected), keeping contents.
    pub fn resize(&mut self, size: usize) {
        self.data.resize(size, 0xFF);
        self.dirty.resize(size.div_ceil(64), 0);
        self.generation += 1;
    }

    pub fn set(&mut self, i: usize, v: u8) {
        if self.data[i] != v {
            self.data[i] = v;
            self.dirty[i / 64] |= 1 << (i % 64);
            self.edited = true;
            self.generation += 1;
        }
    }

    pub fn fill(&mut self, range: std::ops::Range<usize>, v: u8) {
        for i in range {
            self.set(i, v);
        }
    }

    pub fn is_dirty(&self, i: usize) -> bool {
        self.dirty.get(i / 64).is_some_and(|w| w & (1 << (i % 64)) != 0)
    }

    pub fn any_dirty(&self) -> bool {
        self.edited
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Copy `data` in at `start` (a partial read); marks nothing dirty.
    pub fn splice(&mut self, start: usize, data: &[u8]) {
        self.data[start..start + data.len()].copy_from_slice(data);
        self.generation += 1;
    }

    /// Index of the last byte that is not 0xFF, + 1.
    pub fn used_len(&self) -> usize {
        self.data.iter().rposition(|&b| b != 0xFF).map_or(0, |i| i + 1)
    }
}
