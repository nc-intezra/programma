//! The main window.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, RichText};
use egui_extras::{Column, TableBuilder};
use serde::{Deserialize, Serialize};

use gq4x::capture::{self, ExtractedFirmware, UsbEvent};
use gq4x::chips::{Chip, ChipDb, Family};
use gq4x::device::{Op, ProgrammerInfo, Support};
use gq4x::firmware::{FirmwareStore, StoredFirmware};
use gq4x::formats::{self, FileFormat};
use gq4x::ops::{JobKind, Outcome, ProgramOptions};
use gq4x::transport::{format_entry, hex_string, TraceKind, TraceLog};
use gq4x::usb::{self, FoundDevice};
use gq4x::Error;

use crate::buffer::Buffer;
use crate::hexview::HexView;
use crate::worker::{Event, Request, Worker};
use programma::{checksum, paths};

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct Settings {
    chip: Option<String>,
    options: ProgramOptions,
    firmware: Option<String>,
    always_upload_firmware: bool,
    last_dir: Option<PathBuf>,
    trace_enabled: bool,
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum Tab {
    Buffer,
    Log,
    Trace,
    Console,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Level {
    Info,
    Ok,
    Warn,
    Error,
}

struct LogLine {
    time: String,
    level: Level,
    text: String,
}

#[derive(Default)]
struct ChipPicker {
    open: bool,
    query: String,
    family: Option<Family>,
    selected: Option<String>,
}

#[derive(Default)]
struct CaptureWindow {
    open: bool,
    path: Option<PathBuf>,
    events: Vec<UsbEvent>,
    firmware: Vec<ExtractedFirmware>,
    error: Option<String>,
    bulk_only: bool,
}

#[derive(Default)]
struct Console {
    input: String,
    expect_reply: bool,
    history: Vec<String>,
}

/// What a pending file dialog is for.
#[derive(Clone, Copy)]
enum DialogFor {
    OpenBuffer,
    SaveBuffer,
    ImportFirmware,
    OpenCapture,
    SaveTrace,
    SaveCaptureText,
}

/// A file dialog request, built on the UI thread and shown on a worker thread.
struct DialogSpec {
    title: String,
    save: bool,
    file_name: Option<String>,
    filters: Vec<(String, Vec<String>)>,
}

impl DialogSpec {
    fn open(title: &str) -> Self {
        Self { title: title.into(), save: false, file_name: None, filters: Vec::new() }
    }

    fn save(title: &str, file_name: impl Into<String>) -> Self {
        Self { title: title.into(), save: true, file_name: Some(file_name.into()), filters: Vec::new() }
    }

    fn filter(mut self, name: &str, exts: &[&str]) -> Self {
        self.filters.push((name.into(), exts.iter().map(|e| e.to_string()).collect()));
        self
    }
}

enum Confirm {
    Erase,
    Program,
}

pub struct App {
    db: ChipDb,
    chip: Option<Chip>,
    buffer: Buffer,
    hex: HexView,
    worker: Worker,
    trace: TraceLog,
    connected: Option<ProgrammerInfo>,
    devices: Vec<FoundDevice>,
    device_idx: usize,
    scan_error: Option<String>,
    last_scan: Instant,
    store: FirmwareStore,
    firmwares: Vec<StoredFirmware>,
    settings: Settings,
    progress: Option<(String, f32)>,
    running: Option<String>,
    status: (Level, String),
    log: Vec<LogLine>,
    tab: Tab,
    picker: ChipPicker,
    capture: CaptureWindow,
    console: Console,
    confirm: Option<Confirm>,
    show_access: bool,
    show_about: bool,
    /// Range of the job in flight, so partial reads land in the right place.
    job_range: Option<std::ops::Range<u32>>,
    /// (buffer generation, used length, sum16, crc32)
    stats: (u64, usize, u16, u32),
    /// A file dialog that is open, and the channel its answer comes back on.
    dialog: Option<(DialogFor, std::sync::mpsc::Receiver<Option<PathBuf>>)>,
    ctx: egui::Context,
}

const SETTINGS_KEY: &str = "programma-settings";

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let settings: Settings = cc.storage.and_then(|s| eframe::get_value(s, SETTINGS_KEY)).unwrap_or_default();
        let trace = TraceLog::default();
        trace.set_enabled(settings.trace_enabled);
        let ctx = cc.egui_ctx.clone();
        let worker = Worker::spawn(trace.clone(), move || ctx.request_repaint());
        let (db, db_err) = ChipDb::load_with_user(Some(&paths::user_chips()));
        let store = FirmwareStore::new(paths::firmware_dir());
        let mut app = Self {
            chip: None,
            buffer: Buffer::new(0),
            hex: HexView::new(),
            worker,
            trace,
            connected: None,
            devices: Vec::new(),
            device_idx: 0,
            scan_error: None,
            last_scan: Instant::now() - Duration::from_secs(10),
            firmwares: store.list(),
            store,
            settings,
            progress: None,
            running: None,
            status: (Level::Info, "Ready".into()),
            log: Vec::new(),
            tab: Tab::Buffer,
            picker: ChipPicker::default(),
            capture: CaptureWindow { bulk_only: true, ..Default::default() },
            console: Console { expect_reply: true, ..Default::default() },
            confirm: None,
            show_access: false,
            show_about: false,
            job_range: None,
            stats: (u64::MAX, 0, 0, 0),
            dialog: None,
            ctx: cc.egui_ctx.clone(),
            db,
        };
        if let Some(e) = db_err {
            app.msg(Level::Warn, format!("User chip database not loaded: {e}"));
        }
        if let Some(name) = app.settings.chip.clone() {
            if let Some(c) = app.db.find(&name).cloned() {
                app.select_chip(c);
            }
        }
        app.scan();
        app.msg(Level::Info, format!("Firmware folder: {}", app.store.dir.display()));
        app
    }

    fn msg(&mut self, level: Level, text: impl Into<String>) {
        let text = text.into();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
        let (h, m, s) = ((now / 3600) % 24, (now / 60) % 60, now % 60);
        self.log.push(LogLine { time: format!("{h:02}:{m:02}:{s:02} UTC"), level, text: text.clone() });
        if self.log.len() > 5000 {
            self.log.drain(..1000);
        }
        if level != Level::Info || self.status.0 == Level::Info {
            self.status = (level, text);
        }
    }

    fn scan(&mut self) {
        self.last_scan = Instant::now();
        match usb::find_devices() {
            Ok(d) => {
                self.devices = d;
                self.scan_error = None;
                if self.device_idx >= self.devices.len() {
                    self.device_idx = 0;
                }
            }
            Err(e) => self.scan_error = Some(e.to_string()),
        }
    }

    pub fn select_chip_by_name(&mut self, name: &str) {
        match self.db.find(name).cloned() {
            Some(c) => self.select_chip(c),
            None => self.msg(Level::Error, format!("Unknown chip '{name}'")),
        }
    }

    pub fn connect_simulator(&mut self) {
        self.connect(true);
    }

    fn select_chip(&mut self, chip: Chip) {
        self.buffer.resize(chip.size as usize);
        self.settings.chip = Some(chip.name.clone());
        self.hex.mark = None;
        self.chip = Some(chip);
    }

    fn support(&self, op: Op) -> Support {
        let Some(chip) = &self.chip else { return Support::No("select a chip first".into()) };
        match &self.connected {
            None => Support::No("connect the programmer (or the simulator) first".into()),
            Some(info) if info.simulated => gq4x::sim::sim_support(chip, op),
            Some(_) => gq4x::device::hardware_support(chip, op),
        }
    }

    fn start_job(&mut self, kind: JobKind) {
        let Some(chip) = self.chip.clone() else { return };
        self.hex.mark = None;
        self.running = Some(kind.op().label().to_string());
        self.progress = Some((kind.op().label().to_string(), 0.0));
        self.job_range = None;
        self.msg(Level::Info, format!("{} {}…", kind.op().label(), chip.name));
        self.worker.send(Request::Job { chip, kind, range: None });
    }

    fn connect(&mut self, simulator: bool) {
        if simulator {
            self.worker.send(Request::ConnectSimulator);
            self.running = Some("Connect".into());
            return;
        }
        let Some(dev) = self.devices.get(self.device_idx).cloned() else {
            self.msg(Level::Error, "No GQ-4X programmer found on USB. Plug it in, then press Rescan.");
            return;
        };
        let needs_fw = self.settings.always_upload_firmware || !dev.firmware_running();
        let fw = if needs_fw {
            match self.selected_firmware() {
                Some(f) => Some(f.path.clone()),
                None => {
                    self.msg(
                        Level::Error,
                        "The programmer needs firmware but none is selected. Import one with Tools > Capture analysis or Tools > Import firmware file.",
                    );
                    return;
                }
            }
        } else {
            None
        };
        self.running = Some("Connect".into());
        self.progress = Some(("Connecting".into(), 0.0));
        self.msg(Level::Info, format!("Connecting to {}", dev.label()));
        self.worker.send(Request::ConnectHardware { device: dev, firmware: fw });
    }

    fn selected_firmware(&self) -> Option<&StoredFirmware> {
        let name = self.settings.firmware.as_ref()?;
        self.firmwares.iter().find(|f| &f.name == name)
    }

    fn poll_worker(&mut self) {
        while let Ok(ev) = self.worker.rx.try_recv() {
            match ev {
                Event::Connected(info) => {
                    self.finish();
                    self.msg(
                        Level::Ok,
                        format!("Connected: {} (firmware {}, serial {})", info.model, info.firmware, info.serial),
                    );
                    self.connected = Some(info);
                }
                Event::Disconnected => {
                    self.finish();
                    self.connected = None;
                    self.msg(Level::Info, "Disconnected");
                }
                Event::Failed(e) => {
                    self.finish();
                    self.msg(Level::Error, e);
                }
                Event::Progress { stage, fraction } => self.progress = Some((stage, fraction)),
                Event::Log(m) => self.msg(Level::Info, m),
                Event::RawReply(r) => {
                    self.finish();
                    match r {
                        Ok(d) if d.is_empty() => self.console.history.push("  (sent)".into()),
                        Ok(d) => self.console.history.push(format!("< [{}] {}", d.len(), hex_string(&d))),
                        Err(e) => self.console.history.push(format!("! {e}")),
                    }
                }
                Event::JobDone { op, result } => {
                    self.finish();
                    self.job_done(op, result);
                }
            }
        }
    }

    fn finish(&mut self) {
        self.worker.busy = false;
        self.running = None;
        self.progress = None;
    }

    fn job_done(&mut self, op: String, result: Result<Outcome, Error>) {
        let chip = self.chip.as_ref().map(|c| c.name.clone()).unwrap_or_default();
        match result {
            Ok(Outcome::Data(d)) => {
                let start = self.job_range.as_ref().map_or(0, |r| r.start as usize);
                if start == 0 && d.len() == self.buffer.len() {
                    self.buffer.replace(d, format!("read from {chip}"), None);
                } else {
                    self.buffer.splice(start, &d);
                }
                self.msg(
                    Level::Ok,
                    format!(
                        "{op} complete: {} bytes, checksum 0x{:04X}",
                        self.buffer.len(),
                        checksum::sum16(&self.buffer.data)
                    ),
                );
            }
            Ok(Outcome::Id { id, matches }) => {
                let m = if matches.is_empty() { "no match in the chip database".into() } else { matches.join(", ") };
                self.msg(Level::Ok, format!("Chip ID {} ({m})", hex_string(&id)));
            }
            Ok(Outcome::Done(text)) => self.msg(Level::Ok, text),
            Err(Error::Cancelled) => self.msg(Level::Warn, format!("{op} cancelled")),
            Err(e) => {
                if let Error::VerifyFailed { addr, .. } | Error::NotBlank { addr, .. } = &e {
                    let a = *addr as usize;
                    if a < self.buffer.len() {
                        self.hex.mark = Some(a);
                        self.hex.jump(a);
                        self.tab = Tab::Buffer;
                    }
                }
                self.msg(Level::Error, format!("{op} failed: {e}"));
            }
        }
    }

    // ---------------------------------------------------------------- files

    /// Show a file dialog without blocking the window. The dialog runs on its own
    /// thread (through the XDG desktop portal); the answer arrives in `poll_dialog`.
    /// Running it on the UI thread made GNOME report "programma is not responding".
    fn ask_file(&mut self, purpose: DialogFor, spec: DialogSpec) {
        if self.dialog.is_some() {
            return; // one dialog at a time
        }
        let dir = self.settings.last_dir.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = self.ctx.clone();
        let spawned = std::thread::Builder::new().name("file-dialog".into()).spawn(move || {
            let mut d = rfd::FileDialog::new().set_title(spec.title);
            if let Some(dir) = dir {
                d = d.set_directory(dir);
            }
            if let Some(name) = spec.file_name {
                d = d.set_file_name(name);
            }
            for (name, exts) in spec.filters {
                d = d.add_filter(name, &exts);
            }
            let r = if spec.save { d.save_file() } else { d.pick_file() };
            let _ = tx.send(r);
            ctx.request_repaint();
        });
        match spawned {
            Ok(_) => self.dialog = Some((purpose, rx)),
            Err(e) => self.msg(Level::Error, format!("Cannot open file dialog: {e}")),
        }
    }

    fn poll_dialog(&mut self) {
        let Some((_, rx)) = &self.dialog else { return };
        let path = match rx.try_recv() {
            Ok(p) => p,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => None,
        };
        let (purpose, _) = self.dialog.take().unwrap();
        let Some(path) = path else { return };
        self.remember_dir(&path);
        match purpose {
            DialogFor::OpenBuffer => self.load_file(&path),
            DialogFor::SaveBuffer => self.save_buffer_to(&path),
            DialogFor::ImportFirmware => self.import_firmware_from(&path),
            DialogFor::OpenCapture => self.load_capture(&path),
            DialogFor::SaveTrace => match std::fs::write(&path, self.trace.to_text()) {
                Ok(()) => self.msg(Level::Ok, format!("Trace saved to {}", path.display())),
                Err(e) => self.msg(Level::Error, format!("Save failed: {e}")),
            },
            DialogFor::SaveCaptureText => {
                let text: String = self.capture.events.iter().map(|e| capture::describe(e) + "\n").collect();
                match std::fs::write(&path, text) {
                    Ok(()) => self.msg(Level::Ok, format!("Capture listing saved to {}", path.display())),
                    Err(e) => self.msg(Level::Error, format!("Save failed: {e}")),
                }
            }
        }
    }

    fn remember_dir(&mut self, p: &Path) {
        self.settings.last_dir = p.parent().map(Path::to_path_buf);
    }

    fn open_file(&mut self) {
        self.ask_file(
            DialogFor::OpenBuffer,
            DialogSpec::open("Open file into buffer")
                .filter(
                    "All supported",
                    &["bin", "rom", "img", "hex", "ihx", "ihex", "s19", "s28", "s37", "srec", "mot"],
                )
                .filter("All files", &["*"]),
        );
    }

    pub fn load_file(&mut self, path: &Path) {
        let content = match std::fs::read(path) {
            Ok(c) => c,
            Err(e) => return self.msg(Level::Error, format!("Cannot read {}: {e}", path.display())),
        };
        let fmt = FileFormat::detect(path, &content);
        let size = match &self.chip {
            Some(c) => c.size as usize,
            None if fmt == FileFormat::Binary => content.len(),
            None => 0x1_0000,
        };
        match formats::load_into(path, fmt, size, 0, 0xFF) {
            Ok((data, used)) => {
                let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                self.buffer.replace(data, name.clone(), Some(path.to_path_buf()));
                self.hex.mark = None;
                let warn = if fmt == FileFormat::Binary && content.len() > size {
                    format!(" — file is {} bytes, only the first {size} were loaded", content.len())
                } else {
                    Default::default()
                };
                let lvl = if warn.is_empty() { Level::Ok } else { Level::Warn };
                self.msg(lvl, format!("Loaded {name} ({}, {used} bytes){warn}", fmt.name()));
            }
            Err(e) => self.msg(Level::Error, format!("Cannot load {}: {e}", path.display())),
        }
    }

    fn save_file(&mut self) {
        let default = self.chip.as_ref().map(|c| format!("{}.bin", c.name)).unwrap_or_else(|| "buffer.bin".into());
        self.ask_file(
            DialogFor::SaveBuffer,
            DialogSpec::save("Save buffer", default)
                .filter("Binary", &["bin"])
                .filter("Intel HEX", &["hex"])
                .filter("Motorola S-record", &["s19", "srec"]),
        );
    }

    fn save_buffer_to(&mut self, path: &Path) {
        let fmt = FileFormat::detect(path, &[]);
        match formats::save(path, fmt, &self.buffer.data, 0) {
            Ok(()) => self.msg(Level::Ok, format!("Saved {} ({})", path.display(), fmt.name())),
            Err(e) => self.msg(Level::Error, format!("Save failed: {e}")),
        }
    }

    fn import_firmware_file(&mut self) {
        self.ask_file(
            DialogFor::ImportFirmware,
            DialogSpec::open("Import firmware (Intel HEX)").filter("Intel HEX firmware", &["hex", "ihx"]),
        );
    }

    fn import_firmware_from(&mut self, path: &Path) {
        match self.store.import_file(path) {
            Ok(p) => {
                self.firmwares = self.store.list();
                let name = p.file_stem().unwrap_or_default().to_string_lossy().into_owned();
                self.settings.firmware = Some(name.clone());
                self.msg(Level::Ok, format!("Imported firmware '{name}'"));
            }
            Err(e) => self.msg(Level::Error, format!("Import failed: {e}")),
        }
    }

    fn open_capture(&mut self) {
        self.ask_file(
            DialogFor::OpenCapture,
            DialogSpec::open("Open USB capture").filter("USB capture", &["pcapng", "pcap"]).filter("All files", &["*"]),
        );
    }

    fn load_capture(&mut self, path: &Path) {
        self.capture.path = Some(path.to_path_buf());
        self.capture.error = None;
        match std::fs::read(path).map_err(Error::from).and_then(|d| capture::parse(&d)) {
            Ok(ev) => {
                self.capture.firmware = capture::extract_firmware(&ev);
                self.capture.events = ev;
            }
            Err(e) => {
                self.capture.events.clear();
                self.capture.firmware.clear();
                self.capture.error = Some(e.to_string());
            }
        }
    }

    // ---------------------------------------------------------------- UI

    fn menu(&mut self, ui: &mut egui::Ui) {
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("File", |ui| {
                if ui.button("Open…").clicked() {
                    self.open_file();
                }
                if ui.button("Save buffer as…").clicked() {
                    self.save_file();
                }
                ui.separator();
                if ui.button("Quit").clicked() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
            ui.menu_button("Device", |ui| {
                let busy = self.worker.busy;
                if ui.add_enabled(!busy, egui::Button::new("Connect programmer")).clicked() {
                    self.connect(false);
                }
                if ui.add_enabled(!busy, egui::Button::new("Use simulator")).clicked() {
                    self.connect(true);
                }
                if ui.add_enabled(!busy && self.connected.is_some(), egui::Button::new("Disconnect")).clicked() {
                    self.worker.send(Request::Disconnect);
                }
                ui.separator();
                if ui.button("Rescan USB").clicked() {
                    self.scan();
                }
            });
            ui.menu_button("Chip", |ui| {
                if ui.button("Select chip…").clicked() {
                    self.picker.open = true;
                }
                if ui.button("Open user chip list folder").clicked() {
                    let _ = std::fs::create_dir_all(paths::config_dir());
                    open_path(&paths::config_dir());
                }
            });
            ui.menu_button("Tools", |ui| {
                if ui.button("Capture analysis…").clicked() {
                    self.capture.open = true;
                }
                if ui.button("Import firmware file…").clicked() {
                    self.import_firmware_file();
                }
                if ui.button("Open firmware folder").clicked() {
                    let _ = std::fs::create_dir_all(&self.store.dir);
                    open_path(&self.store.dir);
                }
            });
            ui.menu_button("Help", |ui| {
                if ui.button("Device access (udev)").clicked() {
                    self.show_access = true;
                }
                if ui.button("About").clicked() {
                    self.show_about = true;
                }
            });
        });
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let chip_label = self.chip.as_ref().map_or("Select chip…".to_string(), |c| format!("Chip: {}", c.name));
            if ui.button(RichText::new(chip_label).strong()).clicked() {
                self.picker.open = true;
            }
            ui.separator();
            for op in [Op::ReadId, Op::Read, Op::Verify, Op::BlankCheck, Op::Erase, Op::Program] {
                let sup = self.support(op);
                let enabled = sup.allowed() && !self.worker.busy;
                let label = match sup {
                    Support::Experimental(_) => format!("{} (beta)", op.label()),
                    _ => op.label().to_string(),
                };
                let mut r = ui.add_enabled(enabled, egui::Button::new(label));
                r = match &sup {
                    Support::Yes => r,
                    Support::Experimental(why) => r.on_hover_text(format!("Experimental: {why}")),
                    Support::No(why) => r.on_disabled_hover_text(why.as_str()),
                };
                if r.clicked() {
                    match op {
                        Op::ReadId => self.start_job(JobKind::ReadId),
                        Op::Read => self.start_job(JobKind::Read),
                        Op::Verify => self.start_job(JobKind::Verify { expected: self.buffer.data.clone() }),
                        Op::BlankCheck => self.start_job(JobKind::BlankCheck),
                        Op::Erase => self.confirm = Some(Confirm::Erase),
                        Op::Program => self.confirm = Some(Confirm::Program),
                    }
                }
            }
        });
    }

    fn side_panel(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.heading("Programmer");
            match &self.connected {
                Some(info) => {
                    let color = if info.simulated {
                        Color32::from_rgb(0x3a, 0x8f, 0xd8)
                    } else {
                        Color32::from_rgb(0x2e, 0xa0, 0x43)
                    };
                    ui.label(RichText::new(format!("Connected: {}", info.model)).color(color).strong());
                    egui::Grid::new("pinfo").num_columns(2).show(ui, |ui| {
                        ui.label("Firmware");
                        ui.label(&info.firmware);
                        ui.end_row();
                        ui.label("Serial");
                        ui.label(&info.serial);
                        ui.end_row();
                    });
                    if ui.add_enabled(!self.worker.busy, egui::Button::new("Disconnect")).clicked() {
                        self.worker.send(Request::Disconnect);
                    }
                }
                None => {
                    ui.label(RichText::new("Not connected").weak());
                    if self.devices.is_empty() {
                        ui.label("No GQ-4X found on USB.");
                    } else {
                        let labels: Vec<String> = self.devices.iter().map(|d| d.label()).collect();
                        egui::ComboBox::from_id_salt("dev")
                            .width(230.0)
                            .selected_text(labels.get(self.device_idx).cloned().unwrap_or_default())
                            .show_ui(ui, |ui| {
                                for (i, l) in labels.iter().enumerate() {
                                    ui.selectable_value(&mut self.device_idx, i, l);
                                }
                            });
                    }
                    if let Some(e) = &self.scan_error {
                        ui.colored_label(Color32::from_rgb(0xd0, 0x30, 0x30), e);
                    }
                    ui.label("Firmware image");
                    let current = self.settings.firmware.clone().unwrap_or_else(|| "(none)".into());
                    egui::ComboBox::from_id_salt("fw").width(230.0).selected_text(current).show_ui(ui, |ui| {
                        for f in &self.firmwares {
                            let text = format!("{} — {} bytes", f.name, f.bytes);
                            ui.selectable_value(&mut self.settings.firmware, Some(f.name.clone()), text)
                                .on_hover_text(format!("sha256 {}\n{}", f.digest, f.strings.join(" / ")));
                        }
                    });
                    if self.firmwares.is_empty() {
                        ui.label(
                            RichText::new("No firmware imported yet. See Tools > Capture analysis.").small().weak(),
                        );
                    }
                    ui.checkbox(&mut self.settings.always_upload_firmware, "Upload firmware on every connect");
                    ui.horizontal(|ui| {
                        let busy = self.worker.busy;
                        if ui.add_enabled(!busy && !self.devices.is_empty(), egui::Button::new("Connect")).clicked() {
                            self.connect(false);
                        }
                        if ui
                            .add_enabled(!busy, egui::Button::new("Simulator"))
                            .on_hover_text("Use a simulated programmer to try the app without hardware")
                            .clicked()
                        {
                            self.connect(true);
                        }
                        if ui.button("Rescan").clicked() {
                            self.scan();
                        }
                    });
                }
            }

            ui.separator();
            ui.heading("Chip");
            match self.chip.clone() {
                None => {
                    if ui.button("Select chip…").clicked() {
                        self.picker.open = true;
                    }
                }
                Some(c) => {
                    egui::Grid::new("chip").num_columns(2).striped(true).show(ui, |ui| {
                        let mut row = |k: &str, v: String| {
                            ui.label(k);
                            ui.label(v);
                            ui.end_row();
                        };
                        row("Name", c.name.clone());
                        row("Maker", c.manufacturer.clone());
                        row("Type", c.family.label().into());
                        row("Size", c.size_label());
                        if c.page_size > 1 {
                            row("Page", format!("{} bytes", c.page_size));
                        }
                        if let Some(s) = c.sector_size {
                            row("Sector", format!("{s} bytes"));
                        }
                        if let Some(j) = &c.jedec_id {
                            row("JEDEC ID", j.clone());
                        }
                        row("VCC", format!("{} V", c.vcc));
                        if let Some(v) = c.vpp {
                            row("VPP", format!("{v} V"));
                        }
                        if !c.package.is_empty() {
                            row("Package", c.package.clone());
                        }
                        if let Some(a) = &c.adapter {
                            row("Adapter", a.clone());
                        }
                    });
                    if let Some(n) = &c.notes {
                        ui.label(RichText::new(n).small().italics());
                    }
                    if c.vcc < 4.0 {
                        ui.label(
                            RichText::new("3.3 V part: use a 3.3 V adapter, never a 5 V socket position.")
                                .small()
                                .color(Color32::from_rgb(0xE0, 0x8A, 0x00)),
                        );
                    }
                }
            }

            ui.separator();
            ui.heading("Program options");
            let o = &mut self.settings.options;
            ui.checkbox(&mut o.erase_first, "Erase before programming");
            ui.checkbox(&mut o.blank_check_first, "Blank check before programming");
            ui.checkbox(&mut o.verify_after, "Verify after programming");
            ui.checkbox(&mut o.skip_ff_blocks, "Skip blocks that are all FF");

            ui.separator();
            ui.heading("Buffer");
            if self.stats.0 != self.buffer.generation() {
                let d = &self.buffer.data;
                self.stats = (self.buffer.generation(), self.buffer.used_len(), checksum::sum16(d), checksum::crc32(d));
            }
            let (_, used, sum, crc) = self.stats;
            egui::Grid::new("buf").num_columns(2).show(ui, |ui| {
                ui.label("Source");
                ui.label(&self.buffer.source);
                ui.end_row();
                ui.label("Size");
                ui.label(format!("{} bytes (0x{:X})", self.buffer.len(), self.buffer.len()));
                ui.end_row();
                ui.label("Used");
                ui.label(format!("0x{used:X}"));
                ui.end_row();
                ui.label("Sum16");
                ui.monospace(format!("0x{sum:04X}"));
                ui.end_row();
                ui.label("CRC-32");
                ui.monospace(format!("0x{crc:08X}"));
                ui.end_row();
                if self.buffer.any_dirty() {
                    ui.label("");
                    ui.label(RichText::new("edited").color(Color32::from_rgb(0xE0, 0x8A, 0x00)));
                    ui.end_row();
                }
            });
            ui.horizontal(|ui| {
                if ui.button("Open file…").clicked() {
                    self.open_file();
                }
                if ui.button("Save…").clicked() {
                    self.save_file();
                }
            });
        });
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if let Some((stage, f)) = &self.progress {
                ui.add(
                    egui::ProgressBar::new(*f)
                        .desired_width(260.0)
                        .show_percentage()
                        .text(format!("{stage} {:.0}%", f * 100.0)),
                );
                if self.running.is_some() && ui.button("Cancel").clicked() {
                    self.worker.cancel();
                }
                ui.separator();
            } else if let Some(r) = &self.running {
                ui.spinner();
                ui.label(r);
                ui.separator();
            }
            if self.dialog.is_some() {
                ui.label(RichText::new("Waiting for the file dialog…").weak());
                ui.separator();
            }
            let (lvl, text) = &self.status;
            ui.label(RichText::new(text).color(level_color(*lvl, ui)));
        });
    }

    fn central(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.tab, Tab::Buffer, "Buffer");
            ui.selectable_value(&mut self.tab, Tab::Log, "Log");
            ui.selectable_value(&mut self.tab, Tab::Trace, "Protocol trace");
            ui.selectable_value(&mut self.tab, Tab::Console, "Command console");
        });
        ui.separator();
        match self.tab {
            Tab::Buffer => {
                self.hex.toolbar(ui, &mut self.buffer);
                ui.separator();
                self.hex.ui(ui, &mut self.buffer);
            }
            Tab::Log => {
                if ui.button("Clear").clicked() {
                    self.log.clear();
                }
                egui::ScrollArea::vertical().stick_to_bottom(true).auto_shrink([false, false]).show(ui, |ui| {
                    for l in &self.log {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new(&l.time).weak().monospace());
                            ui.label(RichText::new(&l.text).color(level_color(l.level, ui)));
                        });
                    }
                });
            }
            Tab::Trace => self.trace_tab(ui),
            Tab::Console => self.console_tab(ui),
        }
    }

    fn trace_tab(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if ui.checkbox(&mut self.settings.trace_enabled, "Record USB traffic").changed() {
                self.trace.set_enabled(self.settings.trace_enabled);
            }
            if ui.button("Clear").clicked() {
                self.trace.clear();
            }
            if ui.button("Save as text…").clicked() {
                self.ask_file(DialogFor::SaveTrace, DialogSpec::save("Save protocol trace", "gq4x-trace.txt"));
            }
        });
        let entries = self.trace.snapshot();
        let row_h = ui.text_style_height(&egui::TextStyle::Monospace);
        egui::ScrollArea::both().stick_to_bottom(true).auto_shrink([false, false]).show_rows(
            ui,
            row_h,
            entries.len(),
            |ui, range| {
                for e in &entries[range] {
                    let color = match e.kind {
                        TraceKind::BulkOut | TraceKind::ControlOut => ui.visuals().text_color(),
                        TraceKind::BulkIn => Color32::from_rgb(0x3a, 0x8f, 0xd8),
                        TraceKind::Error => Color32::from_rgb(0xd0, 0x30, 0x30),
                        TraceKind::Note => ui.visuals().weak_text_color(),
                    };
                    ui.label(RichText::new(format_entry(e)).monospace().color(color));
                }
            },
        );
    }

    fn console_tab(&mut self, ui: &mut egui::Ui) {
        ui.label(
            RichText::new(
                "Sends raw command packets to the programmer's bulk endpoint. For protocol work only: a wrong command can apply programming voltage to the socket. Remove the chip first.",
            )
            .color(Color32::from_rgb(0xE0, 0x8A, 0x00)),
        );
        ui.horizontal(|ui| {
            ui.label("Hex bytes");
            let r = ui.add(
                egui::TextEdit::singleline(&mut self.console.input)
                    .desired_width(320.0)
                    .hint_text("02 00")
                    .font(egui::TextStyle::Monospace),
            );
            ui.checkbox(&mut self.console.expect_reply, "Read reply");
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let can = self.connected.is_some() && !self.worker.busy;
            if (ui.add_enabled(can, egui::Button::new("Send")).clicked() || (enter && can))
                && !self.console.input.trim().is_empty()
            {
                match parse_hex_bytes(&self.console.input) {
                    Some(bytes) => {
                        self.console.history.push(format!(
                            "> {}  {}",
                            hex_string(&bytes),
                            gq4x::protocol::describe_command(&bytes)
                        ));
                        self.running = Some("Command".into());
                        self.worker.send(Request::Raw { cmd: bytes, reply: self.console.expect_reply });
                    }
                    None => self.console.history.push("! not valid hex".into()),
                }
            }
        });
        egui::ScrollArea::vertical().stick_to_bottom(true).auto_shrink([false, false]).show(ui, |ui| {
            for h in &self.console.history {
                ui.monospace(h);
            }
        });
    }

    fn chip_picker(&mut self, ctx: &egui::Context) {
        if !self.picker.open {
            return;
        }
        let mut open = true;
        let mut chosen: Option<Chip> = None;
        egui::Window::new("Select chip").open(&mut open).default_size([640.0, 480.0]).show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label("Search");
                ui.add(
                    egui::TextEdit::singleline(&mut self.picker.query)
                        .desired_width(200.0)
                        .hint_text("e.g. W25Q256, 27C512"),
                )
                .request_focus();
                egui::ComboBox::from_id_salt("fam")
                    .selected_text(self.picker.family.map_or("All types", |f| f.label()))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.picker.family, None, "All types");
                        for f in Family::ALL {
                            ui.selectable_value(&mut self.picker.family, Some(f), f.label());
                        }
                    });
            });
            let chips: Vec<Chip> = self.db.search(&self.picker.query, self.picker.family).cloned().collect();
            ui.label(RichText::new(format!("{} chips", chips.len())).weak());
            let mut double = None;
            TableBuilder::new(ui)
                .striped(true)
                .sense(egui::Sense::click())
                .max_scroll_height(360.0)
                .column(Column::auto().at_least(120.0))
                .column(Column::auto().at_least(120.0))
                .column(Column::auto().at_least(150.0))
                .column(Column::auto().at_least(70.0))
                .column(Column::remainder())
                .header(20.0, |mut h| {
                    for t in ["Name", "Manufacturer", "Type", "Size", "Package"] {
                        h.col(|ui| {
                            ui.strong(t);
                        });
                    }
                })
                .body(|body| {
                    body.rows(20.0, chips.len(), |mut row| {
                        let c = &chips[row.index()];
                        row.set_selected(self.picker.selected.as_deref() == Some(c.name.as_str()));
                        row.col(|ui| {
                            ui.label(&c.name);
                        });
                        row.col(|ui| {
                            ui.label(&c.manufacturer);
                        });
                        row.col(|ui| {
                            ui.label(c.family.label());
                        });
                        row.col(|ui| {
                            ui.label(gq4x::chips::format_size(c.size));
                        });
                        row.col(|ui| {
                            ui.label(&c.package);
                        });
                        let r = row.response();
                        if r.clicked() {
                            self.picker.selected = Some(c.name.clone());
                        }
                        if r.double_clicked() {
                            double = Some(c.clone());
                        }
                    });
                });
            ui.separator();
            ui.horizontal(|ui| {
                let sel = self.picker.selected.as_ref().and_then(|n| self.db.find(n)).cloned();
                if ui.add_enabled(sel.is_some(), egui::Button::new("Select")).clicked() {
                    chosen = sel;
                }
                if ui.input(|i| i.key_pressed(egui::Key::Enter)) && chips.len() == 1 {
                    chosen = Some(chips[0].clone());
                }
            });
            if double.is_some() {
                chosen = double;
            }
        });
        if let Some(c) = chosen {
            self.msg(Level::Info, format!("Selected {} ({})", c.name, c.size_label()));
            self.select_chip(c);
            open = false;
        }
        self.picker.open = open;
    }

    fn capture_window(&mut self, ctx: &egui::Context) {
        if !self.capture.open {
            return;
        }
        let mut open = true;
        let mut import: Option<(usize, String)> = None;
        egui::Window::new("Capture analysis").open(&mut open).default_size([760.0, 520.0]).show(ctx, |ui| {
            ui.label("Load a Wireshark capture (USBPcap on Windows, or usbmon on Linux) of the GQ vendor software talking to your programmer. Firmware uploads in it can be imported so this app can run your programmer, and the command stream shows how each operation works.");
            ui.horizontal(|ui| {
                if ui.button("Open capture…").clicked() {
                    self.open_capture();
                }
                if let Some(p) = &self.capture.path {
                    ui.label(p.display().to_string());
                }
            });
            if let Some(e) = &self.capture.error {
                ui.colored_label(Color32::from_rgb(0xd0, 0x30, 0x30), e);
            }
            if self.capture.path.is_none() {
                return;
            }
            ui.separator();
            ui.strong(format!("Firmware uploads found: {}", self.capture.firmware.len()));
            for (i, f) in self.capture.firmware.iter().enumerate() {
                ui.horizontal(|ui| {
                    let strings = f.image.embedded_strings();
                    ui.label(format!(
                        "#{} at frame {}: {} bytes in {} segments, {} commands followed. {}",
                        i + 1,
                        f.frame,
                        f.image.byte_count(),
                        f.image.segments.len(),
                        f.commands_after,
                        if strings.is_empty() { String::new() } else { format!("Strings: {}", strings.join(" / ")) }
                    ));
                    if ui.button("Import").clicked() {
                        import = Some((i, format!("gq4x-fw{}-{}", i + 1, &f.image.digest()[..8])));
                    }
                });
            }
            ui.separator();
            ui.horizontal(|ui| {
                ui.strong(format!("{} USB events", self.capture.events.len()));
                ui.checkbox(&mut self.capture.bulk_only, "Hide firmware upload traffic");
                if ui.button("Save as text…").clicked() {
                    self.ask_file(DialogFor::SaveCaptureText, DialogSpec::save("Save capture listing", "capture.txt"));
                }
            });
            let shown: Vec<&UsbEvent> = self
                .capture
                .events
                .iter()
                .filter(|e| !self.capture.bulk_only || !matches!(e.kind, capture::EventKind::ControlOut { request: 0xA0, .. }))
                .collect();
            let row_h = ui.text_style_height(&egui::TextStyle::Monospace);
            egui::ScrollArea::both().auto_shrink([false, false]).show_rows(ui, row_h, shown.len(), |ui, range| {
                for e in &shown[range] {
                    ui.monospace(capture::describe(e));
                }
            });
        });
        if let Some((i, name)) = import {
            match self.store.import(&self.capture.firmware[i].image, &name) {
                Ok(_) => {
                    self.firmwares = self.store.list();
                    self.settings.firmware = Some(name.clone());
                    self.msg(Level::Ok, format!("Imported firmware '{name}' and selected it"));
                }
                Err(e) => self.msg(Level::Error, format!("Import failed: {e}")),
            }
        }
        self.capture.open = open;
    }

    fn confirm_modal(&mut self, ctx: &egui::Context) {
        let Some(kind) = &self.confirm else { return };
        let chip = self.chip.as_ref().map(|c| c.name.clone()).unwrap_or_default();
        let (title, body) = match kind {
            Confirm::Erase => ("Erase chip?", format!("This erases the whole {chip}. It cannot be undone.")),
            Confirm::Program => {
                let o = self.settings.options;
                let mut steps = Vec::new();
                if o.erase_first && self.chip.as_ref().is_some_and(|c| c.family.electrically_erasable()) {
                    steps.push("erase");
                }
                if o.blank_check_first {
                    steps.push("blank check");
                }
                steps.push("program");
                if o.verify_after {
                    steps.push("verify");
                }
                (
                    "Program chip?",
                    format!("This will {} the {chip} with the buffer ({}).", steps.join(", "), self.buffer.source),
                )
            }
        };
        let mut decision = None;
        egui::Modal::new(egui::Id::unique("confirm-modal")).show(ctx, |ui| {
            ui.set_width(360.0);
            ui.heading(title);
            ui.label(body);
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button(RichText::new(title.trim_end_matches('?')).strong()).clicked() {
                    decision = Some(true);
                }
                if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    decision = Some(false);
                }
            });
        });
        match decision {
            Some(true) => {
                let job = match self.confirm.take().unwrap() {
                    Confirm::Erase => JobKind::Erase,
                    Confirm::Program => {
                        JobKind::Program { data: self.buffer.data.clone(), options: self.settings.options }
                    }
                };
                self.start_job(job);
            }
            Some(false) => self.confirm = None,
            None => {}
        }
    }

    fn help_windows(&mut self, ctx: &egui::Context) {
        egui::Window::new("Device access").open(&mut self.show_access).default_width(560.0).show(ctx, |ui| {
            ui.label("Linux only lets programs open USB devices they have permission for. The .deb and .rpm packages install a udev rule that gives the logged-in desktop user access to the GQ-4X4 (USB id 04b4:8613). After installing, unplug and replug the programmer.");
            ui.add_space(6.0);
            ui.label("If you built from source, install the rule yourself:");
            let cmd = format!(
                "sudo install -m 644 packaging/linux/{0} /etc/udev/rules.d/{0}\nsudo udevadm control --reload-rules && sudo udevadm trigger",
                paths::UDEV_RULE_NAME
            );
            ui.add(egui::TextEdit::multiline(&mut cmd.as_str()).font(egui::TextStyle::Monospace).desired_rows(2));
            ui.label("The rule:");
            let mut rule = paths::UDEV_RULE;
            ui.add(egui::TextEdit::multiline(&mut rule).font(egui::TextStyle::Monospace).desired_rows(4));
        });
        egui::Window::new("About programma").open(&mut self.show_about).show(ctx, |ui| {
            ui.heading(format!("programma {}", env!("CARGO_PKG_VERSION")));
            ui.label("A clean-sheet Linux application for the GQ-4X / GQ-4X4 (PRG-1121) universal programmer.");
            ui.label("This program contains no vendor code or firmware. The programmer's firmware is supplied by the user from their own copy of the vendor software.");
            ui.hyperlink("https://github.com/nc-intezra/programma");
        });
    }
}

fn level_color(l: Level, ui: &egui::Ui) -> Color32 {
    match l {
        Level::Info => ui.visuals().text_color(),
        Level::Ok => Color32::from_rgb(0x2e, 0xa0, 0x43),
        Level::Warn => Color32::from_rgb(0xE0, 0x8A, 0x00),
        Level::Error => Color32::from_rgb(0xd0, 0x30, 0x30),
    }
}

fn parse_hex_bytes(s: &str) -> Option<Vec<u8>> {
    let clean: String = s.chars().filter(|c| !c.is_whitespace() && *c != ',').collect();
    let clean = clean.replace("0x", "");
    if clean.is_empty() || !clean.len().is_multiple_of(2) {
        return None;
    }
    (0..clean.len()).step_by(2).map(|i| u8::from_str_radix(&clean[i..i + 2], 16).ok()).collect()
}

fn open_path(p: &Path) {
    let _ = std::process::Command::new("xdg-open").arg(p).spawn();
}

impl eframe::App for App {
    fn logic(&mut self, _ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_worker();
        self.poll_dialog();
        if self.connected.is_none() && !self.worker.busy && self.last_scan.elapsed() > Duration::from_secs(2) {
            self.scan();
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        // Drag and drop a file onto the window to load it.
        if let Some(path) = ctx.input(|i| {
            i.raw.dropped_files.first().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty())
        }) {
            self.load_file(&path);
        }
        egui::Panel::top("menu").show(ui, |ui| {
            self.menu(ui);
            self.toolbar(ui);
        });
        egui::Panel::bottom("status").show(ui, |ui| self.status_bar(ui));
        egui::Panel::left("side").resizable(true).default_size(290.0).show(ui, |ui| self.side_panel(ui));
        egui::CentralPanel::default_margins().show(ui, |ui| self.central(ui));
        self.chip_picker(&ctx);
        self.capture_window(&ctx);
        self.confirm_modal(&ctx);
        self.help_windows(&ctx);
        if self.connected.is_none() {
            ctx.request_repaint_after(Duration::from_secs(2));
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, SETTINGS_KEY, &self.settings);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn hex_bytes() {
        assert_eq!(super::parse_hex_bytes("02 00"), Some(vec![2, 0]));
        assert_eq!(super::parse_hex_bytes("0x04,0x00"), Some(vec![4, 0]));
        assert_eq!(super::parse_hex_bytes("0"), None);
    }
}
