//! Cypress EZ-USB FX2 RAM loader.
//!
//! The FX2 boot ROM implements vendor request `0xA0` ("firmware load"): `wValue`
//! is the RAM address and the data stage is written there. Writing `1` to the
//! CPUCS register (0xE600) holds the 8051 in reset; writing `0` starts it.

use std::path::Path;

use crate::formats::{self, Segment};
use crate::transport::Transport;
use crate::{Error, Result};

pub const REQ_FIRMWARE_LOAD: u8 = 0xA0;
pub const CPUCS: u16 = 0xE600;
/// Largest data stage we send per request (fxload uses the same limit).
pub const MAX_CHUNK: usize = 1023;

/// A firmware image: a set of RAM segments.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FirmwareImage {
    pub segments: Vec<Segment>,
}

impl FirmwareImage {
    pub fn from_segments(mut segments: Vec<Segment>) -> Result<Self> {
        segments.retain(|s| !s.data.is_empty());
        for s in &segments {
            let end = s.addr as u64 + s.data.len() as u64;
            if end > 0x1_0000 {
                return Err(Error::Firmware(format!(
                    "segment at 0x{:04x} (+{} bytes) is outside the FX2's 64 KiB address space",
                    s.addr,
                    s.data.len()
                )));
            }
        }
        Ok(Self { segments })
    }

    /// Load an Intel HEX (`.hex` / `.ihx`) firmware file.
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)?;
        Self::from_segments(formats::ihex::parse(&text)?)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        std::fs::write(path, formats::ihex::write(&self.segments))?;
        Ok(())
    }

    pub fn byte_count(&self) -> usize {
        self.segments.iter().map(|s| s.data.len()).sum()
    }

    /// SHA-256 of the segments, used to tell images apart.
    pub fn digest(&self) -> String {
        use sha2::{Digest, Sha256};
        let mut h = Sha256::new();
        for s in &self.segments {
            h.update(s.addr.to_le_bytes());
            h.update((s.data.len() as u32).to_le_bytes());
            h.update(&s.data);
        }
        h.finalize().iter().map(|b| format!("{b:02x}")).collect()
    }

    /// The USB product string embedded in the image's descriptors, if any.
    /// Used only to label images in the GUI.
    pub fn embedded_strings(&self) -> Vec<String> {
        let mut out = Vec::new();
        for s in &self.segments {
            let d = &s.data;
            let mut i = 0;
            while i + 2 < d.len() {
                // USB string descriptor: bLength, 0x03, UTF-16LE.
                let len = d[i] as usize;
                if d[i + 1] == 0x03 && len >= 6 && len.is_multiple_of(2) && i + len <= d.len() {
                    let units: Vec<u16> =
                        d[i + 2..i + len].chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
                    if units.iter().all(|&u| (0x20..0x7f).contains(&u)) {
                        out.push(String::from_utf16_lossy(&units).trim().to_string());
                        i += len;
                        continue;
                    }
                }
                i += 1;
            }
        }
        out
    }
}

/// Hold or release the 8051 core.
pub fn set_reset<T: Transport + ?Sized>(t: &mut T, hold: bool) -> Result<()> {
    t.control_out(REQ_FIRMWARE_LOAD, CPUCS, 0, &[hold as u8])
}

/// Upload `image` to the FX2 and start it. `progress` receives (bytes_done, total).
pub fn load<T: Transport + ?Sized>(
    t: &mut T,
    image: &FirmwareImage,
    mut progress: impl FnMut(usize, usize),
) -> Result<()> {
    let total = image.byte_count();
    let mut done = 0;
    set_reset(t, true)?;
    for seg in &image.segments {
        for (n, chunk) in seg.data.chunks(MAX_CHUNK).enumerate() {
            let addr = seg.addr + (n * MAX_CHUNK) as u32;
            t.control_out(REQ_FIRMWARE_LOAD, addr as u16, 0, chunk)?;
            done += chunk.len();
            progress(done, total);
        }
    }
    set_reset(t, false)
}
