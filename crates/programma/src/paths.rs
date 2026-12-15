//! XDG locations used by the application.

use std::path::PathBuf;

fn dirs() -> Option<directories::ProjectDirs> {
    directories::ProjectDirs::from("", "", "programma")
}

/// `~/.config/programma`
pub fn config_dir() -> PathBuf {
    dirs().map(|d| d.config_dir().to_path_buf()).unwrap_or_else(|| PathBuf::from(".programma"))
}

/// `~/.local/share/programma`
pub fn data_dir() -> PathBuf {
    dirs().map(|d| d.data_dir().to_path_buf()).unwrap_or_else(|| PathBuf::from(".programma"))
}

/// User chip database additions.
pub fn user_chips() -> PathBuf {
    config_dir().join("chips.toml")
}

/// Where extracted / imported firmware images live.
pub fn firmware_dir() -> PathBuf {
    data_dir().join("firmware")
}

/// The udev rule shipped with the packages.
pub const UDEV_RULE_NAME: &str = "60-programma-gq4x.rules";
pub const UDEV_RULE: &str = include_str!("../../../packaging/linux/60-programma-gq4x.rules");
