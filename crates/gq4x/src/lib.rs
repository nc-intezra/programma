//! Host-side driver for the GQ-4X / GQ-4X4 universal programmer.
//!
//! The GQ-4X4 is built around a Cypress EZ-USB FX2 microcontroller that has no
//! firmware of its own: it enumerates as a bare FX2 (`04b4:8613`) and the host
//! uploads 8051 firmware into its RAM on every power-up. This crate therefore
//! has four layers:
//!
//! * [`transport`] / [`usb`]: raw USB access (control + bulk) via `nusb`, with
//!   an optional protocol trace.
//! * [`fx2`]: the FX2 RAM loader (vendor request `0xA0`).
//! * [`protocol`]: the command set spoken by the GQ firmware once it runs.
//! * [`device`], [`sim`], [`ops`]: a high-level [`device::Programmer`] trait with a
//!   hardware and a simulated implementation, and the read / program / verify /
//!   erase / blank-check operations built on top of it.
//!
//! Supporting modules: [`chips`] (chip database), [`formats`] (binary, Intel
//! HEX and Motorola S-record files), [`capture`] (pcapng parser that extracts
//! firmware and command streams from USB captures), and [`firmware`] (where
//! user-supplied firmware images are stored).

pub mod capture;
pub mod chips;
pub mod device;
pub mod error;
pub mod firmware;
pub mod formats;
pub mod fx2;
pub mod ops;
pub mod protocol;
pub mod sim;
pub mod transport;
pub mod usb;

pub use error::{Error, Result};

/// USB vendor id the GQ-4X4 enumerates with (Cypress).
pub const USB_VID: u16 = 0x04b4;
/// USB product id the GQ-4X4 enumerates with (unprogrammed Cypress FX2).
pub const USB_PID: u16 = 0x8613;
