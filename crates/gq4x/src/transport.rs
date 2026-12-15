//! Raw USB transport abstraction and protocol tracing.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::Result;

/// The USB operations the programmer needs. Implemented by [`crate::usb::UsbTransport`]
/// for real hardware; tests use scripted transports.
pub trait Transport: Send {
    /// Vendor-type, device-recipient control OUT request.
    fn control_out(&mut self, request: u8, value: u16, index: u16, data: &[u8]) -> Result<()>;
    /// Write a command packet to the bulk OUT endpoint.
    fn bulk_out(&mut self, data: &[u8]) -> Result<()>;
    /// Read one packet (up to `max_len` bytes) from the bulk IN endpoint.
    fn bulk_in(&mut self, max_len: usize) -> Result<Vec<u8>>;
}

/// Direction / kind of a traced USB exchange.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TraceKind {
    ControlOut,
    BulkOut,
    BulkIn,
    Error,
    Note,
}

#[derive(Debug, Clone)]
pub struct TraceEntry {
    pub at_ms: u64,
    pub kind: TraceKind,
    /// For control transfers: (request, value, index).
    pub setup: Option<(u8, u16, u16)>,
    pub data: Vec<u8>,
    pub text: String,
}

/// Shared, bounded trace log. Cheap to clone; the GUI reads it while a worker
/// thread writes to it.
#[derive(Clone)]
pub struct TraceLog {
    inner: Arc<Mutex<TraceInner>>,
}

struct TraceInner {
    start: Instant,
    entries: std::collections::VecDeque<TraceEntry>,
    capacity: usize,
    enabled: bool,
    /// Bulk payloads longer than this are truncated in the log.
    max_payload: usize,
    total: u64,
}

impl Default for TraceLog {
    fn default() -> Self {
        Self::new(20_000)
    }
}

impl TraceLog {
    pub fn new(capacity: usize) -> Self {
        Self {
            inner: Arc::new(Mutex::new(TraceInner {
                start: Instant::now(),
                entries: Default::default(),
                capacity,
                enabled: true,
                max_payload: 256,
                total: 0,
            })),
        }
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.inner.lock().unwrap().enabled = enabled;
    }

    pub fn is_enabled(&self) -> bool {
        self.inner.lock().unwrap().enabled
    }

    pub fn push(&self, kind: TraceKind, setup: Option<(u8, u16, u16)>, data: &[u8], text: impl Into<String>) {
        let mut g = self.inner.lock().unwrap();
        if !g.enabled && kind != TraceKind::Error {
            return;
        }
        let at_ms = g.start.elapsed().as_millis() as u64;
        let keep = data.len().min(g.max_payload);
        let entry = TraceEntry { at_ms, kind, setup, data: data[..keep].to_vec(), text: text.into() };
        if g.entries.len() >= g.capacity {
            g.entries.pop_front();
        }
        g.entries.push_back(entry);
        g.total += 1;
    }

    pub fn note(&self, text: impl Into<String>) {
        self.push(TraceKind::Note, None, &[], text);
    }

    /// Total entries ever pushed (used by the GUI to detect changes).
    pub fn total(&self) -> u64 {
        self.inner.lock().unwrap().total
    }

    pub fn snapshot(&self) -> Vec<TraceEntry> {
        self.inner.lock().unwrap().entries.iter().cloned().collect()
    }

    pub fn clear(&self) {
        let mut g = self.inner.lock().unwrap();
        g.entries.clear();
        g.total += 1;
    }

    /// Render the whole log as text (for saving to a file).
    pub fn to_text(&self) -> String {
        let mut s = String::new();
        for e in self.snapshot() {
            s.push_str(&format_entry(&e));
            s.push('\n');
        }
        s
    }
}

pub fn format_entry(e: &TraceEntry) -> String {
    let dir = match e.kind {
        TraceKind::ControlOut => "CTRL>",
        TraceKind::BulkOut => "OUT >",
        TraceKind::BulkIn => "IN  <",
        TraceKind::Error => "ERR !",
        TraceKind::Note => "NOTE ",
    };
    let mut s = format!("{:>9.3}s {dir} ", e.at_ms as f64 / 1000.0);
    if let Some((req, val, idx)) = e.setup {
        s.push_str(&format!("req=0x{req:02x} val=0x{val:04x} idx=0x{idx:04x} "));
    }
    if !e.data.is_empty() {
        s.push_str(&format!("[{}] {}", e.data.len(), hex_string(&e.data)));
    }
    if !e.text.is_empty() {
        if !e.data.is_empty() {
            s.push_str("  ");
        }
        s.push_str(&e.text);
    }
    s
}

pub fn hex_string(data: &[u8]) -> String {
    let mut s = String::with_capacity(data.len() * 3);
    for (i, b) in data.iter().enumerate() {
        if i > 0 {
            s.push(' ');
        }
        s.push_str(&format!("{b:02x}"));
    }
    s
}

/// Wraps a transport and records every exchange in a [`TraceLog`].
pub struct Traced<T> {
    inner: T,
    log: TraceLog,
}

impl<T: Transport> Traced<T> {
    pub fn new(inner: T, log: TraceLog) -> Self {
        Self { inner, log }
    }
}

impl<T: Transport> Transport for Traced<T> {
    fn control_out(&mut self, request: u8, value: u16, index: u16, data: &[u8]) -> Result<()> {
        let r = self.inner.control_out(request, value, index, data);
        match &r {
            Ok(()) => self.log.push(TraceKind::ControlOut, Some((request, value, index)), data, ""),
            Err(e) => self.log.push(TraceKind::Error, Some((request, value, index)), data, e.to_string()),
        }
        r
    }

    fn bulk_out(&mut self, data: &[u8]) -> Result<()> {
        let r = self.inner.bulk_out(data);
        match &r {
            Ok(()) => self.log.push(TraceKind::BulkOut, None, data, crate::protocol::describe_command(data)),
            Err(e) => self.log.push(TraceKind::Error, None, data, format!("bulk out: {e}")),
        }
        r
    }

    fn bulk_in(&mut self, max_len: usize) -> Result<Vec<u8>> {
        let r = self.inner.bulk_in(max_len);
        match &r {
            Ok(d) => self.log.push(TraceKind::BulkIn, None, d, ""),
            Err(e) => self.log.push(TraceKind::Error, None, &[], format!("bulk in: {e}")),
        }
        r
    }
}

impl Transport for Box<dyn Transport> {
    fn control_out(&mut self, request: u8, value: u16, index: u16, data: &[u8]) -> Result<()> {
        (**self).control_out(request, value, index, data)
    }
    fn bulk_out(&mut self, data: &[u8]) -> Result<()> {
        (**self).bulk_out(data)
    }
    fn bulk_in(&mut self, max_len: usize) -> Result<Vec<u8>> {
        (**self).bulk_in(max_len)
    }
}
