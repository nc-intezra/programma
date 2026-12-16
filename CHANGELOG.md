# Changelog

Each `## [x.y.z]` section becomes the notes of the GitHub Release for that version.
To cut a release, bump `version` in `Cargo.toml`, add a section here, and merge to the
default branch: CI builds, install-tests and publishes the packages.

## [0.1.1] - 2026-12-16

### Fixed

- Opening, saving or importing a file no longer makes GNOME report "programma is not
  responding". File dialogs now run off the UI thread, so the window keeps answering the
  desktop while a dialog is open.

### Downloads

| File | For |
| --- | --- |
| `programma_0.1.1-1_amd64.deb` | Ubuntu 22.04, 24.04, 26.04 (and Debian 12+) |
| `programma-0.1.1-1.x86_64.rpm` | Rocky / Alma / RHEL 8, 9, 10 (and Fedora) |
| `SHA256SUMS` | Checksums for both packages |

## [0.1.0] - 2026-12-15

First release of programma, a Linux GUI and command-line tool for the GQ-4X / GQ-4X4
(PRG-1121) universal programmer.

### Downloads

| File | For |
| --- | --- |
| `programma_0.1.0-1_amd64.deb` | Ubuntu 22.04, 24.04, 26.04 (and Debian 12+) |
| `programma-0.1.0-1.x86_64.rpm` | Rocky / Alma / RHEL 8, 9, 10 (and Fedora) |
| `SHA256SUMS` | Checksums for both packages |

```sh
sudo apt install ./programma_0.1.0-1_amd64.deb       # Ubuntu
sudo dnf install ./programma-0.1.0-1.x86_64.rpm      # Rocky / Alma / RHEL
```

Replug the programmer after installing so the udev rule takes effect.

### Included

- GUI for Wayland and X11 (GNOME, KDE): chip picker with 59 chips, editable hex view,
  Read ID / Read / Verify / Blank check / Erase / Program with progress and cancel,
  protocol trace, raw command console, USB capture analysis.
- `programma-cli` for scripting the same operations, plus capture and firmware tools.
- Binary, Intel HEX and Motorola S-record files.
- A simulated programmer (`programma --simulator`) for trying everything without hardware.
- udev rule, desktop entry and icon.

### Known limitations

- The GQ-4X4 needs firmware from the vendor's software, which is not included. Import it from
  a USB capture of your own copy (Tools → Capture analysis, or `programma-cli capture extract`).
- On real hardware, only connecting, firmware upload and (experimentally) reading 27-series
  EPROMs work so far. SPI flash and all programming operations need USB captures of the
  vendor software before they can be enabled. See `docs/reverse-engineering.md`.
