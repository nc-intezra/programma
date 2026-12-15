//! Checksums shown for the buffer.

/// 16-bit sum of all bytes (the figure most programmer software shows).
pub fn sum16(data: &[u8]) -> u16 {
    data.iter().fold(0u32, |a, &b| a.wrapping_add(b as u32)) as u16
}

/// CRC-32 (IEEE 802.3, as used by zip / `crc32`).
pub fn crc32(data: &[u8]) -> u32 {
    static TABLE: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    let t = TABLE.get_or_init(|| {
        let mut t = [0u32; 256];
        for (i, slot) in t.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            }
            *slot = c;
        }
        t
    });
    !data.iter().fold(!0u32, |c, &b| t[((c ^ b as u32) & 0xff) as usize] ^ (c >> 8))
}

#[cfg(test)]
mod tests {
    #[test]
    fn known_values() {
        assert_eq!(super::crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(super::sum16(&[0xff; 0x101]), 0xffff);
        assert_eq!(super::sum16(&[0xff; 0x102]), 0x00fe);
    }
}
