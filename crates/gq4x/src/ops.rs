//! Read / verify / blank-check / erase / program, built on [`Programmer`].

use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::chips::Chip;
use crate::device::{Op, Programmer, Support};
use crate::{Error, Result};

#[derive(Debug, Clone)]
pub enum JobKind {
    ReadId,
    Read,
    Verify { expected: Vec<u8> },
    BlankCheck,
    Erase,
    Program { data: Vec<u8>, options: ProgramOptions },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ProgramOptions {
    /// Erase the chip first (when the chip supports it).
    pub erase_first: bool,
    /// Check the chip is blank before programming.
    pub blank_check_first: bool,
    /// Read back and compare afterwards.
    pub verify_after: bool,
    /// Skip blocks that are entirely 0xFF in the buffer.
    pub skip_ff_blocks: bool,
}

impl Default for ProgramOptions {
    fn default() -> Self {
        Self { erase_first: true, blank_check_first: false, verify_after: true, skip_ff_blocks: true }
    }
}

impl JobKind {
    pub fn op(&self) -> Op {
        match self {
            JobKind::ReadId => Op::ReadId,
            JobKind::Read => Op::Read,
            JobKind::Verify { .. } => Op::Verify,
            JobKind::BlankCheck => Op::BlankCheck,
            JobKind::Erase => Op::Erase,
            JobKind::Program { .. } => Op::Program,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Id { id: Vec<u8>, matches: Vec<String> },
    Data(Vec<u8>),
    Done(String),
}

/// Callbacks and cancellation for a running job.
pub struct Ctx<'a> {
    pub cancel: &'a AtomicBool,
    pub progress: &'a mut dyn FnMut(&str, f32),
    pub log: &'a mut dyn FnMut(String),
}

impl Ctx<'_> {
    fn check_cancel(&self) -> Result<()> {
        if self.cancel.load(Ordering::Relaxed) {
            Err(Error::Cancelled)
        } else {
            Ok(())
        }
    }
}

/// Run one job: powers the socket, performs it, always powers down.
pub fn run(
    p: &mut dyn Programmer,
    chip: &Chip,
    job: &JobKind,
    range: Option<Range<u32>>,
    ctx: &mut Ctx,
) -> Result<Outcome> {
    let range = range.unwrap_or(0..chip.size);
    if range.end > chip.size || range.start >= range.end {
        return Err(Error::Protocol(format!("invalid range 0x{:X}..0x{:X}", range.start, range.end)));
    }
    if let Support::No(why) = p.support(chip, job.op()) {
        return Err(Error::Unsupported(format!("{} is not available for {}: {why}", job.op().label(), chip.name)));
    }
    if let JobKind::Program { options, .. } = job {
        if options.erase_first {
            if let Support::No(why) = p.support(chip, Op::Erase) {
                if chip.family.electrically_erasable() {
                    return Err(Error::Unsupported(format!("erase before program is not available: {why}")));
                }
            }
        }
    }
    p.begin(chip)?;
    let r = run_inner(p, chip, job, range, ctx);
    let end = p.end();
    let out = r?;
    end?;
    Ok(out)
}

fn run_inner(p: &mut dyn Programmer, chip: &Chip, job: &JobKind, range: Range<u32>, ctx: &mut Ctx) -> Result<Outcome> {
    match job {
        JobKind::ReadId => {
            let id = p.read_id(chip)?;
            let db = crate::chips::ChipDb::builtin();
            let matches = db.find_by_jedec(&id).into_iter().map(|c| c.name.clone()).collect();
            Ok(Outcome::Id { id, matches })
        }
        JobKind::Read => Ok(Outcome::Data(read_range(p, chip, range, "Reading", ctx)?)),
        JobKind::Verify { expected } => {
            verify(p, chip, expected, range, ctx)?;
            Ok(Outcome::Done("Verify OK".into()))
        }
        JobKind::BlankCheck => {
            blank_check(p, chip, range, ctx)?;
            Ok(Outcome::Done("Chip is blank".into()))
        }
        JobKind::Erase => {
            (ctx.progress)("Erasing", 0.0);
            p.erase_chip(chip)?;
            (ctx.progress)("Erasing", 1.0);
            Ok(Outcome::Done("Erase complete".into()))
        }
        JobKind::Program { data, options } => {
            if data.len() < range.end as usize {
                return Err(Error::Protocol("buffer is smaller than the chip".into()));
            }
            if options.erase_first && chip.family.electrically_erasable() && p.support(chip, Op::Erase).allowed() {
                (ctx.log)("Erasing chip".into());
                (ctx.progress)("Erasing", 0.0);
                p.erase_chip(chip)?;
            }
            if options.blank_check_first {
                blank_check(p, chip, range.clone(), ctx)?;
            }
            let written = program(p, chip, data, range.clone(), options.skip_ff_blocks, ctx)?;
            (ctx.log)(format!("Programmed {written} bytes"));
            if options.verify_after {
                verify(p, chip, data, range, ctx)?;
                Ok(Outcome::Done(format!("Programmed and verified {written} bytes")))
            } else {
                Ok(Outcome::Done(format!("Programmed {written} bytes")))
            }
        }
    }
}

fn read_range(p: &mut dyn Programmer, chip: &Chip, range: Range<u32>, stage: &str, ctx: &mut Ctx) -> Result<Vec<u8>> {
    let total = (range.end - range.start) as usize;
    let block = p.max_block(chip).max(1);
    let mut out = vec![0u8; total];
    let mut done = 0;
    while done < total {
        ctx.check_cancel()?;
        let n = block.min(total - done);
        p.read_block(chip, range.start + done as u32, &mut out[done..done + n])?;
        done += n;
        (ctx.progress)(stage, done as f32 / total as f32);
    }
    Ok(out)
}

fn verify(p: &mut dyn Programmer, chip: &Chip, expected: &[u8], range: Range<u32>, ctx: &mut Ctx) -> Result<()> {
    if expected.len() < range.end as usize {
        return Err(Error::Protocol("buffer is smaller than the verify range".into()));
    }
    let got = read_range(p, chip, range.clone(), "Verifying", ctx)?;
    let exp = &expected[range.start as usize..range.end as usize];
    let mut first = None;
    let mut count = 0;
    for (i, (a, b)) in exp.iter().zip(&got).enumerate() {
        if a != b {
            count += 1;
            first.get_or_insert((i, *a, *b));
        }
    }
    match first {
        None => Ok(()),
        Some((i, e, a)) => Err(Error::VerifyFailed { addr: range.start + i as u32, expected: e, actual: a, count }),
    }
}

fn blank_check(p: &mut dyn Programmer, chip: &Chip, range: Range<u32>, ctx: &mut Ctx) -> Result<()> {
    let got = read_range(p, chip, range.clone(), "Blank check", ctx)?;
    let blank = chip.blank_value();
    match got.iter().position(|&b| b != blank) {
        None => Ok(()),
        Some(i) => Err(Error::NotBlank { addr: range.start + i as u32, value: got[i] }),
    }
}

/// Program `data[range]`, page-aligned. Returns bytes written.
fn program(
    p: &mut dyn Programmer,
    chip: &Chip,
    data: &[u8],
    range: Range<u32>,
    skip_ff: bool,
    ctx: &mut Ctx,
) -> Result<usize> {
    let page = chip.page_size.max(1) as usize;
    let max = p.max_block(chip).max(1);
    // Blocks never cross a page boundary; byte-write parts use the transport maximum.
    let block = if page > 1 { page.min(max) } else { max };
    let total = (range.end - range.start) as usize;
    let mut addr = range.start as usize;
    let mut written = 0;
    while addr < range.end as usize {
        ctx.check_cancel()?;
        let boundary = (addr / block + 1) * block;
        let end = boundary.min(range.end as usize);
        let chunk = &data[addr..end];
        if !(skip_ff && chunk.iter().all(|&b| b == 0xFF)) {
            p.write_block(chip, addr as u32, chunk)?;
            written += chunk.len();
        }
        addr = end;
        (ctx.progress)("Programming", (addr - range.start as usize) as f32 / total as f32);
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chips::ChipDb;
    use crate::sim::SimProgrammer;
    use crate::transport::TraceLog;

    fn ctx_run(p: &mut dyn Programmer, chip: &Chip, job: JobKind) -> Result<Outcome> {
        let cancel = AtomicBool::new(false);
        let mut prog = |_: &str, _: f32| {};
        let mut log = |_: String| {};
        let mut ctx = Ctx { cancel: &cancel, progress: &mut prog, log: &mut log };
        run(p, chip, &job, None, &mut ctx)
    }

    fn sim() -> SimProgrammer {
        let mut s = SimProgrammer::new(TraceLog::default());
        s.delay_per_kib = std::time::Duration::ZERO;
        s
    }

    #[test]
    fn spi_program_verify_roundtrip() {
        let db = ChipDb::builtin();
        let chip = db.find("W25Q16").unwrap();
        let mut s = sim();
        let data: Vec<u8> = (0..chip.size).map(|i| (i * 7 % 251) as u8).collect();
        let r = ctx_run(&mut s, chip, JobKind::Program { data: data.clone(), options: Default::default() }).unwrap();
        assert!(matches!(r, Outcome::Done(_)));
        assert_eq!(ctx_run(&mut s, chip, JobKind::Read).unwrap(), Outcome::Data(data));
        assert!(matches!(ctx_run(&mut s, chip, JobKind::BlankCheck), Err(Error::NotBlank { addr: 0, value: 0 })));
        ctx_run(&mut s, chip, JobKind::Erase).unwrap();
        ctx_run(&mut s, chip, JobKind::BlankCheck).unwrap();
    }

    #[test]
    fn program_without_erase_fails_verify_on_flash() {
        let db = ChipDb::builtin();
        let chip = db.find("SST39SF010A").unwrap();
        let mut s = sim();
        s.insert(chip, vec![0x00; chip.size as usize]);
        let opts = ProgramOptions { erase_first: false, ..Default::default() };
        let r = ctx_run(&mut s, chip, JobKind::Program { data: vec![0xA5; chip.size as usize], options: opts });
        assert!(matches!(r, Err(Error::VerifyFailed { addr: 0, expected: 0xA5, actual: 0x00, .. })));
    }

    #[test]
    fn eprom_cannot_be_erased_and_reads_id_is_refused() {
        let db = ChipDb::builtin();
        let chip = db.find("27C256").unwrap();
        let mut s = sim();
        assert!(matches!(ctx_run(&mut s, chip, JobKind::Erase), Err(Error::Unsupported(_))));
        assert!(matches!(ctx_run(&mut s, chip, JobKind::ReadId), Err(Error::Unsupported(_))));
        // Programming an EPROM with erase_first set still works (erase is skipped).
        let data = vec![0x12; chip.size as usize];
        ctx_run(&mut s, chip, JobKind::Program { data, options: Default::default() }).unwrap();
    }

    #[test]
    fn read_id_matches_database() {
        let db = ChipDb::builtin();
        let chip = db.find("W25Q256").unwrap();
        let mut s = sim();
        match ctx_run(&mut s, chip, JobKind::ReadId).unwrap() {
            Outcome::Id { id, matches } => {
                assert_eq!(id, vec![0xEF, 0x40, 0x19]);
                assert!(matches.contains(&"W25Q256".to_string()));
            }
            o => panic!("{o:?}"),
        }
    }

    #[test]
    fn cancel_stops_job_and_powers_down() {
        let db = ChipDb::builtin();
        let chip = db.find("W25Q16").unwrap();
        let mut s = sim();
        let cancel = AtomicBool::new(true);
        let mut prog = |_: &str, _: f32| {};
        let mut log = |_: String| {};
        let mut ctx = Ctx { cancel: &cancel, progress: &mut prog, log: &mut log };
        assert!(matches!(run(&mut s, chip, &JobKind::Read, None, &mut ctx), Err(Error::Cancelled)));
        // Socket is off again: a raw read_block without begin() fails.
        assert!(s.read_block(chip, 0, &mut [0u8; 4]).is_err());
    }

    #[test]
    fn partial_range_read() {
        let db = ChipDb::builtin();
        let chip = db.find("24C02").unwrap();
        let mut s = sim();
        s.insert(chip, (0..=255u8).collect());
        let cancel = AtomicBool::new(false);
        let mut prog = |_: &str, _: f32| {};
        let mut log = |_: String| {};
        let mut ctx = Ctx { cancel: &cancel, progress: &mut prog, log: &mut log };
        let r = run(&mut s, chip, &JobKind::Read, Some(16..32), &mut ctx).unwrap();
        assert_eq!(r, Outcome::Data((16..32u8).collect()));
    }
}
