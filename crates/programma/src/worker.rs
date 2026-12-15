//! Background thread that owns the programmer and runs jobs, so the GUI never
//! blocks on USB.

use std::ops::Range;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::thread;

use gq4x::chips::Chip;
use gq4x::device::{HardwareProgrammer, Programmer, ProgrammerInfo};
use gq4x::fx2::FirmwareImage;
use gq4x::ops::{self, JobKind, Outcome};
use gq4x::sim::SimProgrammer;
use gq4x::transport::TraceLog;
use gq4x::usb::FoundDevice;

pub enum Request {
    ConnectHardware { device: FoundDevice, firmware: Option<PathBuf> },
    ConnectSimulator,
    Disconnect,
    Job { chip: Chip, kind: JobKind, range: Option<Range<u32>> },
    Raw { cmd: Vec<u8>, reply: bool },
}

pub enum Event {
    Connected(ProgrammerInfo),
    Disconnected,
    Progress {
        stage: String,
        fraction: f32,
    },
    Log(String),
    /// A job finished; `op` is its label.
    JobDone {
        op: String,
        result: Result<Outcome, gq4x::Error>,
    },
    RawReply(Result<Vec<u8>, String>),
    Failed(String),
}

pub struct Worker {
    tx: Sender<Request>,
    pub rx: Receiver<Event>,
    pub cancel: Arc<AtomicBool>,
    pub busy: bool,
}

impl Worker {
    pub fn spawn(trace: TraceLog, repaint: impl Fn() + Send + 'static) -> Self {
        let (tx, req_rx) = channel::<Request>();
        let (ev_tx, rx) = channel::<Event>();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel2 = cancel.clone();
        thread::Builder::new()
            .name("programmer".into())
            .spawn(move || run(req_rx, ev_tx, cancel2, trace, repaint))
            .expect("spawn worker thread");
        Self { tx, rx, cancel, busy: false }
    }

    pub fn send(&mut self, r: Request) {
        self.cancel.store(false, Ordering::Relaxed);
        self.busy = true;
        let _ = self.tx.send(r);
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

fn run(
    rx: Receiver<Request>,
    tx: Sender<Event>,
    cancel: Arc<AtomicBool>,
    trace: TraceLog,
    repaint: impl Fn() + Send + 'static,
) {
    let mut programmer: Option<Box<dyn Programmer>> = None;
    let send = |e: Event| {
        let _ = tx.send(e);
        repaint();
    };
    while let Ok(req) = rx.recv() {
        match req {
            Request::ConnectSimulator => {
                let p = SimProgrammer::new(trace.clone());
                send(Event::Connected(p.info()));
                programmer = Some(Box::new(p));
            }
            Request::ConnectHardware { device, firmware } => {
                programmer = None;
                let fw = match firmware.as_deref().map(FirmwareImage::load).transpose() {
                    Ok(fw) => fw,
                    Err(e) => {
                        send(Event::Failed(format!("Could not load firmware: {e}")));
                        continue;
                    }
                };
                let r = HardwareProgrammer::open(&device, fw.as_ref(), trace.clone(), |stage, f| {
                    send(Event::Progress { stage: stage.into(), fraction: f })
                });
                match r {
                    Ok(p) => {
                        send(Event::Connected(p.info()));
                        programmer = Some(Box::new(p));
                    }
                    Err(e) => send(Event::Failed(format!("Could not connect: {e}"))),
                }
            }
            Request::Disconnect => {
                programmer = None;
                send(Event::Disconnected);
            }
            Request::Job { chip, kind, range } => {
                let op = kind.op().label().to_string();
                let Some(p) = programmer.as_mut() else {
                    send(Event::JobDone {
                        op,
                        result: Err(gq4x::Error::Unsupported("No programmer connected".into())),
                    });
                    continue;
                };
                let mut last = std::time::Instant::now();
                let mut progress = |stage: &str, fraction: f32| {
                    // Throttle to ~30 updates a second.
                    if fraction >= 1.0 || last.elapsed().as_millis() > 33 {
                        last = std::time::Instant::now();
                        send(Event::Progress { stage: stage.into(), fraction });
                    }
                };
                let mut log = |m: String| send(Event::Log(m));
                let mut ctx = ops::Ctx { cancel: &cancel, progress: &mut progress, log: &mut log };
                let result = ops::run(p.as_mut(), &chip, &kind, range, &mut ctx);
                send(Event::JobDone { op, result });
            }
            Request::Raw { cmd, reply } => {
                let r = match programmer.as_mut() {
                    Some(p) => p.raw(&cmd, reply).map_err(|e| e.to_string()),
                    None => Err("No programmer connected".into()),
                };
                send(Event::RawReply(r));
            }
        }
    }
}
