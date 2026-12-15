//! Window icon drawn in code (a DIP chip in a ZIF socket), so no image decoder is needed.

use eframe::egui::IconData;

pub fn icon() -> IconData {
    const N: usize = 64;
    let mut rgba = vec![0u8; N * N * 4];
    let mut put = |x: usize, y: usize, c: [u8; 4]| {
        let i = (y * N + x) * 4;
        rgba[i..i + 4].copy_from_slice(&c);
    };
    let socket = [0x2b, 0x5d, 0x9e, 0xff];
    let chip = [0x22, 0x22, 0x26, 0xff];
    let pin = [0xd8, 0xd8, 0xdc, 0xff];
    let notch = [0x55, 0x55, 0x5c, 0xff];
    for y in 4..60 {
        for x in 6..58 {
            // rounded-ish socket
            let corner = !(8..=55).contains(&x) && !(6..=57).contains(&y);
            if !corner {
                put(x, y, socket);
            }
        }
    }
    for y in 10..54 {
        for x in 20..44 {
            put(x, y, chip);
        }
    }
    for y in 10..14 {
        for x in 29..35 {
            put(x, y, notch);
        }
    }
    for k in 0..8 {
        let y0 = 12 + k * 5;
        for y in y0..y0 + 3 {
            for x in 14..20 {
                put(x, y, pin);
            }
            for x in 44..50 {
                put(x, y, pin);
            }
        }
    }
    IconData { rgba, width: N as u32, height: N as u32 }
}
