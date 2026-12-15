//! The high-level programmer interface, and its hardware implementation.

use std::time::{Duration, Instant};

use crate::chips::{Chip, Family};
use crate::fx2::{self, FirmwareImage};
use crate::protocol::{Gq4x, PACKET};
use crate::transport::{TraceLog, Traced, Transport};
use crate::usb::{self, FoundDevice, UsbTransport};
use crate::{Error, Result};

/// The operations the GUI offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Op {
    ReadId,
    Read,
    Verify,
    BlankCheck,
    Erase,
    Program,
}

impl Op {
    pub fn label(self) -> &'static str {
        match self {
            Op::ReadId => "Read ID",
            Op::Read => "Read",
            Op::Verify => "Verify",
            Op::BlankCheck => "Blank check",
            Op::Erase => "Erase",
            Op::Program => "Program",
        }
    }
}

/// Whether a programmer can perform an operation on a chip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Support {
    Yes,
    /// Implemented from partial protocol knowledge; not yet confirmed on hardware.
    Experimental(String),
    No(String),
}

impl Support {
    pub fn allowed(&self) -> bool {
        !matches!(self, Support::No(_))
    }
}

#[derive(Debug, Clone, Default)]
pub struct ProgrammerInfo {
    pub model: String,
    pub firmware: String,
    pub serial: String,
    pub simulated: bool,
}

/// A connected (or simulated) programmer. Methods are called from a worker
/// thread; operations in [`crate::ops`] build on these primitives.
pub trait Programmer: Send {
    fn info(&self) -> ProgrammerInfo;
    fn support(&self, chip: &Chip, op: Op) -> Support;
    /// Power the socket and set it up for `chip`.
    fn begin(&mut self, chip: &Chip) -> Result<()>;
    /// Power the socket down. Always called after `begin`, even on error.
    fn end(&mut self) -> Result<()>;
    /// Largest block `read_block` / `write_block` accept.
    fn max_block(&self, chip: &Chip) -> usize;
    fn read_id(&mut self, chip: &Chip) -> Result<Vec<u8>>;
    fn read_block(&mut self, chip: &Chip, addr: u32, buf: &mut [u8]) -> Result<()>;
    fn write_block(&mut self, chip: &Chip, addr: u32, data: &[u8]) -> Result<()>;
    fn erase_chip(&mut self, chip: &Chip) -> Result<()>;
    /// Send a raw command packet and optionally read `reply_len` bytes back.
    fn raw(&mut self, cmd: &[u8], reply: bool) -> Result<Vec<u8>>;
}

const NEEDS_CAPTURE: &str =
    "not yet available on hardware: the GQ-4X4 command sequence for this has not been captured yet (see docs/reverse-engineering.md)";

/// What the real GQ-4X4 can do today, given the protocol knowledge we have.
pub fn hardware_support(chip: &Chip, op: Op) -> Support {
    match (chip.family, op) {
        (Family::Eprom27, Op::Read | Op::Verify | Op::BlankCheck) => Support::Experimental(
            "parallel read uses the READ (0x04) command seen in captures; the address mapping is unconfirmed".into(),
        ),
        (Family::Eprom27, Op::Erase) => Support::No("UV EPROMs are erased with ultraviolet light".into()),
        (_, Op::ReadId) if !chip.family.has_jedec_id() => Support::No("this chip family has no electronic ID".into()),
        _ => Support::No(NEEDS_CAPTURE.into()),
    }
}

/// Real hardware over USB.
pub struct HardwareProgrammer {
    gq: Gq4x<Traced<Box<dyn Transport>>>,
    trace: TraceLog,
    info: ProgrammerInfo,
}

impl HardwareProgrammer {
    /// Open a programmer. If `firmware` is given it is uploaded first (needed
    /// after every power-up); otherwise the firmware must already be running.
    pub fn open(
        found: &FoundDevice,
        firmware: Option<&FirmwareImage>,
        trace: TraceLog,
        mut progress: impl FnMut(&str, f32),
    ) -> Result<Self> {
        let transport: Box<dyn Transport> = Box::new(UsbTransport::open(found)?);
        let mut gq = Gq4x::new(Traced::new(transport, trace.clone()));

        if let Some(fw) = firmware {
            trace.note(format!("uploading firmware ({} bytes, sha256 {})", fw.byte_count(), &fw.digest()[..16]));
            fx2::load(&mut gq.t, fw, |done, total| progress("Uploading firmware", done as f32 / total.max(1) as f32))?;
            progress("Waiting for firmware to start", 1.0);
            // The firmware may re-enumerate; give it time, then reopen if needed.
            std::thread::sleep(Duration::from_millis(500));
            gq = Self::reconnect_after_upload(gq, found, &trace)?;
        }

        let version = gq.version().map_err(|e| match e {
            Error::Timeout | Error::Usb(_) => Error::NoFirmware,
            e => e,
        })?;
        let serial = gq.serial().unwrap_or_default();
        trace.note(format!("firmware '{version}', serial '{serial}'"));
        Ok(Self {
            gq,
            trace,
            info: ProgrammerInfo { model: "GQ-4X4 (PRG-1121)".into(), firmware: version, serial, simulated: false },
        })
    }

    fn reconnect_after_upload(
        mut gq: Gq4x<Traced<Box<dyn Transport>>>,
        found: &FoundDevice,
        trace: &TraceLog,
    ) -> Result<Gq4x<Traced<Box<dyn Transport>>>> {
        if gq.version().is_ok() {
            return Ok(gq);
        }
        trace.note("no answer on the old handle; waiting for re-enumeration");
        drop(gq);
        let deadline = Instant::now() + Duration::from_secs(6);
        loop {
            std::thread::sleep(Duration::from_millis(400));
            let candidates = usb::find_devices()?;
            let pick = candidates.iter().find(|d| d.bus == found.bus).or(candidates.first());
            if let Some(d) = pick {
                if let Ok(t) = UsbTransport::open(d) {
                    let mut g = Gq4x::new(Traced::new(Box::new(t) as Box<dyn Transport>, trace.clone()));
                    if g.version().is_ok() {
                        return Ok(g);
                    }
                }
            }
            if Instant::now() > deadline {
                return Err(Error::NoFirmware);
            }
        }
    }

    pub fn trace(&self) -> &TraceLog {
        &self.trace
    }
}

impl Programmer for HardwareProgrammer {
    fn info(&self) -> ProgrammerInfo {
        self.info.clone()
    }

    fn support(&self, chip: &Chip, op: Op) -> Support {
        hardware_support(chip, op)
    }

    fn begin(&mut self, chip: &Chip) -> Result<()> {
        self.trace.note(format!("begin {}", chip.name));
        self.gq.vcc(false)?;
        self.gq.vcc(true)?;
        self.gq.set_mode(0x00)
    }

    fn end(&mut self) -> Result<()> {
        self.gq.vcc(false)
    }

    fn max_block(&self, _chip: &Chip) -> usize {
        PACKET
    }

    fn read_id(&mut self, _chip: &Chip) -> Result<Vec<u8>> {
        Err(Error::Unsupported(NEEDS_CAPTURE.into()))
    }

    fn read_block(&mut self, chip: &Chip, addr: u32, buf: &mut [u8]) -> Result<()> {
        if chip.family != Family::Eprom27 {
            return Err(Error::Unsupported(NEEDS_CAPTURE.into()));
        }
        for (i, chunk) in buf.chunks_mut(PACKET).enumerate() {
            self.gq.read_block(addr + (i * PACKET) as u32, chunk)?;
        }
        Ok(())
    }

    fn write_block(&mut self, _chip: &Chip, _addr: u32, _data: &[u8]) -> Result<()> {
        Err(Error::Unsupported(NEEDS_CAPTURE.into()))
    }

    fn erase_chip(&mut self, _chip: &Chip) -> Result<()> {
        Err(Error::Unsupported(NEEDS_CAPTURE.into()))
    }

    fn raw(&mut self, cmd: &[u8], reply: bool) -> Result<Vec<u8>> {
        self.gq.t.bulk_out(cmd)?;
        if reply {
            self.gq.t.bulk_in(PACKET)
        } else {
            Ok(Vec::new())
        }
    }
}
