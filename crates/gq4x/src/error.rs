use std::io;

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("no GQ-4X programmer found (looking for USB {vid:04x}:{pid:04x})")]
    NotFound { vid: u16, pid: u16 },

    #[error("permission denied opening the USB device; install the udev rule (see Help > Device access) and replug the programmer")]
    PermissionDenied,

    #[error("USB error: {0}")]
    Usb(String),

    #[error("USB transfer timed out")]
    Timeout,

    #[error("the programmer did not answer; its firmware is probably not loaded")]
    NoFirmware,

    #[error("firmware image error: {0}")]
    Firmware(String),

    #[error("unexpected response from programmer: {0}")]
    Protocol(String),

    #[error("{0}")]
    Unsupported(String),

    #[error("verify failed at 0x{addr:08X}: expected 0x{expected:02X}, read 0x{actual:02X} ({count} byte(s) differ)")]
    VerifyFailed { addr: u32, expected: u8, actual: u8, count: usize },

    #[error("chip is not blank at 0x{addr:08X} (read 0x{value:02X})")]
    NotBlank { addr: u32, value: u8 },

    #[error("operation cancelled")]
    Cancelled,

    #[error("file format error: {0}")]
    Format(String),

    #[error("capture parse error: {0}")]
    Capture(String),

    #[error("chip database error: {0}")]
    ChipDb(String),

    #[error(transparent)]
    Io(#[from] io::Error),
}

impl From<nusb::Error> for Error {
    fn from(e: nusb::Error) -> Self {
        if e.kind() == nusb::ErrorKind::PermissionDenied {
            Error::PermissionDenied
        } else {
            Error::Usb(e.to_string())
        }
    }
}

impl From<nusb::transfer::TransferError> for Error {
    fn from(e: nusb::transfer::TransferError) -> Self {
        match e {
            nusb::transfer::TransferError::Cancelled => Error::Timeout,
            other => Error::Usb(other.to_string()),
        }
    }
}
