//! Buffer file formats: raw binary, Intel HEX and Motorola S-record.

pub mod ihex;
pub mod srec;

use std::path::Path;

use crate::{Error, Result};

/// A contiguous run of bytes at an address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    pub addr: u32,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileFormat {
    Binary,
    IntelHex,
    SRecord,
}

impl FileFormat {
    pub const ALL: [FileFormat; 3] = [FileFormat::Binary, FileFormat::IntelHex, FileFormat::SRecord];

    pub fn name(self) -> &'static str {
        match self {
            FileFormat::Binary => "Binary",
            FileFormat::IntelHex => "Intel HEX",
            FileFormat::SRecord => "Motorola S-record",
        }
    }

    pub fn extensions(self) -> &'static [&'static str] {
        match self {
            FileFormat::Binary => &["bin", "rom", "img"],
            FileFormat::IntelHex => &["hex", "ihx", "ihex"],
            FileFormat::SRecord => &["s19", "s28", "s37", "srec", "mot"],
        }
    }

    /// Guess from extension first, then content.
    pub fn detect(path: &Path, content: &[u8]) -> FileFormat {
        if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            let ext = ext.to_ascii_lowercase();
            for f in Self::ALL {
                if f.extensions().contains(&ext.as_str()) {
                    return f;
                }
            }
        }
        let head: Vec<u8> = content.iter().copied().skip_while(|b| b.is_ascii_whitespace()).take(2).collect();
        let printable = content.iter().take(4096).all(|b| b.is_ascii_graphic() || b.is_ascii_whitespace());
        match head.as_slice() {
            [b':', ..] if printable => FileFormat::IntelHex,
            [b'S', d] if printable && d.is_ascii_digit() => FileFormat::SRecord,
            _ => FileFormat::Binary,
        }
    }
}

/// Load a file into a flat image of `size` bytes (unused bytes = `fill`).
/// Binary files are loaded from offset 0; hex formats use their addresses minus
/// `base`. Returns the image and the number of bytes the file actually supplied.
pub fn load_into(path: &Path, format: FileFormat, size: usize, base: u32, fill: u8) -> Result<(Vec<u8>, usize)> {
    let content = std::fs::read(path)?;
    let mut image = vec![fill; size];
    let mut used = 0usize;
    match format {
        FileFormat::Binary => {
            let n = content.len().min(size);
            image[..n].copy_from_slice(&content[..n]);
            used = n;
            if content.len() > size {
                log::warn!("{} is {} bytes; truncated to {size}", path.display(), content.len());
            }
        }
        FileFormat::IntelHex | FileFormat::SRecord => {
            let text = String::from_utf8(content).map_err(|_| Error::Format("file is not text".into()))?;
            let segs = if format == FileFormat::IntelHex { ihex::parse(&text)? } else { srec::parse(&text)? };
            for s in segs {
                for (i, b) in s.data.iter().enumerate() {
                    let a = (s.addr as u64 + i as u64).checked_sub(base as u64);
                    match a {
                        Some(a) if (a as usize) < size => {
                            image[a as usize] = *b;
                            used += 1;
                        }
                        _ => {
                            return Err(Error::Format(format!(
                                "data at address 0x{:08X} is outside the buffer (0x{base:08X}..0x{:08X})",
                                s.addr as u64 + i as u64,
                                base as u64 + size as u64
                            )))
                        }
                    }
                }
            }
        }
    }
    Ok((image, used))
}

/// Save `data` to `path`.
pub fn save(path: &Path, format: FileFormat, data: &[u8], base: u32) -> Result<()> {
    let seg = [Segment { addr: base, data: data.to_vec() }];
    match format {
        FileFormat::Binary => std::fs::write(path, data)?,
        FileFormat::IntelHex => std::fs::write(path, ihex::write(&seg))?,
        FileFormat::SRecord => std::fs::write(path, srec::write(&seg))?,
    }
    Ok(())
}
