//! Commands understood by the GQ-4X4 firmware once it is running.
//!
//! All commands are single bulk OUT packets on endpoint 0x01 whose first byte is
//! an opcode; replies come back on bulk IN endpoint 0x81. The opcodes below are
//! the ones observed in public USB captures of the vendor software. Opcodes
//! marked *observed* have a known effect; the rest are named for where they
//! appear in captures so traces are easier to read.
//!
//! Everything here is a clean-room description of observed wire traffic. No
//! vendor code is included.

use crate::transport::Transport;
use crate::{Error, Result};

/// Bulk packet size of the device.
pub const PACKET: usize = 64;

pub mod op {
    /// Read block: `04 AAAAAAAA LLLLLLLL` (big-endian address and length);
    /// answered by `len` data bytes then a one-byte status (0x00 = OK). *Observed.*
    pub const READ: u8 = 0x04;
    /// Firmware version query: `02 00` → ASCII, e.g. "GQ-4x4 1.0". *Observed.*
    pub const VERSION: u8 = 0x02;
    /// Seen before reads with argument 0x00 (likely selects a read mode / bus width).
    pub const SET_MODE: u8 = 0x08;
    /// Seen after firmware upload with argument 0/1.
    pub const SETUP_0F: u8 = 0x0f;
    /// Seen with four 0x55 bytes during start-up (pin-driver test pattern).
    pub const PATTERN: u8 = 0x10;
    /// Polled during start-up; answers one byte (0xFF when idle). Likely over-current / status.
    pub const STATUS: u8 = 0x14;
    /// VCC off. *Observed.*
    pub const VCC_OFF: u8 = 0x15;
    /// VCC on. *Observed.*
    pub const VCC_ON: u8 = 0x16;
    pub const SETUP_17: u8 = 0x17;
    /// Serial number query: `18 00` → ASCII. *Observed.*
    pub const SERIAL: u8 = 0x18;
    pub const SETUP_19: u8 = 0x19;
    pub const SETUP_1A: u8 = 0x1a;
    /// Single-byte query seen at start-up (answer 0x12 0x34).
    pub const PING: u8 = 0x1b;
    /// Register read: `1c RR` → one byte. Seen at start-up.
    pub const REG_READ: u8 = 0x1c;
    /// Register write: `1d RR VV`. Seen at start-up.
    pub const REG_WRITE: u8 = 0x1d;
    pub const SETUP_42: u8 = 0x42;
    /// Pin / driver configuration (several forms; seen before each self test).
    pub const PIN_CONFIG: u8 = 0x56;
    /// Challenge (32 bytes) / response exchange seen at start-up.
    pub const CHALLENGE: u8 = 0x7a;
    pub const CHALLENGE_SETUP: u8 = 0x7b;
}

/// Human-readable label for a command packet, for the protocol trace.
pub fn describe_command(data: &[u8]) -> String {
    let Some(&opc) = data.first() else { return String::new() };
    let s = match opc {
        op::READ if data.len() >= 9 => {
            let a = u32::from_be_bytes([data[1], data[2], data[3], data[4]]);
            let l = u32::from_be_bytes([data[5], data[6], data[7], data[8]]);
            return format!("READ addr=0x{a:08X} len={l}");
        }
        op::VERSION => "VERSION?",
        op::SET_MODE => "SET_MODE",
        op::SETUP_0F => "SETUP_0F",
        op::PATTERN => "PIN_PATTERN",
        op::STATUS => "STATUS?",
        op::VCC_OFF => "VCC_OFF",
        op::VCC_ON => "VCC_ON",
        op::SERIAL => "SERIAL?",
        op::PING => "PING?",
        op::REG_READ => "REG_READ",
        op::REG_WRITE => "REG_WRITE",
        op::PIN_CONFIG => "PIN_CONFIG",
        op::CHALLENGE => "CHALLENGE",
        op::CHALLENGE_SETUP => "CHALLENGE_SETUP",
        _ => "",
    };
    s.to_string()
}

/// Thin typed wrapper over a [`Transport`] speaking the GQ command set.
pub struct Gq4x<T: Transport> {
    pub t: T,
}

impl<T: Transport> Gq4x<T> {
    pub fn new(t: T) -> Self {
        Self { t }
    }

    /// Send a command and read one reply packet.
    pub fn query(&mut self, cmd: &[u8]) -> Result<Vec<u8>> {
        self.t.bulk_out(cmd)?;
        self.t.bulk_in(PACKET)
    }

    fn ascii(reply: Vec<u8>) -> String {
        let end = reply.iter().position(|&b| b == 0).unwrap_or(reply.len());
        String::from_utf8_lossy(&reply[..end]).trim().to_string()
    }

    /// Firmware version string, e.g. "GQ-4x4 1.0".
    pub fn version(&mut self) -> Result<String> {
        let r = self.query(&[op::VERSION, 0x00])?;
        if r.is_empty() {
            return Err(Error::Protocol("empty version reply".into()));
        }
        Ok(Self::ascii(r))
    }

    pub fn serial(&mut self) -> Result<String> {
        Ok(Self::ascii(self.query(&[op::SERIAL, 0x00])?))
    }

    pub fn vcc(&mut self, on: bool) -> Result<()> {
        self.t.bulk_out(&[if on { op::VCC_ON } else { op::VCC_OFF }])
    }

    pub fn set_mode(&mut self, mode: u8) -> Result<()> {
        self.t.bulk_out(&[op::SET_MODE, mode])
    }

    /// Read `buf.len()` (≤ 64) bytes starting at the device address `addr`.
    pub fn read_block(&mut self, addr: u32, buf: &mut [u8]) -> Result<()> {
        assert!(buf.len() <= PACKET);
        let mut cmd = [0u8; 9];
        cmd[0] = op::READ;
        cmd[1..5].copy_from_slice(&addr.to_be_bytes());
        cmd[5..9].copy_from_slice(&(buf.len() as u32).to_be_bytes());
        self.t.bulk_out(&cmd)?;
        let mut got = 0;
        while got < buf.len() {
            let pkt = self.t.bulk_in(PACKET)?;
            if pkt.is_empty() {
                return Err(Error::Protocol("short read".into()));
            }
            let n = pkt.len().min(buf.len() - got);
            buf[got..got + n].copy_from_slice(&pkt[..n]);
            got += n;
            if n < pkt.len() {
                // Status byte arrived in the same packet.
                return Self::check_status(pkt[n]);
            }
        }
        let status = self.t.bulk_in(PACKET)?;
        Self::check_status(*status.first().unwrap_or(&0))
    }

    fn check_status(s: u8) -> Result<()> {
        if s == 0 {
            Ok(())
        } else {
            Err(Error::Protocol(format!("read status 0x{s:02x}")))
        }
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;
    use std::collections::VecDeque;

    /// Transport that records OUT packets and replays queued IN packets.
    #[derive(Default)]
    pub struct Script {
        pub out: Vec<Vec<u8>>,
        pub ctrl: Vec<(u8, u16, u16, Vec<u8>)>,
        pub replies: VecDeque<Vec<u8>>,
    }

    impl Transport for Script {
        fn control_out(&mut self, r: u8, v: u16, i: u16, d: &[u8]) -> Result<()> {
            self.ctrl.push((r, v, i, d.to_vec()));
            Ok(())
        }
        fn bulk_out(&mut self, d: &[u8]) -> Result<()> {
            self.out.push(d.to_vec());
            Ok(())
        }
        fn bulk_in(&mut self, _: usize) -> Result<Vec<u8>> {
            self.replies.pop_front().ok_or(Error::Timeout)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::Script;
    use super::*;

    #[test]
    fn read_matches_observed_wire_format() {
        let mut s = Script::default();
        s.replies.push_back(vec![0xAB; 64]);
        s.replies.push_back(vec![0x00]);
        let mut g = Gq4x::new(s);
        let mut buf = [0u8; 64];
        g.read_block(0x2040, &mut buf).unwrap();
        assert_eq!(g.t.out[0], vec![0x04, 0x00, 0x00, 0x20, 0x40, 0x00, 0x00, 0x00, 0x40]);
        assert!(buf.iter().all(|&b| b == 0xAB));
    }

    #[test]
    fn version_string() {
        let mut s = Script::default();
        s.replies.push_back(b"GQ-4x4 1.0\0".to_vec());
        let mut g = Gq4x::new(s);
        assert_eq!(g.version().unwrap(), "GQ-4x4 1.0");
        assert_eq!(g.t.out[0], vec![0x02, 0x00]);
    }

    #[test]
    fn read_error_status() {
        let mut s = Script::default();
        s.replies.push_back(vec![0; 16]);
        s.replies.push_back(vec![0x07]);
        let mut g = Gq4x::new(s);
        assert!(g.read_block(0, &mut [0u8; 16]).is_err());
    }
}
