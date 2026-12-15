//! USB capture reader (pcap and pcapng) for reverse-engineering and firmware
//! extraction.
//!
//! Supported link types:
//! * 249 `USBPCAP` – Wireshark + USBPcap on Windows (where the vendor software runs)
//! * 220 `USB_LINUX_MMAPPED` and 189 `USB_LINUX` – usbmon on Linux (e.g. a Windows VM)
//!
//! [`extract_firmware`] rebuilds every FX2 firmware image the vendor software
//! uploaded (vendor request 0xA0 between CPUCS hold and release), so users can
//! run their own licensed firmware with this application.

use std::collections::BTreeMap;

use crate::formats::{ihex::merge, Segment};
use crate::fx2::{FirmwareImage, CPUCS, REQ_FIRMWARE_LOAD};
use crate::{Error, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventKind {
    ControlOut { request_type: u8, request: u8, value: u16, index: u16, data: Vec<u8> },
    BulkOut { ep: u8, data: Vec<u8> },
    BulkIn { ep: u8, data: Vec<u8> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsbEvent {
    /// Packet number in the capture (1-based, as Wireshark shows it).
    pub frame: usize,
    /// (bus, device address)
    pub device: (u16, u16),
    pub kind: EventKind,
}

const LT_USB_LINUX: u32 = 189;
const LT_USB_LINUX_MMAPPED: u32 = 220;
const LT_USBPCAP: u32 = 249;

struct Rd<'a> {
    d: &'a [u8],
    le: bool,
}

impl Rd<'_> {
    fn u16(&self, o: usize) -> Option<u16> {
        let b: [u8; 2] = self.d.get(o..o + 2)?.try_into().ok()?;
        Some(if self.le { u16::from_le_bytes(b) } else { u16::from_be_bytes(b) })
    }
    fn u32(&self, o: usize) -> Option<u32> {
        let b: [u8; 4] = self.d.get(o..o + 4)?.try_into().ok()?;
        Some(if self.le { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) })
    }
}

/// Split a pcap / pcapng file into (link type, packet bytes).
fn packets(file: &[u8]) -> Result<Vec<(u32, &[u8])>> {
    let bad = |m: &str| Error::Capture(m.to_string());
    let magic = file.get(0..4).ok_or_else(|| bad("file too short"))?;
    let mut out = Vec::new();
    match magic {
        // Classic pcap (µs or ns), either byte order.
        [0xd4, 0xc3, 0xb2, 0xa1] | [0x4d, 0x3c, 0xb2, 0xa1] | [0xa1, 0xb2, 0xc3, 0xd4] | [0xa1, 0xb2, 0x3c, 0x4d] => {
            let le = magic[0] == 0xd4 || magic[0] == 0x4d;
            let r = Rd { d: file, le };
            let lt = r.u32(20).ok_or_else(|| bad("truncated pcap header"))? & 0x0fff_ffff;
            let mut i = 24;
            while i + 16 <= file.len() {
                let incl = r.u32(i + 8).unwrap() as usize;
                let start = i + 16;
                let end =
                    start.checked_add(incl).filter(|&e| e <= file.len()).ok_or_else(|| bad("truncated packet"))?;
                out.push((lt, &file[start..end]));
                i = end;
            }
        }
        [0x0a, 0x0d, 0x0d, 0x0a] => {
            let mut le = true;
            let mut ifaces: Vec<u32> = Vec::new();
            let mut i = 0;
            while i + 12 <= file.len() {
                if file[i..i + 4] == [0x0a, 0x0d, 0x0d, 0x0a] {
                    // Section header: byte order magic decides endianness.
                    le = file.get(i + 8..i + 12) == Some(&[0x4d, 0x3c, 0x2b, 0x1a][..]);
                    ifaces.clear();
                }
                let r = Rd { d: file, le };
                let bt = r.u32(i).unwrap();
                let bl = r.u32(i + 4).unwrap() as usize;
                if bl < 12 || i + bl > file.len() {
                    return Err(bad("corrupt pcapng block"));
                }
                let body = i + 8;
                match bt {
                    1 => ifaces.push(r.u16(body).unwrap_or(0) as u32),
                    6 => {
                        let iface = r.u32(body).unwrap() as usize;
                        let cap = r.u32(body + 12).unwrap() as usize;
                        let start = body + 20;
                        let lt = *ifaces.get(iface).ok_or_else(|| bad("packet for unknown interface"))?;
                        if start + cap <= i + bl {
                            out.push((lt, &file[start..start + cap]));
                        }
                    }
                    3 => {
                        let lt = *ifaces.first().unwrap_or(&0);
                        let orig = r.u32(body).unwrap() as usize;
                        let cap = orig.min(bl.saturating_sub(16));
                        out.push((lt, &file[body + 4..body + 4 + cap]));
                    }
                    _ => {}
                }
                i += bl;
            }
        }
        _ => return Err(bad("not a pcap or pcapng file")),
    }
    Ok(out)
}

/// Parse a capture into USB events, in capture order.
pub fn parse(file: &[u8]) -> Result<Vec<UsbEvent>> {
    let mut events = Vec::new();
    let mut unsupported = None;
    // USBPcap: OUT control data may come in a separate DATA stage packet.
    let mut pending_setup: BTreeMap<(u16, u16), (usize, [u8; 8])> = BTreeMap::new();
    for (n, (lt, p)) in packets(file)?.into_iter().enumerate() {
        let frame = n + 1;
        match lt {
            LT_USB_LINUX | LT_USB_LINUX_MMAPPED => {
                let hl = if lt == LT_USB_LINUX { 48 } else { 64 };
                if p.len() < hl {
                    continue;
                }
                let r = Rd { d: p, le: true };
                let ev_type = p[8];
                let xfer = p[9];
                let ep = p[10];
                let device = (r.u16(12).unwrap(), p[11] as u16);
                let data = p[hl..].to_vec();
                match (xfer, ev_type, ep & 0x80 != 0) {
                    (2, b'S', _) if p[14] == 0 => {
                        let s = &p[40..48];
                        if s[0] & 0x80 == 0 {
                            events.push(UsbEvent { frame, device, kind: control(s, data) });
                        }
                    }
                    (3, b'S', false) if !data.is_empty() => {
                        events.push(UsbEvent { frame, device, kind: EventKind::BulkOut { ep, data } })
                    }
                    (3, b'C', true) if !data.is_empty() => {
                        events.push(UsbEvent { frame, device, kind: EventKind::BulkIn { ep, data } })
                    }
                    _ => {}
                }
            }
            LT_USBPCAP => {
                let r = Rd { d: p, le: true };
                let Some(hl) = r.u16(0).map(|v| v as usize) else { continue };
                if p.len() < hl || hl < 27 {
                    continue;
                }
                let info = p[16];
                let device = (r.u16(17).unwrap(), r.u16(19).unwrap());
                let ep = p[21];
                let xfer = p[22];
                let data = &p[hl..];
                let completion = info & 1 == 1;
                match xfer {
                    2 if hl >= 28 => {
                        let stage = p[27];
                        match stage {
                            0 if !completion && data.len() >= 8 => {
                                let setup: [u8; 8] = data[..8].try_into().unwrap();
                                if setup[0] & 0x80 == 0 {
                                    let wlen = u16::from_le_bytes([setup[6], setup[7]]) as usize;
                                    if data.len() >= 8 + wlen && (wlen == 0 || data.len() > 8) {
                                        events.push(UsbEvent {
                                            frame,
                                            device,
                                            kind: control(&setup, data[8..8 + wlen].to_vec()),
                                        });
                                    } else {
                                        pending_setup.insert(device, (frame, setup));
                                    }
                                }
                            }
                            1 if !completion => {
                                if let Some((f, setup)) = pending_setup.remove(&device) {
                                    events.push(UsbEvent { frame: f, device, kind: control(&setup, data.to_vec()) });
                                }
                            }
                            _ => {}
                        }
                    }
                    3 if !data.is_empty() => {
                        let kind = if ep & 0x80 != 0 {
                            if !completion {
                                continue;
                            }
                            EventKind::BulkIn { ep, data: data.to_vec() }
                        } else {
                            if completion {
                                continue;
                            }
                            EventKind::BulkOut { ep, data: data.to_vec() }
                        };
                        events.push(UsbEvent { frame, device, kind });
                    }
                    _ => {}
                }
            }
            other => unsupported = Some(other),
        }
    }
    if events.is_empty() {
        if let Some(lt) = unsupported {
            return Err(Error::Capture(format!(
                "link type {lt} is not supported; capture with USBPcap on Windows or usbmon on Linux"
            )));
        }
    }
    Ok(events)
}

fn control(setup: &[u8], data: Vec<u8>) -> EventKind {
    EventKind::ControlOut {
        request_type: setup[0],
        request: setup[1],
        value: u16::from_le_bytes([setup[2], setup[3]]),
        index: u16::from_le_bytes([setup[4], setup[5]]),
        data,
    }
}

#[derive(Debug, Clone)]
pub struct ExtractedFirmware {
    pub image: FirmwareImage,
    /// Capture frame where the upload started.
    pub frame: usize,
    /// Bulk commands sent between this upload and the next one (shows what the
    /// image was used for).
    pub commands_after: usize,
}

/// Rebuild every firmware image uploaded in the capture.
pub fn extract_firmware(events: &[UsbEvent]) -> Vec<ExtractedFirmware> {
    let mut out: Vec<ExtractedFirmware> = Vec::new();
    let mut current: Option<(usize, Vec<Segment>)> = None;
    for e in events {
        match &e.kind {
            EventKind::ControlOut { request_type: 0x40, request: REQ_FIRMWARE_LOAD, value, data, .. } => {
                if *value == CPUCS {
                    match data.first() {
                        Some(1) => current = Some((e.frame, Vec::new())),
                        Some(0) => {
                            if let Some((frame, segs)) = current.take() {
                                if let Ok(image) = FirmwareImage::from_segments(overlay(segs)) {
                                    if image.byte_count() > 0 {
                                        out.push(ExtractedFirmware { image, frame, commands_after: 0 });
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                } else if let Some((_, segs)) = current.as_mut() {
                    segs.push(Segment { addr: *value as u32, data: data.clone() });
                }
            }
            EventKind::BulkOut { .. } => {
                if let Some(last) = out.last_mut() {
                    last.commands_after += 1;
                }
            }
            _ => {}
        }
    }
    out
}

/// Apply writes in order (later writes win), then merge into segments.
fn overlay(segs: Vec<Segment>) -> Vec<Segment> {
    let mut mem: BTreeMap<u32, u8> = BTreeMap::new();
    for s in segs {
        for (i, b) in s.data.iter().enumerate() {
            mem.insert(s.addr + i as u32, *b);
        }
    }
    let mut out: Vec<Segment> = Vec::new();
    for (a, b) in mem {
        match out.last_mut() {
            Some(s) if s.addr + s.data.len() as u32 == a => s.data.push(b),
            _ => out.push(Segment { addr: a, data: vec![b] }),
        }
    }
    merge(out)
}

/// One line per event, for `programma-cli capture dump` and the GUI.
pub fn describe(e: &UsbEvent) -> String {
    use crate::transport::hex_string;
    let dev = format!("{}.{}", e.device.0, e.device.1);
    match &e.kind {
        EventKind::ControlOut { request_type, request, value, index, data } => format!(
            "#{:<6} {dev:<6} CTRL> type=0x{request_type:02x} req=0x{request:02x} val=0x{value:04x} idx=0x{index:04x} [{}] {}",
            e.frame,
            data.len(),
            hex_string(&data[..data.len().min(32)])
        ),
        EventKind::BulkOut { ep, data } => format!(
            "#{:<6} {dev:<6} OUT>  ep=0x{ep:02x} [{}] {}  {}",
            e.frame,
            data.len(),
            hex_string(&data[..data.len().min(64)]),
            crate::protocol::describe_command(data)
        ),
        EventKind::BulkIn { ep, data } => format!(
            "#{:<6} {dev:<6} IN<   ep=0x{ep:02x} [{}] {}",
            e.frame,
            data.len(),
            hex_string(&data[..data.len().min(64)])
        ),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Minimal pcapng writer used to build test captures.
    pub fn pcapng(linktype: u16, packets: &[Vec<u8>]) -> Vec<u8> {
        fn block(out: &mut Vec<u8>, t: u32, body: &[u8]) {
            let mut b = body.to_vec();
            while !b.len().is_multiple_of(4) {
                b.push(0);
            }
            let len = (b.len() + 12) as u32;
            out.extend(t.to_le_bytes());
            out.extend(len.to_le_bytes());
            out.extend(b);
            out.extend(len.to_le_bytes());
        }
        let mut out = Vec::new();
        let mut shb = vec![0x4d, 0x3c, 0x2b, 0x1a, 1, 0, 0, 0];
        shb.extend((-1i64).to_le_bytes());
        block(&mut out, 0x0a0d0d0a, &shb);
        let mut idb = linktype.to_le_bytes().to_vec();
        idb.extend([0, 0]);
        idb.extend(65535u32.to_le_bytes());
        block(&mut out, 1, &idb);
        for p in packets {
            let mut epb = 0u32.to_le_bytes().to_vec();
            epb.extend(0u64.to_le_bytes());
            epb.extend((p.len() as u32).to_le_bytes());
            epb.extend((p.len() as u32).to_le_bytes());
            epb.extend(p);
            block(&mut out, 6, &epb);
        }
        out
    }

    fn usbpcap(info: u8, ep: u8, xfer: u8, stage: Option<u8>, data: &[u8]) -> Vec<u8> {
        let hl: u16 = if stage.is_some() { 28 } else { 27 };
        let mut p = hl.to_le_bytes().to_vec();
        p.extend(0u64.to_le_bytes()); // irp
        p.extend(0u32.to_le_bytes()); // status
        p.extend(0u16.to_le_bytes()); // function
        p.push(info);
        p.extend(1u16.to_le_bytes()); // bus
        p.extend(5u16.to_le_bytes()); // device
        p.push(ep);
        p.push(xfer);
        p.extend((data.len() as u32).to_le_bytes());
        if let Some(s) = stage {
            p.push(s);
        }
        p.extend(data);
        p
    }

    fn a0(value: u16, data: &[u8]) -> Vec<u8> {
        let mut s = vec![0x40, 0xA0];
        s.extend(value.to_le_bytes());
        s.extend([0, 0]);
        s.extend((data.len() as u16).to_le_bytes());
        s.extend(data);
        s
    }

    #[test]
    fn usbpcap_firmware_and_commands() {
        let pkts = vec![
            usbpcap(0, 0, 2, Some(0), &a0(0xE600, &[1])),
            usbpcap(0, 0, 2, Some(0), &a0(0x0000, &[0x02, 0x12, 0x34])),
            usbpcap(0, 0, 2, Some(0), &a0(0x0003, &[0xAA])),
            usbpcap(0, 0, 2, Some(0), &a0(0x1000, &[1, 2, 3, 4])),
            usbpcap(0, 0, 2, Some(0), &a0(0x0001, &[0x55])), // overwrite
            usbpcap(0, 0, 2, Some(0), &a0(0xE600, &[0])),
            usbpcap(0, 0x01, 3, None, &[0x02, 0x00]),
            usbpcap(1, 0x01, 3, None, &[]),
            usbpcap(0, 0x81, 3, None, &[]),
            usbpcap(1, 0x81, 3, None, b"GQ-4x4 1.0\0"),
        ];
        let ev = parse(&pcapng(249, &pkts)).unwrap();
        assert_eq!(ev.len(), 8);
        let fw = extract_firmware(&ev);
        assert_eq!(fw.len(), 1);
        assert_eq!(
            fw[0].image.segments,
            vec![
                Segment { addr: 0, data: vec![0x02, 0x55, 0x34, 0xAA] },
                Segment { addr: 0x1000, data: vec![1, 2, 3, 4] }
            ]
        );
        assert_eq!(fw[0].commands_after, 1);
        assert!(matches!(&ev[7].kind, EventKind::BulkIn { ep: 0x81, data } if data.starts_with(b"GQ")));
    }

    #[test]
    fn usbpcap_separate_data_stage() {
        // Setup announces wLength=1 but carries no data; the data follows in a DATA stage packet.
        let mut setup = a0(0xE600, &[1]);
        setup.truncate(8);
        let pkts = vec![usbpcap(0, 0, 2, Some(0), &setup), usbpcap(0, 0, 2, Some(1), &[1])];
        let ev = parse(&pcapng(249, &pkts)).unwrap();
        assert!(matches!(&ev[0].kind, EventKind::ControlOut { value: 0xE600, data, .. } if data == &vec![1]));
    }

    fn usbmon(ev: u8, xfer: u8, ep: u8, setup: Option<[u8; 8]>, data: &[u8]) -> Vec<u8> {
        let mut p = vec![0u8; 64];
        p[8] = ev;
        p[9] = xfer;
        p[10] = ep;
        p[11] = 7;
        p[12] = 2;
        p[14] = if setup.is_some() { 0 } else { b'-' };
        if let Some(s) = setup {
            p[40..48].copy_from_slice(&s);
        }
        p[36..40].copy_from_slice(&(data.len() as u32).to_le_bytes());
        p.extend(data);
        p
    }

    #[test]
    fn usbmon_mmapped() {
        let s1: [u8; 8] = a0(0xE600, &[1])[..8].try_into().unwrap();
        let s2: [u8; 8] = a0(0x0000, &[9, 9])[..8].try_into().unwrap();
        let s3: [u8; 8] = a0(0xE600, &[0])[..8].try_into().unwrap();
        let pkts = vec![
            usbmon(b'S', 2, 0x80, Some(s1), &[1]),
            usbmon(b'C', 2, 0x80, None, &[]),
            usbmon(b'S', 2, 0x80, Some(s2), &[9, 9]),
            usbmon(b'S', 2, 0x80, Some(s3), &[0]),
            usbmon(b'S', 3, 0x01, None, &[0x15]),
            usbmon(b'C', 3, 0x81, None, &[0xff]),
        ];
        let ev = parse(&pcapng(220, &pkts)).unwrap();
        assert_eq!(ev.len(), 5);
        assert_eq!(ev[0].device, (2, 7));
        let fw = extract_firmware(&ev);
        assert_eq!(fw[0].image.segments, vec![Segment { addr: 0, data: vec![9, 9] }]);
    }

    #[test]
    fn rejects_garbage() {
        assert!(parse(b"hello world").is_err());
    }
}
