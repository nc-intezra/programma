//! Intel HEX reader / writer (record types 00–05).

use super::Segment;
use crate::{Error, Result};

fn parse_hex(s: &str, line: usize) -> Result<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return Err(Error::Format(format!("line {line}: odd number of hex digits")));
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).map_err(|_| Error::Format(format!("line {line}: bad hex digit"))))
        .collect()
}

/// Parse Intel HEX text into merged segments, sorted by address.
pub fn parse(text: &str) -> Result<Vec<Segment>> {
    let mut segs: Vec<Segment> = Vec::new();
    let mut upper: u32 = 0;
    for (n, raw) in text.lines().enumerate() {
        let line = n + 1;
        let l = raw.trim();
        if l.is_empty() {
            continue;
        }
        let Some(body) = l.strip_prefix(':') else {
            return Err(Error::Format(format!("line {line}: record does not start with ':'")));
        };
        let bytes = parse_hex(body, line)?;
        if bytes.len() < 5 || bytes.len() != bytes[0] as usize + 5 {
            return Err(Error::Format(format!("line {line}: bad record length")));
        }
        let sum = bytes.iter().fold(0u8, |a, b| a.wrapping_add(*b));
        if sum != 0 {
            return Err(Error::Format(format!("line {line}: checksum mismatch")));
        }
        let len = bytes[0] as usize;
        let offset = u16::from_be_bytes([bytes[1], bytes[2]]) as u32;
        let data = &bytes[4..4 + len];
        match bytes[3] {
            0x00 => {
                let addr = upper.wrapping_add(offset);
                match segs.last_mut() {
                    Some(s) if s.addr as u64 + s.data.len() as u64 == addr as u64 => s.data.extend_from_slice(data),
                    _ => segs.push(Segment { addr, data: data.to_vec() }),
                }
            }
            0x01 => break,
            0x02 if len == 2 => upper = (u16::from_be_bytes([data[0], data[1]]) as u32) << 4,
            0x04 if len == 2 => upper = (u16::from_be_bytes([data[0], data[1]]) as u32) << 16,
            0x03 | 0x05 => {}
            t => return Err(Error::Format(format!("line {line}: unsupported record type {t:02X}"))),
        }
    }
    Ok(merge(segs))
}

/// Sort segments and join adjacent ones.
pub fn merge(mut segs: Vec<Segment>) -> Vec<Segment> {
    segs.sort_by_key(|s| s.addr);
    let mut out: Vec<Segment> = Vec::new();
    for s in segs {
        match out.last_mut() {
            Some(p) if p.addr as u64 + p.data.len() as u64 == s.addr as u64 => p.data.extend(s.data),
            _ => out.push(s),
        }
    }
    out
}

fn record(kind: u8, offset: u16, data: &[u8]) -> String {
    let mut bytes = vec![data.len() as u8, (offset >> 8) as u8, offset as u8, kind];
    bytes.extend_from_slice(data);
    let sum = bytes.iter().fold(0u8, |a, b| a.wrapping_add(*b));
    bytes.push(sum.wrapping_neg());
    let mut s = String::from(":");
    for b in bytes {
        s.push_str(&format!("{b:02X}"));
    }
    s.push('\n');
    s
}

/// Write segments as Intel HEX with 16-byte data records.
pub fn write(segs: &[Segment]) -> String {
    let mut out = String::new();
    let mut upper: Option<u16> = None;
    for s in segs {
        let mut addr = s.addr;
        let mut rest = &s.data[..];
        while !rest.is_empty() {
            let hi = (addr >> 16) as u16;
            if upper != Some(hi) && (hi != 0 || upper.is_some()) {
                out.push_str(&record(0x04, 0, &hi.to_be_bytes()));
            }
            upper = Some(hi);
            let room = 0x1_0000 - (addr & 0xffff);
            let n = rest.len().min(16).min(room as usize);
            out.push_str(&record(0x00, addr as u16, &rest[..n]));
            rest = &rest[n..];
            addr = addr.wrapping_add(n as u32);
        }
    }
    out.push_str(":00000001FF\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let segs = vec![
            Segment { addr: 0x0000, data: (0..40).collect() },
            Segment { addr: 0x1_FFF8, data: (0..20).collect() },
        ];
        let text = write(&segs);
        assert!(text.contains(":020000040001F9"));
        assert_eq!(parse(&text).unwrap(), segs);
    }

    #[test]
    fn known_record() {
        let s = parse(":0300300002337A1E\n:00000001FF\n").unwrap();
        assert_eq!(s, vec![Segment { addr: 0x30, data: vec![0x02, 0x33, 0x7a] }]);
    }

    #[test]
    fn bad_checksum() {
        assert!(parse(":0300300002337A1F\n").is_err());
    }
}
