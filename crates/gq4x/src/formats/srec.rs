//! Motorola S-record reader / writer (S0–S9).

use super::{ihex::merge, Segment};
use crate::{Error, Result};

pub fn parse(text: &str) -> Result<Vec<Segment>> {
    let mut segs = Vec::new();
    for (n, raw) in text.lines().enumerate() {
        let line = n + 1;
        let l = raw.trim();
        if l.is_empty() {
            continue;
        }
        let b = l.as_bytes();
        if b.len() < 4 || b[0] != b'S' {
            return Err(Error::Format(format!("line {line}: not an S-record")));
        }
        let kind = b[1];
        let hex = &l[2..];
        if hex.len() % 2 != 0 {
            return Err(Error::Format(format!("line {line}: odd number of hex digits")));
        }
        let bytes: Vec<u8> = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16))
            .collect::<std::result::Result<_, _>>()
            .map_err(|_| Error::Format(format!("line {line}: bad hex digit")))?;
        if bytes.is_empty() || bytes[0] as usize != bytes.len() - 1 {
            return Err(Error::Format(format!("line {line}: bad record length")));
        }
        let sum = bytes[..bytes.len() - 1].iter().fold(0u8, |a, x| a.wrapping_add(*x));
        if !sum != bytes[bytes.len() - 1] {
            return Err(Error::Format(format!("line {line}: checksum mismatch")));
        }
        let alen = match kind {
            b'1' => 2,
            b'2' => 3,
            b'3' => 4,
            b'0' | b'5' | b'6' | b'7' | b'8' | b'9' => continue,
            _ => return Err(Error::Format(format!("line {line}: unknown record type S{}", kind as char))),
        };
        if bytes.len() < 2 + alen {
            return Err(Error::Format(format!("line {line}: record too short")));
        }
        let addr = bytes[1..1 + alen].iter().fold(0u32, |a, x| (a << 8) | *x as u32);
        segs.push(Segment { addr, data: bytes[1 + alen..bytes.len() - 1].to_vec() });
    }
    Ok(merge(segs))
}

fn record(kind: u8, addr: u32, alen: usize, data: &[u8]) -> String {
    let mut bytes = vec![(alen + data.len() + 1) as u8];
    bytes.extend_from_slice(&addr.to_be_bytes()[4 - alen..]);
    bytes.extend_from_slice(data);
    let sum = !bytes.iter().fold(0u8, |a, x| a.wrapping_add(*x));
    let mut s = format!("S{}", kind as char);
    for b in bytes.iter().chain(std::iter::once(&sum)) {
        s.push_str(&format!("{b:02X}"));
    }
    s.push('\n');
    s
}

pub fn write(segs: &[Segment]) -> String {
    let max = segs.iter().map(|s| s.addr as u64 + s.data.len() as u64).max().unwrap_or(0);
    let (kind, term, alen) = if max <= 0x1_0000 {
        (b'1', b'9', 2)
    } else if max <= 0x100_0000 {
        (b'2', b'8', 3)
    } else {
        (b'3', b'7', 4)
    };
    let mut out = record(b'0', 0, 2, b"programma");
    for s in segs {
        for (i, chunk) in s.data.chunks(16).enumerate() {
            out.push_str(&record(kind, s.addr + (i * 16) as u32, alen, chunk));
        }
    }
    out.push_str(&record(term, 0, alen, &[]));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_sizes() {
        for base in [0u32, 0x2_0000, 0x100_0000] {
            let segs = vec![Segment { addr: base, data: (0..=255u8).collect() }];
            assert_eq!(parse(&write(&segs)).unwrap(), segs);
        }
    }

    #[test]
    fn known_record() {
        let s = parse("S1130000285F245F2212226A000424290008237C2A\n").unwrap();
        assert_eq!(s[0].addr, 0);
        assert_eq!(s[0].data.len(), 16);
        assert_eq!(s[0].data[0], 0x28);
    }
}
