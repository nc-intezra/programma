//! Storage for user-supplied GQ-4X4 firmware images.
//!
//! The application never ships the vendor's firmware. Users extract it from a
//! USB capture of their own copy of the vendor software (see [`crate::capture`])
//! and the images are kept in `$XDG_DATA_HOME/programma/firmware/`.

use std::path::{Path, PathBuf};

use crate::fx2::FirmwareImage;
use crate::Result;

#[derive(Debug, Clone)]
pub struct StoredFirmware {
    pub path: PathBuf,
    pub name: String,
    pub bytes: usize,
    pub digest: String,
    pub strings: Vec<String>,
}

pub struct FirmwareStore {
    pub dir: PathBuf,
}

impl FirmwareStore {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    pub fn list(&self) -> Vec<StoredFirmware> {
        let mut out = Vec::new();
        let Ok(rd) = std::fs::read_dir(&self.dir) else { return out };
        for e in rd.flatten() {
            let p = e.path();
            let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
            if !matches!(ext.as_str(), "hex" | "ihx") {
                continue;
            }
            if let Ok(img) = FirmwareImage::load(&p) {
                out.push(StoredFirmware {
                    name: p.file_stem().unwrap_or_default().to_string_lossy().into_owned(),
                    bytes: img.byte_count(),
                    digest: img.digest(),
                    strings: img.embedded_strings(),
                    path: p,
                });
            }
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    /// Copy an image into the store under `name` (as Intel HEX).
    pub fn import(&self, image: &FirmwareImage, name: &str) -> Result<PathBuf> {
        std::fs::create_dir_all(&self.dir)?;
        let safe: String =
            name.chars().map(|c| if c.is_ascii_alphanumeric() || "-_.".contains(c) { c } else { '_' }).collect();
        let path = self.dir.join(format!("{safe}.hex"));
        image.save(&path)?;
        Ok(path)
    }

    pub fn import_file(&self, src: &Path) -> Result<PathBuf> {
        let img = FirmwareImage::load(src)?;
        let name = src.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        self.import(&img, &name)
    }
}
