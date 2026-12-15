//! A simulated programmer with realistic chip behaviour, so the whole
//! application can be used and tested without hardware.

use std::collections::HashMap;
use std::time::Duration;

use crate::chips::Chip;
use crate::device::{Op, Programmer, ProgrammerInfo, Support};
use crate::transport::{TraceKind, TraceLog};
use crate::{Error, Result};

/// The simulator supports everything a chip physically allows.
pub fn sim_support(chip: &Chip, op: Op) -> Support {
    match op {
        Op::Erase if !chip.family.electrically_erasable() => {
            Support::No("UV EPROMs are erased with ultraviolet light".into())
        }
        Op::ReadId if !chip.family.has_jedec_id() => Support::No("this chip family has no electronic ID".into()),
        _ => Support::Yes,
    }
}

pub struct SimProgrammer {
    /// Contents of each chip that has been "inserted", by name.
    memories: HashMap<String, Vec<u8>>,
    powered: Option<String>,
    /// Artificial delay per KiB, so progress bars move like on hardware.
    pub delay_per_kib: Duration,
    trace: TraceLog,
}

impl SimProgrammer {
    pub fn new(trace: TraceLog) -> Self {
        Self { memories: HashMap::new(), powered: None, delay_per_kib: Duration::from_micros(300), trace }
    }

    /// Fill the simulated chip with data (as if a pre-programmed part was inserted).
    pub fn insert(&mut self, chip: &Chip, data: Vec<u8>) {
        assert_eq!(data.len(), chip.size as usize);
        self.memories.insert(chip.name.clone(), data);
    }

    pub fn memory(&mut self, chip: &Chip) -> &mut Vec<u8> {
        self.memories.entry(chip.name.clone()).or_insert_with(|| vec![0xFF; chip.size as usize])
    }

    fn check(&self, chip: &Chip, addr: u32, len: usize) -> Result<()> {
        if self.powered.as_deref() != Some(chip.name.as_str()) {
            return Err(Error::Protocol("socket not powered (begin() not called)".into()));
        }
        if addr as u64 + len as u64 > chip.size as u64 {
            return Err(Error::Protocol(format!("address 0x{addr:X}+{len} beyond chip size")));
        }
        Ok(())
    }

    fn pause(&self, bytes: usize) {
        if !self.delay_per_kib.is_zero() {
            std::thread::sleep(self.delay_per_kib * (bytes as u32).div_ceil(1024));
        }
    }
}

impl Programmer for SimProgrammer {
    fn info(&self) -> ProgrammerInfo {
        ProgrammerInfo {
            model: "Simulated GQ-4X4".into(),
            firmware: "simulator".into(),
            serial: "SIM-0001".into(),
            simulated: true,
        }
    }

    fn support(&self, chip: &Chip, op: Op) -> Support {
        sim_support(chip, op)
    }

    fn begin(&mut self, chip: &Chip) -> Result<()> {
        self.trace.note(format!("[sim] VCC on, configured for {}", chip.name));
        self.powered = Some(chip.name.clone());
        self.memory(chip);
        Ok(())
    }

    fn end(&mut self) -> Result<()> {
        self.trace.note("[sim] VCC off");
        self.powered = None;
        Ok(())
    }

    fn max_block(&self, chip: &Chip) -> usize {
        (chip.page_size as usize).max(256)
    }

    fn read_id(&mut self, chip: &Chip) -> Result<Vec<u8>> {
        self.check(chip, 0, 0)?;
        chip.jedec_bytes().ok_or_else(|| Error::Unsupported("chip has no JEDEC id".into()))
    }

    fn read_block(&mut self, chip: &Chip, addr: u32, buf: &mut [u8]) -> Result<()> {
        self.check(chip, addr, buf.len())?;
        self.pause(buf.len());
        let mem = self.memory(chip);
        buf.copy_from_slice(&mem[addr as usize..addr as usize + buf.len()]);
        Ok(())
    }

    fn write_block(&mut self, chip: &Chip, addr: u32, data: &[u8]) -> Result<()> {
        self.check(chip, addr, data.len())?;
        self.pause(data.len() * 4);
        let clears_only = chip.family.program_clears_bits_only();
        let mem = self.memory(chip);
        for (m, d) in mem[addr as usize..].iter_mut().zip(data) {
            *m = if clears_only { *m & *d } else { *d };
        }
        Ok(())
    }

    fn erase_chip(&mut self, chip: &Chip) -> Result<()> {
        self.check(chip, 0, 0)?;
        if !chip.family.electrically_erasable() {
            return Err(Error::Unsupported("UV EPROMs cannot be erased electrically".into()));
        }
        self.pause(chip.size as usize / 8);
        self.memory(chip).fill(0xFF);
        Ok(())
    }

    fn raw(&mut self, cmd: &[u8], reply: bool) -> Result<Vec<u8>> {
        self.trace.push(TraceKind::BulkOut, None, cmd, crate::protocol::describe_command(cmd));
        let r = match cmd.first() {
            Some(0x02) => b"GQ-4x4 SIM\0".to_vec(),
            Some(0x18) => b"SIM-0001\0".to_vec(),
            _ => vec![0x00],
        };
        if reply {
            self.trace.push(TraceKind::BulkIn, None, &r, "");
            Ok(r)
        } else {
            Ok(Vec::new())
        }
    }
}
