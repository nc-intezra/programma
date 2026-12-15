//! Chip database. Built-in entries live in `chips.toml` (compiled in); users
//! can add or override entries in `~/.config/programma/chips.toml`.

use std::path::Path;

use serde::{Deserialize, Deserializer, Serialize};

use crate::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, PartialOrd, Ord)]
#[serde(rename_all = "kebab-case")]
pub enum Family {
    /// 27-series UV EPROM / OTP (needs VPP, not electrically erasable).
    Eprom27,
    /// 28-series parallel EEPROM (byte / page write, no erase needed).
    Eeprom28,
    /// 29/39/49-series parallel flash (sector or chip erase, JEDEC id).
    Flash29,
    /// 25-series SPI NOR flash.
    Spi25,
    /// 24-series I²C EEPROM.
    I2c24,
    /// 93-series Microwire EEPROM.
    Microwire93,
}

impl Family {
    pub const ALL: [Family; 6] =
        [Family::Eprom27, Family::Eeprom28, Family::Flash29, Family::Spi25, Family::I2c24, Family::Microwire93];

    pub fn label(self) -> &'static str {
        match self {
            Family::Eprom27 => "EPROM (27xx)",
            Family::Eeprom28 => "Parallel EEPROM (28xx)",
            Family::Flash29 => "Parallel flash (29/39xx)",
            Family::Spi25 => "SPI flash (25xx)",
            Family::I2c24 => "I²C EEPROM (24xx)",
            Family::Microwire93 => "Microwire EEPROM (93xx)",
        }
    }

    /// Whether the chip can be erased by the programmer.
    pub fn electrically_erasable(self) -> bool {
        !matches!(self, Family::Eprom27)
    }

    /// Programming can only clear bits (1 → 0); an erase is needed to set them.
    pub fn program_clears_bits_only(self) -> bool {
        matches!(self, Family::Eprom27 | Family::Flash29 | Family::Spi25)
    }

    /// Whether an erase is required before programming new data.
    pub fn needs_erase_before_program(self) -> bool {
        matches!(self, Family::Flash29 | Family::Spi25)
    }

    pub fn has_jedec_id(self) -> bool {
        matches!(self, Family::Flash29 | Family::Spi25)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Chip {
    pub name: String,
    #[serde(default = "generic")]
    pub manufacturer: String,
    pub family: Family,
    /// Capacity in bytes. In TOML either an integer or a string like "32K" / "4M".
    #[serde(deserialize_with = "de_size", serialize_with = "ser_size")]
    pub size: u32,
    /// Program page size in bytes (1 = byte-at-a-time).
    #[serde(default = "one")]
    pub page_size: u32,
    /// Erase sector size in bytes, for flash.
    #[serde(default)]
    pub sector_size: Option<u32>,
    /// JEDEC manufacturer + device id as hex, e.g. "EF4019".
    #[serde(default)]
    pub jedec_id: Option<String>,
    /// Supply voltage.
    #[serde(default = "five")]
    pub vcc: f32,
    /// Programming voltage, for EPROMs.
    #[serde(default)]
    pub vpp: Option<f32>,
    #[serde(default)]
    pub package: String,
    /// Socket adapter needed with the GQ-4X4, if any.
    #[serde(default)]
    pub adapter: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
}

fn generic() -> String {
    "Generic".into()
}
fn one() -> u32 {
    1
}
fn five() -> f32 {
    5.0
}

pub fn parse_size(s: &str) -> Option<u32> {
    let s = s.trim();
    let (num, mul) = match s.chars().last()? {
        'k' | 'K' => (&s[..s.len() - 1], 1024),
        'm' | 'M' => (&s[..s.len() - 1], 1024 * 1024),
        _ => (s, 1),
    };
    let n: u32 =
        if let Some(h) = num.strip_prefix("0x") { u32::from_str_radix(h, 16).ok()? } else { num.parse().ok()? };
    n.checked_mul(mul)
}

fn de_size<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<u32, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum S {
        N(u32),
        T(String),
    }
    match S::deserialize(d)? {
        S::N(n) => Ok(n),
        S::T(t) => parse_size(&t).ok_or_else(|| serde::de::Error::custom(format!("bad size {t:?}"))),
    }
}

fn ser_size<S: serde::Serializer>(v: &u32, s: S) -> std::result::Result<S::Ok, S::Error> {
    s.serialize_str(&format_size(*v))
}

pub fn format_size(v: u32) -> String {
    if v >= 1024 * 1024 && v.is_multiple_of(1024 * 1024) {
        format!("{}M", v / (1024 * 1024))
    } else if v >= 1024 && v.is_multiple_of(1024) {
        format!("{}K", v / 1024)
    } else {
        v.to_string()
    }
}

impl Chip {
    /// Size in a human form: "32 KiB (256 Kbit)".
    pub fn size_label(&self) -> String {
        let kib = self.size as f64 / 1024.0;
        let bits = self.size as u64 * 8;
        let bit_label = if bits >= 1024 * 1024 {
            format!("{} Mbit", bits / (1024 * 1024))
        } else {
            format!("{} Kbit", bits / 1024)
        };
        if kib >= 1024.0 {
            format!("{} MiB ({bit_label})", kib / 1024.0)
        } else if self.size >= 1024 {
            format!("{kib} KiB ({bit_label})")
        } else {
            format!("{} bytes", self.size)
        }
    }

    pub fn jedec_bytes(&self) -> Option<Vec<u8>> {
        let h = self.jedec_id.as_deref()?;
        (0..h.len()).step_by(2).map(|i| u8::from_str_radix(h.get(i..i + 2)?, 16).ok()).collect()
    }

    /// SPI flash larger than 16 MiB needs 4-byte addressing.
    pub fn four_byte_address(&self) -> bool {
        self.family == Family::Spi25 && self.size > 16 * 1024 * 1024
    }

    pub fn blank_value(&self) -> u8 {
        0xFF
    }
}

#[derive(Deserialize, Serialize)]
struct ChipFile {
    #[serde(default, rename = "chip")]
    chips: Vec<Chip>,
}

#[derive(Debug, Clone, Default)]
pub struct ChipDb {
    chips: Vec<Chip>,
}

pub const BUILTIN_TOML: &str = include_str!("chips.toml");

impl ChipDb {
    pub fn builtin() -> Self {
        Self::from_toml(BUILTIN_TOML).expect("built-in chip database is valid")
    }

    pub fn from_toml(text: &str) -> Result<Self> {
        let f: ChipFile = toml::from_str(text).map_err(|e| Error::ChipDb(e.to_string()))?;
        Ok(Self { chips: f.chips })
    }

    /// Merge user entries; an entry with the same name replaces the built-in one.
    pub fn merge(&mut self, other: ChipDb) {
        for c in other.chips {
            if let Some(slot) = self.chips.iter_mut().find(|x| x.name.eq_ignore_ascii_case(&c.name)) {
                *slot = c;
            } else {
                self.chips.push(c);
            }
        }
    }

    /// Built-in database plus the user's file, if it exists.
    pub fn load_with_user(path: Option<&Path>) -> (Self, Option<Error>) {
        let mut db = Self::builtin();
        if let Some(p) = path.filter(|p| p.exists()) {
            match std::fs::read_to_string(p).map_err(Error::from).and_then(|t| Self::from_toml(&t)) {
                Ok(user) => db.merge(user),
                Err(e) => return (db, Some(Error::ChipDb(format!("{}: {e}", p.display())))),
            }
        }
        (db, None)
    }

    pub fn all(&self) -> &[Chip] {
        &self.chips
    }

    pub fn find(&self, name: &str) -> Option<&Chip> {
        self.chips.iter().find(|c| c.name.eq_ignore_ascii_case(name))
    }

    pub fn find_by_jedec(&self, id: &[u8]) -> Vec<&Chip> {
        self.chips.iter().filter(|c| c.jedec_bytes().is_some_and(|j| !j.is_empty() && id.starts_with(&j))).collect()
    }

    /// Case-insensitive substring search over name and manufacturer.
    pub fn search<'a>(&'a self, query: &str, family: Option<Family>) -> impl Iterator<Item = &'a Chip> + 'a {
        let q = query.trim().to_ascii_lowercase();
        self.chips.iter().filter(move |c| {
            family.is_none_or(|f| c.family == f)
                && (q.is_empty()
                    || c.name.to_ascii_lowercase().contains(&q)
                    || c.manufacturer.to_ascii_lowercase().contains(&q))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_parses_and_is_sane() {
        let db = ChipDb::builtin();
        assert!(db.all().len() > 40);
        let mut names = std::collections::HashSet::new();
        for c in db.all() {
            assert!(names.insert(c.name.to_ascii_lowercase()), "duplicate {}", c.name);
            assert!(c.size > 0 && c.size.is_power_of_two(), "{} size", c.name);
            assert!(c.page_size >= 1 && c.page_size <= c.size, "{} page", c.name);
            if let Some(s) = c.sector_size {
                assert!(c.size % s == 0, "{} sector", c.name);
            }
            if c.family == Family::Eprom27 {
                assert!(c.vpp.is_some(), "{} needs vpp", c.name);
            }
        }
        let w = db.find("w25q256").unwrap();
        assert_eq!(w.size, 32 * 1024 * 1024);
        assert!(w.four_byte_address());
        assert_eq!(db.find_by_jedec(&[0xEF, 0x40, 0x19])[0].name, "W25Q256");
    }

    #[test]
    fn sizes() {
        assert_eq!(parse_size("32K"), Some(32768));
        assert_eq!(parse_size("4M"), Some(4 << 20));
        assert_eq!(parse_size("0x100"), Some(256));
        assert_eq!(format_size(32768), "32K");
    }

    #[test]
    fn user_override() {
        let mut db = ChipDb::builtin();
        db.merge(
            ChipDb::from_toml("[[chip]]\nname = \"27C256\"\nfamily = \"eprom27\"\nsize = \"32K\"\nvpp = 13.0\n")
                .unwrap(),
        );
        assert_eq!(db.find("27c256").unwrap().vpp, Some(13.0));
    }
}
