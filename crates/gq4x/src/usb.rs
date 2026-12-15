//! Real USB access through `nusb` (pure Rust, Linux usbfs; no libusb needed).

use std::time::Duration;

use nusb::transfer::{Buffer, Bulk, ControlOut, ControlType, In, Out, Recipient};
use nusb::{Endpoint, MaybeFuture};

use crate::transport::Transport;
use crate::{Error, Result, USB_PID, USB_VID};

/// Bulk OUT endpoint used for commands.
pub const EP_OUT: u8 = 0x01;
/// Bulk IN endpoint used for responses.
pub const EP_IN: u8 = 0x81;

/// A programmer found on the USB bus.
#[derive(Debug, Clone)]
pub struct FoundDevice {
    pub bus: String,
    pub address: u8,
    pub manufacturer: Option<String>,
    pub product: Option<String>,
    pub serial: Option<String>,
    info: nusb::DeviceInfo,
}

impl FoundDevice {
    /// A short label for the device picker.
    pub fn label(&self) -> String {
        let name = match (&self.manufacturer, &self.product) {
            (Some(m), Some(p)) => format!("{m} {p}"),
            (None, Some(p)) => p.clone(),
            _ => "Cypress FX2 (no firmware loaded)".to_string(),
        };
        format!("{name} — bus {} addr {}", self.bus, self.address)
    }

    /// True when the device's descriptors say the GQ firmware is already running
    /// (it reports a product string; a bare FX2 reports none).
    pub fn firmware_running(&self) -> bool {
        self.product.is_some()
    }
}

/// List every device with the GQ-4X4's USB id.
pub fn find_devices() -> Result<Vec<FoundDevice>> {
    let list = nusb::list_devices().wait()?;
    Ok(list
        .filter(|d| d.vendor_id() == USB_VID && d.product_id() == USB_PID)
        .map(|d| FoundDevice {
            bus: d.bus_id().to_string(),
            address: d.device_address(),
            manufacturer: d.manufacturer_string().map(str::to_string),
            product: d.product_string().map(str::to_string),
            serial: d.serial_number().map(str::to_string),
            info: d,
        })
        .collect())
}

pub struct UsbTransport {
    device: nusb::Device,
    _interface: nusb::Interface,
    ep_out: Option<Endpoint<Bulk, Out>>,
    ep_in: Option<Endpoint<Bulk, In>>,
    timeout: Duration,
}

impl UsbTransport {
    pub fn open(found: &FoundDevice) -> Result<Self> {
        let device = found.info.open().wait()?;
        let interface = device.detach_and_claim_interface(0).wait()?;
        Ok(Self { device, _interface: interface, ep_out: None, ep_in: None, timeout: Duration::from_secs(2) })
    }

    pub fn open_first() -> Result<Self> {
        let found = find_devices()?;
        let first = found.first().ok_or(Error::NotFound { vid: USB_VID, pid: USB_PID })?;
        Self::open(first)
    }

    pub fn set_timeout(&mut self, timeout: Duration) {
        self.timeout = timeout;
    }

    /// The bulk endpoints only exist once the GQ firmware runs, so they are
    /// opened lazily on first use.
    fn out_ep(&mut self) -> Result<&mut Endpoint<Bulk, Out>> {
        if self.ep_out.is_none() {
            self.ep_out = Some(self._interface.endpoint::<Bulk, Out>(EP_OUT).map_err(|e| {
                Error::Usb(format!("bulk OUT endpoint 0x{EP_OUT:02x} unavailable ({e}); is the firmware loaded?"))
            })?);
        }
        Ok(self.ep_out.as_mut().unwrap())
    }

    fn in_ep(&mut self) -> Result<&mut Endpoint<Bulk, In>> {
        if self.ep_in.is_none() {
            self.ep_in = Some(self._interface.endpoint::<Bulk, In>(EP_IN).map_err(|e| {
                Error::Usb(format!("bulk IN endpoint 0x{EP_IN:02x} unavailable ({e}); is the firmware loaded?"))
            })?);
        }
        Ok(self.ep_in.as_mut().unwrap())
    }
}

impl Transport for UsbTransport {
    fn control_out(&mut self, request: u8, value: u16, index: u16, data: &[u8]) -> Result<()> {
        self.device
            .control_out(
                ControlOut {
                    control_type: ControlType::Vendor,
                    recipient: Recipient::Device,
                    request,
                    value,
                    index,
                    data,
                },
                self.timeout,
            )
            .wait()?;
        Ok(())
    }

    fn bulk_out(&mut self, data: &[u8]) -> Result<()> {
        let timeout = self.timeout;
        let ep = self.out_ep()?;
        let c = ep.transfer_blocking(Buffer::from(data.to_vec()), timeout);
        c.status?;
        Ok(())
    }

    fn bulk_in(&mut self, max_len: usize) -> Result<Vec<u8>> {
        let timeout = self.timeout;
        let ep = self.in_ep()?;
        let mps = ep.max_packet_size().max(1);
        let req = max_len.div_ceil(mps).max(1) * mps;
        let c = ep.transfer_blocking(Buffer::new(req), timeout);
        let n = c.actual_len;
        c.status?;
        let mut v = c.buffer.into_vec();
        v.truncate(n);
        Ok(v)
    }
}
