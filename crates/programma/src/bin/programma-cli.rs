//! programma-cli — scriptable front end for the GQ-4X programmer and capture tools.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use anyhow::{anyhow, bail, Context, Result};
use clap::{Parser, Subcommand};

use gq4x::capture;
use gq4x::chips::{format_size, Chip, ChipDb};
use gq4x::device::{HardwareProgrammer, Programmer};
use gq4x::firmware::FirmwareStore;
use gq4x::formats::{self, FileFormat};
use gq4x::fx2::FirmwareImage;
use gq4x::ops::{self, JobKind, Outcome, ProgramOptions};
use gq4x::sim::SimProgrammer;
use gq4x::transport::{hex_string, TraceLog};
use gq4x::usb;
use programma::{checksum, paths};

#[derive(Parser)]
#[command(version, about = "Command-line tool for the GQ-4X (GQ-4X4 / PRG-1121) universal programmer")]
struct Cli {
    /// Use the simulated programmer instead of hardware.
    #[arg(long, global = true)]
    sim: bool,
    /// Firmware to upload: a name from `firmware list` or a path to an Intel HEX file.
    #[arg(long, global = true)]
    firmware: Option<String>,
    /// Which programmer to use when several are connected (index from `list`).
    #[arg(long, global = true, default_value_t = 0)]
    device: usize,
    /// Print the USB protocol trace to stderr when done.
    #[arg(long, global = true)]
    trace: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// List connected programmers.
    List,
    /// Search the chip database.
    Chips { query: Option<String> },
    /// Connect and show programmer firmware version and serial number.
    Info,
    /// Read the chip ID (flash and SPI parts).
    Id {
        #[arg(short, long)]
        chip: String,
    },
    /// Read the chip into a file (format from the extension: .bin, .hex, .s19).
    Read {
        #[arg(short, long)]
        chip: String,
        #[arg(short, long)]
        output: PathBuf,
    },
    /// Program a file into the chip.
    Write {
        #[arg(short, long)]
        chip: String,
        file: PathBuf,
        /// Do not erase first.
        #[arg(long)]
        no_erase: bool,
        /// Do not verify afterwards.
        #[arg(long)]
        no_verify: bool,
        /// Blank check before programming.
        #[arg(long)]
        blank_check: bool,
    },
    /// Compare the chip with a file.
    Verify {
        #[arg(short, long)]
        chip: String,
        file: PathBuf,
    },
    /// Erase the chip.
    Erase {
        #[arg(short, long)]
        chip: String,
    },
    /// Check that the chip is blank.
    Blank {
        #[arg(short, long)]
        chip: String,
    },
    /// Send a raw command packet (hex bytes) and print the reply.
    Raw {
        bytes: Vec<String>,
        /// Do not wait for a reply.
        #[arg(long)]
        no_reply: bool,
    },
    /// Analyse USB captures of the vendor software.
    Capture {
        #[command(subcommand)]
        cmd: CaptureCmd,
    },
    /// Manage stored firmware images.
    Firmware {
        #[command(subcommand)]
        cmd: FirmwareCmd,
    },
    /// Print the udev rule that grants access to the programmer.
    UdevRule,
}

#[derive(Subcommand)]
enum CaptureCmd {
    /// Print every USB event in a capture.
    Dump {
        file: PathBuf,
        /// Include firmware upload control transfers.
        #[arg(long)]
        all: bool,
    },
    /// Extract firmware images uploaded in a capture.
    Extract {
        file: PathBuf,
        /// Write the images here as Intel HEX instead of importing them.
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum FirmwareCmd {
    /// List stored firmware images.
    List,
    /// Import an Intel HEX firmware file.
    Import { file: PathBuf },
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    if let Err(e) = run(Cli::parse()) {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

fn db() -> ChipDb {
    let (db, err) = ChipDb::load_with_user(Some(&paths::user_chips()));
    if let Some(e) = err {
        eprintln!("warning: {e}");
    }
    db
}

fn chip(name: &str) -> Result<Chip> {
    db().find(name).cloned().ok_or_else(|| anyhow!("unknown chip '{name}'; try `programma-cli chips {name}`"))
}

fn firmware_path(spec: &str) -> Result<PathBuf> {
    let p = Path::new(spec);
    if p.exists() {
        return Ok(p.to_path_buf());
    }
    let store = FirmwareStore::new(paths::firmware_dir());
    store
        .list()
        .into_iter()
        .find(|f| f.name == spec)
        .map(|f| f.path)
        .ok_or_else(|| anyhow!("no firmware named '{spec}' (see `programma-cli firmware list`)"))
}

fn connect(cli: &Cli, trace: &TraceLog) -> Result<Box<dyn Programmer>> {
    if cli.sim {
        return Ok(Box::new(SimProgrammer::new(trace.clone())));
    }
    let devices = usb::find_devices()?;
    let dev = devices.get(cli.device).ok_or_else(|| anyhow!("no GQ-4X programmer found on USB"))?;
    let fw = match &cli.firmware {
        Some(spec) => Some(FirmwareImage::load(&firmware_path(spec)?)?),
        None if !dev.firmware_running() => {
            bail!("the programmer has no firmware running; pass --firmware NAME (see `programma-cli firmware list`)")
        }
        None => None,
    };
    let p = HardwareProgrammer::open(dev, fw.as_ref(), trace.clone(), |stage, f| {
        eprint!("\r{stage}: {:>3.0}%", f * 100.0);
    })?;
    if fw.is_some() {
        eprintln!();
    }
    Ok(Box::new(p))
}

fn job(p: &mut dyn Programmer, chip: &Chip, kind: JobKind) -> Result<Outcome> {
    let cancel = AtomicBool::new(false);
    let mut last = String::new();
    let mut progress = |stage: &str, f: f32| {
        let line = format!("{stage}: {:>3.0}%", f * 100.0);
        if line != last {
            eprint!("\r{line}   ");
            last = line;
        }
    };
    let mut log = |m: String| eprintln!("\n{m}");
    let mut ctx = ops::Ctx { cancel: &cancel, progress: &mut progress, log: &mut log };
    let r = ops::run(p, chip, &kind, None, &mut ctx);
    eprintln!();
    Ok(r?)
}

fn load(path: &Path, chip: &Chip) -> Result<Vec<u8>> {
    let content = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let fmt = FileFormat::detect(path, &content);
    if fmt == FileFormat::Binary && content.len() > chip.size as usize {
        bail!("{} is {} bytes but {} holds {}", path.display(), content.len(), chip.name, chip.size);
    }
    Ok(formats::load_into(path, fmt, chip.size as usize, 0, 0xFF)?.0)
}

fn run(cli: Cli) -> Result<()> {
    let trace = TraceLog::default();
    trace.set_enabled(cli.trace);
    let r = run_cmd(&cli, &trace);
    if cli.trace {
        eprint!("{}", trace.to_text());
    }
    r
}

fn run_cmd(cli: &Cli, trace: &TraceLog) -> Result<()> {
    match &cli.cmd {
        Cmd::List => {
            let d = usb::find_devices()?;
            if d.is_empty() {
                println!("No GQ-4X programmer found (USB 04b4:8613).");
            }
            for (i, d) in d.iter().enumerate() {
                println!("[{i}] {}{}", d.label(), if d.firmware_running() { "" } else { " (needs firmware)" });
            }
        }
        Cmd::Chips { query } => {
            let db = db();
            for c in db.search(query.as_deref().unwrap_or(""), None) {
                println!(
                    "{:<14} {:<18} {:<26} {:>5}  {}",
                    c.name,
                    c.manufacturer,
                    c.family.label(),
                    format_size(c.size),
                    c.jedec_id.as_deref().unwrap_or("")
                );
            }
        }
        Cmd::Info => {
            let p = connect(cli, trace)?;
            let i = p.info();
            println!("Model:    {}\nFirmware: {}\nSerial:   {}", i.model, i.firmware, i.serial);
        }
        Cmd::Id { chip: c } => {
            let c = chip(c)?;
            let mut p = connect(cli, trace)?;
            if let Outcome::Id { id, matches } = job(p.as_mut(), &c, JobKind::ReadId)? {
                println!(
                    "ID: {}  ({})",
                    hex_string(&id),
                    if matches.is_empty() { "unknown".into() } else { matches.join(", ") }
                );
            }
        }
        Cmd::Read { chip: c, output } => {
            let c = chip(c)?;
            let mut p = connect(cli, trace)?;
            if let Outcome::Data(d) = job(p.as_mut(), &c, JobKind::Read)? {
                let fmt = FileFormat::detect(output, &[]);
                formats::save(output, fmt, &d, 0)?;
                println!(
                    "Read {} bytes to {} (sum16 0x{:04X}, CRC-32 0x{:08X})",
                    d.len(),
                    output.display(),
                    checksum::sum16(&d),
                    checksum::crc32(&d)
                );
            }
        }
        Cmd::Write { chip: c, file, no_erase, no_verify, blank_check } => {
            let c = chip(c)?;
            let data = load(file, &c)?;
            let mut p = connect(cli, trace)?;
            let options = ProgramOptions {
                erase_first: !no_erase,
                verify_after: !no_verify,
                blank_check_first: *blank_check,
                skip_ff_blocks: true,
            };
            if let Outcome::Done(m) = job(p.as_mut(), &c, JobKind::Program { data, options })? {
                println!("{m}");
            }
        }
        Cmd::Verify { chip: c, file } => {
            let c = chip(c)?;
            let expected = load(file, &c)?;
            let mut p = connect(cli, trace)?;
            job(p.as_mut(), &c, JobKind::Verify { expected })?;
            println!("Verify OK");
        }
        Cmd::Erase { chip: c } => {
            let c = chip(c)?;
            let mut p = connect(cli, trace)?;
            job(p.as_mut(), &c, JobKind::Erase)?;
            println!("Erased {}", c.name);
        }
        Cmd::Blank { chip: c } => {
            let c = chip(c)?;
            let mut p = connect(cli, trace)?;
            job(p.as_mut(), &c, JobKind::BlankCheck)?;
            println!("{} is blank", c.name);
        }
        Cmd::Raw { bytes, no_reply } => {
            let joined: String = bytes.join("").replace("0x", "");
            if !joined.len().is_multiple_of(2) || joined.is_empty() {
                bail!("give an even number of hex digits, e.g. `raw 02 00`");
            }
            let cmd: Vec<u8> = (0..joined.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&joined[i..i + 2], 16))
                .collect::<Result<_, _>>()
                .context("not valid hex")?;
            let mut p = connect(cli, trace)?;
            let r = p.raw(&cmd, !no_reply)?;
            if !no_reply {
                println!("{}", hex_string(&r));
            }
        }
        Cmd::Capture { cmd } => match cmd {
            CaptureCmd::Dump { file, all } => {
                let ev = capture::parse(&std::fs::read(file)?)?;
                for e in &ev {
                    if !all && matches!(e.kind, capture::EventKind::ControlOut { request: 0xA0, .. }) {
                        continue;
                    }
                    println!("{}", capture::describe(e));
                }
            }
            CaptureCmd::Extract { file, output } => {
                let ev = capture::parse(&std::fs::read(file)?)?;
                let fws = capture::extract_firmware(&ev);
                if fws.is_empty() {
                    bail!("no firmware uploads found; start the capture before the vendor software connects to the programmer");
                }
                let store = FirmwareStore::new(paths::firmware_dir());
                for (i, f) in fws.iter().enumerate() {
                    let name = format!("gq4x-fw{}-{}", i + 1, &f.image.digest()[..8]);
                    let path = match output {
                        Some(dir) => {
                            std::fs::create_dir_all(dir)?;
                            let p = dir.join(format!("{name}.hex"));
                            f.image.save(&p)?;
                            p
                        }
                        None => store.import(&f.image, &name)?,
                    };
                    println!(
                        "#{} frame {}: {} bytes, {} commands followed -> {}",
                        i + 1,
                        f.frame,
                        f.image.byte_count(),
                        f.commands_after,
                        path.display()
                    );
                }
            }
        },
        Cmd::Firmware { cmd } => {
            let store = FirmwareStore::new(paths::firmware_dir());
            match cmd {
                FirmwareCmd::List => {
                    let l = store.list();
                    if l.is_empty() {
                        println!("No firmware in {}", store.dir.display());
                    }
                    for f in l {
                        println!(
                            "{:<28} {:>6} bytes  sha256 {}  {}",
                            f.name,
                            f.bytes,
                            &f.digest[..16],
                            f.strings.join(" / ")
                        );
                    }
                }
                FirmwareCmd::Import { file } => println!("Imported to {}", store.import_file(file)?.display()),
            }
        }
        Cmd::UdevRule => print!("{}", paths::UDEV_RULE),
    }
    Ok(())
}
